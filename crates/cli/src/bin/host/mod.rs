mod g3_pfc;
mod injection;
mod joint;
mod p4;
mod pcb;
mod study;

use anyhow::{Context, Result};
use ddea_cli::{BUCK_START, CIRCUIT_START, INSTANCE_START, local_root};
use ddea_project::control_inspection;
use ddea_project::{Diagnostics, instance_plan, prepare_entry, read_json, verify_snapshot};
use ddea_record::{Recorder, RunResult, publish_record, verify_record, verify_record_with};
use ddea_runtime::{RunSession, authorize_builtin};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, absolute};
use std::process::ExitCode;
use std::time::Duration;
use uuid::Uuid;

const USAGE: &str = concat!(
    "用法：ddea validate <工程> | run <工程> --out <目录> | replay <记录> [--instance <控制实例>] --out <目录> | recover <记录>",
    " | pcb <inspect|preview|run|verify|compare> ...",
    " | compile <工程> --target L1|control [--explain]",
    " | small-signal <电路工程> --config <小信号配置>",
    " | tune <design.json> | pfc <replay.json> | g3-pfc <闭环配置> | sweep <扫频配置> [--out <L1 记录目录>]",
    " | device-preview <配置> | device <配置> --out <目录> --spice <库> --sha256 <摘要>",
    " | batch <批次> --out <目录> [--spice <库> --sha256 <摘要>]",
    " | study <专项单案> --out <目录> | study <PFC 单案> --profile [--out <目录>] | study-diff <记录甲> <记录乙>",
);

fn portable(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

struct Failure {
    status: u8,
    response: Value,
}

impl Failure {
    fn new(status: u8, source: &Path, code: &str, pointer: &str, message: &str) -> Self {
        Self::diagnostics(
            status,
            source,
            json!([{"code":code,"pointer":pointer,"message":message}]),
        )
    }

    fn diagnostics(status: u8, source: &Path, items: Value) -> Self {
        Self {
            status,
            response: json!({"ok":false,"source":portable(source),"diagnostics":items}),
        }
    }

    fn from_error(status: u8, source: &Path, fallback: &str, error: anyhow::Error) -> Self {
        if let Some(items) = error.downcast_ref::<Diagnostics>() {
            Self::diagnostics(status, source, json!(items))
        } else {
            Self::new(status, source, fallback, "", &format!("{error:#}"))
        }
    }
}

type Reply = Result<Value, Failure>;

pub fn run(args: Vec<OsString>) -> ExitCode {
    let (status, reply) = match dispatch(&args) {
        Ok(reply) => (0, reply),
        Err(failure) => (failure.status, failure.response),
    };
    if writeln!(std::io::stdout().lock(), "{reply}").is_err() {
        return ExitCode::from(4);
    }
    status.into()
}

fn dispatch(args: &[OsString]) -> Reply {
    let usage = || Failure::new(1, Path::new(""), "usage", "", USAGE);
    let command = args.first().and_then(|s| s.to_str()).ok_or_else(usage)?;
    if command == "pcb" {
        return pcb::dispatch(&args[1..]);
    }
    let input = Path::new(args.get(1).ok_or_else(usage)?);
    if matches!(command, "device-preview" | "device" | "batch") {
        return p4::dispatch(command, input, &args[2..]);
    }
    let out = match (command, &args[2..]) {
        ("study", [flag]) if flag == "--profile" => None,
        ("study", [profile, flag, path])
            if profile == "--profile" && flag == "--out" && !path.is_empty() =>
        {
            Some(Path::new(path))
        }
        ("study-diff", [other]) if !other.is_empty() => {
            return study::compare(input, Path::new(other))
                .map_err(|e| Failure::from_error(3, input, "study.invalid", e));
        }
        ("replay", [flag, instance, output, path])
            if flag == "--instance" && output == "--out" && !path.is_empty() =>
        {
            let id = instance
                .to_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(usage)?;
            return replay(input, Path::new(path), Some(id));
        }
        ("small-signal", [flag, path]) if flag == "--config" && !path.is_empty() => None,
        ("compile", [flag, target])
            if flag == "--target" && (target == "L1" || target == "control") =>
        {
            None
        }
        ("compile", [flag, target, explain])
            if flag == "--target"
                && (target == "L1" || target == "control")
                && explain == "--explain" =>
        {
            None
        }
        ("validate" | "recover" | "tune" | "pfc" | "g3-pfc" | "sweep", []) => None,
        ("run" | "replay" | "study" | "sweep", [flag, path])
            if flag == "--out" && !path.is_empty() =>
        {
            Some(Path::new(path))
        }
        _ => return Err(usage()),
    };
    if command == "recover" {
        if !input.join("waves").is_dir() {
            return Err(Failure::new(
                3,
                input,
                "record.invalid",
                "",
                "Missing waves directory",
            ));
        }
        return Ok(
            json!({"ok":true,"scope":"verified-prefix","D":Recorder::recover(input),"resumable":false}),
        );
    }
    if let ("replay", Some(out)) = (command, out) {
        return replay(input, out, None);
    }
    let path =
        absolute(input).map_err(|e| Failure::from_error(2, input, "input.path", e.into()))?;
    path.parent()
        .filter(|root| local_root(root))
        .ok_or_else(|| Failure::new(2, input, "input.path", "", "Expected a local project"))?;
    if command == "study" {
        let snapshot = ddea_record::study::input(&path)
            .map_err(|e| Failure::from_error(2, input, "study.input", e))?;
        if args[2] == "--profile" {
            return study::profile(&snapshot, out)
                .map_err(|e| Failure::from_error(6, input, "study.failed", e));
        }
        let out = out.ok_or_else(usage)?;
        return study::run(&snapshot, out, None, &|| out.join("CANCEL").exists())
            .map_err(|e| Failure::from_error(6, input, "study.failed", e));
    }
    if command == "g3-pfc" {
        return g3_pfc::run(input).map_err(|e| Failure::from_error(2, input, "pfc.closed_loop", e));
    }
    if matches!(command, "tune" | "pfc" | "sweep") {
        let design =
            read_json(input).map_err(|e| Failure::from_error(2, input, "input.invalid", e))?;
        if command == "sweep" {
            if let Some(out) = out {
                return injection::run(&design, &path, out)
                    .map_err(|e| Failure::from_error(2, input, "sweep.injection", e));
            }
            if design == json!({"format":"ddea.injection-reference/1"}) {
                return ddea_control::l1_injection::reference()
                    .map(|mut report| {
                        report["ok"] = true.into();
                        report["sourceKind"] = "software_reference".into();
                        report
                    })
                    .map_err(|e| Failure::new(2, input, "sweep.reference", "", &e));
            }
            if design["format"] == "ddea.l1-injection/1" {
                return Err(Failure::new(
                    2,
                    input,
                    "sweep.output",
                    "",
                    "L1 注入必须指定 --out 和新的记录目录。",
                ));
            }
        }
        if command == "tune" && design["format"] == "ddea.control-loop/1" {
            let response = ddea_control::loop_analysis::analyze(&design);
            return if response["ok"] == true {
                Ok(response)
            } else {
                Err(Failure {
                    status: 2,
                    response,
                })
            };
        }
        return match command {
            "pfc" => ddea_control::pfc_replay::analyze(design),
            "sweep" => ddea_control::sweep::analyze(design),
            _ => ddea_control::buck_tuning::analyze(design),
        }
        .map_err(|e| Failure::new(2, input, "control.design", "", &e));
    }
    if command == "compile" && args[3] == "control" {
        let doc =
            read_json(&path).map_err(|e| Failure::from_error(2, input, "input.invalid", e))?;
        let mut response = control_inspection::inspect(&path, &doc, "file");
        response["target"] = "control".into();
        response["stage"] = "structural".into();
        if response["ok"] != true {
            return Err(Failure {
                status: 2,
                response,
            });
        }
        response["planDigest"] = response["plan"]["digest"].clone();
        if args.last().is_some_and(|flag| flag != "--explain") {
            response.as_object_mut().unwrap().remove("plan");
        }
        return Ok(response);
    }
    let (root, snapshot) = prepare_entry(input).map_err(|e| {
        if let Ok(doc) = read_json(&path)
            && control_inspection::is_unified(&doc)
        {
            let source = path.file_name().unwrap_or_default().to_string_lossy();
            return Failure {
                status: 2,
                response: control_inspection::failure(&e, &source, &doc, "file"),
            };
        }
        Failure::from_error(2, input, "input.invalid", e)
    })?;
    ddea_project::check_wiring_version(&snapshot["model"])
        .map_err(|e| Failure::from_error(2, input, "circuit.wiring_version", e))?;
    if control_inspection::is_unified(&snapshot["model"]) && command != "compile" {
        let source = path.file_name().unwrap_or_default().to_string_lossy();
        let response = control_inspection::frozen(&snapshot, &source, "file");
        if response["ok"] != true {
            return Err(Failure {
                status: 2,
                response,
            });
        }
        if command == "validate" {
            return Ok(response);
        }
    }
    if command == "small-signal" {
        let config = Path::new(&args[3]);
        let spec = read_json(config)
            .map_err(|e| Failure::from_error(2, config, "circuit.sweep_config", e))?;
        authorize_builtin(&snapshot)
            .map_err(|e| Failure::from_error(5, input, "trust.denied", e))?;
        let mut report = ddea_compiler::small_signal::run(&snapshot, &root, &spec)
            .map_err(|e| Failure::from_error(2, input, "circuit.small_signal", e))?;
        report["ok"] = true.into();
        return Ok(report);
    }
    if command == "compile" {
        if !ddea_record::is_circuit_l1(&snapshot) {
            return Err(Failure::new(
                2,
                input,
                "execution.unsupported_topology",
                "/experiment/workload/kind",
                "请在副本中选择通用 L1 实验并确认驱动和观测配置。",
            ));
        }
        let mut report = compile_circuit(&snapshot, &root, input)?;
        if args.last().is_some_and(|flag| flag != "--explain")
            && let Some(fields) = report.as_object_mut()
        {
            for key in ["rows", "components", "nets", "sources", "references"] {
                fields.remove(key);
            }
        }
        report["ok"] = true.into();
        report["target"] = "L1".into();
        report["source"] = portable(input).into();
        report["digest"] = snapshot["digest"].clone();
        return Ok(report);
    }
    if let Some(out) = out {
        return execute(&snapshot, &root, out, input, None, None);
    }
    // 完整接线工程的预检和执行使用同一编译器。对外提供端口的模板在上一级绑定后编译。
    if command == "validate"
        && snapshot["model"]["experiment"]["wiring"].is_object()
        && snapshot["model"]["ports"]
            .as_array()
            .is_none_or(Vec::is_empty)
    {
        compile_circuit(&snapshot, &root, input)?;
    }
    let mut reply = json!({"ok":true,"source":portable(input),"digest":snapshot["digest"],
        "projectId":snapshot["model"]["projectId"],"scope":"single-project"});
    if snapshot["model"].get("templates").is_some() {
        let plan = if ddea_g1::is_buck(&snapshot) {
            ddea_record::authorize_coupled_buck(&snapshot).map(|compiled| compiled.plan)
        } else {
            instance_plan(&snapshot)
        }
        .map_err(|e| Failure::from_error(2, input, "input.invalid", e))?;
        reply["scope"] = "project-tree".into();
        reply["plan"] = json!(plan);
    }
    Ok(reply)
}

fn compile_circuit(snapshot: &Value, root: &Path, source: &Path) -> Reply {
    let explain = |mut failure: Failure, stage: &str| {
        let response = &mut failure.response;
        response["target"] = "L1".into();
        response["digest"] = snapshot["digest"].clone();
        response["stage"] = stage.into();
        for issue in response["diagnostics"].as_array_mut().into_iter().flatten() {
            if let Some((prefix, tail)) = issue["pointer"]
                .as_str()
                .and_then(|p| p.rsplit_once("/components/"))
                && let Some(index) = tail.split('/').next()
                && let Some(id) =
                    snapshot["model"].pointer(&format!("{prefix}/components/{index}/id"))
            {
                issue["objectId"] = id.clone();
            }
            issue["suggestion"] = match issue["code"].as_str() {
                Some("circuit.open_terminal") => "请补全端子接线，并检查网络名称。",
                Some("circuit.short") => "请检查该支路两端是否误接到同一个网络。",
                Some("circuit.parameter") => "请检查器件参数的单位、范围和符号。",
                Some("trust.denied") => "请使用内置元件和已声明的非受限模型卡，移除外部执行配置。",
                _ => "请检查网络连接、初值、驱动与实验设置后重新编译。",
            }
            .into();
        }
        failure
    };
    authorize_builtin(snapshot).map_err(|e| {
        explain(
            Failure::from_error(5, source, "trust.denied", e),
            "authorization",
        )
    })?;
    ddea_compiler::preflight(snapshot, root).map_err(|e| {
        explain(
            Failure::from_error(2, source, "circuit.compile", e),
            "compile",
        )
    })
}

// 通用电路每帧携带多通道的单位和数值，避免回放同时保留两份完整的 JSON 轨迹。
enum Replay {
    Legacy(Vec<Value>),
    Circuit([u8; 32]),
    Instance(Vec<[u8; 32]>),
}

fn trace_digest(frames: impl Iterator<Item = Value>) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for frame in frames {
        hash.update(ddea_project::canonical_json(&frame));
        hash.update(b"\n");
    }
    hash.finalize().into()
}

fn replay(record: &Path, out: &Path, instance: Option<&str>) -> Reply {
    let manifest_path = record.join("manifest.json");
    let frozen_path = record.join("snapshot/input.json");
    let invalid = |e| Failure::from_error(3, &manifest_path, "record.invalid", e);
    let invalid_snapshot = |e| Failure::from_error(3, &frozen_path, "record.invalid", e);
    let manifest = read_json(&manifest_path).map_err(invalid)?;
    if instance.is_none() && manifest["format"] == ddea_record::study::FORMAT {
        return study::replay(record, out).map_err(invalid);
    }
    if instance.is_none() && manifest["format"] == injection::FORMAT {
        return injection::replay(record, out, manifest).map_err(invalid);
    }
    if manifest["format"] != "ddea.p2/1"
        || manifest["status"] != "completed"
        || manifest["recordComplete"] != true
        || manifest["executor"] != "worker"
        || manifest["authorization"] != "builtin-only"
        || !manifest["digest"].is_string()
        || manifest["runId"].as_str().is_none_or(str::is_empty)
        || !manifest["projectRoot"].is_string()
    {
        return Err(Failure::new(
            3,
            &manifest_path,
            "record.invalid",
            "",
            "Expected a completed P2 worker record",
        ));
    }
    let root = Path::new(manifest["projectRoot"].as_str().unwrap_or_default());
    if !local_root(root) {
        return Err(Failure::new(
            3,
            &manifest_path,
            "record.root",
            "/projectRoot",
            "Expected a local absolute path",
        ));
    }
    let frozen = read_json(&frozen_path).map_err(invalid_snapshot)?;
    if frozen["digest"] != manifest["digest"] {
        return Err(Failure::new(
            3,
            &frozen_path,
            "record.digest",
            "/digest",
            "Snapshot does not match manifest",
        ));
    }
    let snapshot = verify_snapshot(&frozen, root).map_err(invalid_snapshot)?;
    if let Some(id) = instance {
        return joint::run(record, out, root, &manifest, &snapshot, id);
    }
    let circuit = ddea_record::is_circuit_l1(&snapshot);
    let frames = if circuit || control_inspection::is_unified(&snapshot["model"]) {
        // 旧版独立控制采样了全部块。先按原字典校验每个值，再按当前接线比较重算结果。
        // 事件、内部状态和采样时间仍全部参与比较。
        let projection = if circuit {
            None
        } else {
            let plan = ddea_project::control_plan(&snapshot).map_err(invalid_snapshot)?;
            ddea_project::recorded_control_outputs(&plan).filter(|ids| {
                manifest["worker"]["channels"]
                    .as_array()
                    .is_some_and(|old| old.len() > ids.len())
            })
        };
        Replay::Circuit(
            verify_record_with(record, &manifest, &snapshot, |frames| {
                trace_digest(frames.map(|mut frame| {
                    if let Some(ids) = &projection {
                        for key in ["values", "units"] {
                            if let Some(values) = frame.get_mut(key).and_then(Value::as_object_mut)
                            {
                                values.retain(|id, _| ids.contains(id));
                            }
                        }
                    }
                    frame
                }))
            })
            .map_err(invalid)?,
        )
    } else {
        Replay::Legacy(verify_record(record, &manifest, &snapshot).map_err(invalid)?)
    };
    execute(&snapshot, root, out, record, Some(&frames), None)
}

fn reserve_output(out: &Path, original: Option<&Path>) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    if let Some(original) = original {
        // Resolve junctions and compare identities, not case-sensitive path strings.
        let target = absolute(out)?;
        let parent = target
            .parent()
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "Expected a new directory"))?;
        for ancestor in parent.canonicalize()?.ancestors() {
            if same_file::is_same_file(ancestor, original)? {
                return Err(Error::new(
                    ErrorKind::AlreadyExists,
                    "Cannot write inside the original record",
                ));
            }
        }
    }
    fs::create_dir(out)
}

fn save_snapshot(out: &Path, snapshot: &Value) -> Result<()> {
    let dir = out.join("snapshot");
    fs::create_dir(&dir)?;
    let mut file = File::create_new(dir.join("input.json"))?;
    writeln!(file, "{}", ddea_project::canonical_json(snapshot))?;
    Ok(())
}

fn run_worker(
    id: &str,
    out: &Path,
    payload: &Value,
    cancel: Option<&dyn Fn() -> bool>,
) -> Result<RunSession> {
    let worker = std::env::current_exe()?.with_file_name("ddea_worker.exe");
    let block_size = ddea_record::control::block_size(&payload["snapshot"]);
    let mut session = RunSession::new(&worker, id, out, Duration::from_secs(10), block_size)?;
    session.start(payload)?;
    if session.result().status.is_empty() {
        let steps = session.started()["steps"]
            .as_u64()
            .context("Missing sample count")?;
        let continuous = cancel.is_none() && payload["format"] == CIRCUIT_START;
        while session.result().status.is_empty() && session.result().last_seen < steps {
            if cancel.is_some_and(|requested| requested()) {
                session.cancel()?;
                break;
            }
            if continuous {
                session.step_window(16)?;
            } else {
                session.step()?;
            }
        }
    }
    Ok(session)
}

fn execute(
    snapshot: &Value,
    root: &Path,
    out: &Path,
    source: &Path,
    expected: Option<&Replay>,
    cancel: Option<&dyn Fn() -> bool>,
) -> Reply {
    // 先检查再创建输出目录。回放也只从冻结快照重建计划。
    let control = control_inspection::is_unified(&snapshot["model"]);
    let circuit = if ddea_record::is_circuit_l1(snapshot) {
        Some(compile_circuit(snapshot, root, source)?)
    } else if control {
        None
    } else {
        authorize_builtin(snapshot)
            .map_err(|e| Failure::from_error(5, source, "trust.denied", e))?;
        None
    };
    let model = &snapshot["model"];
    let control_request = if control {
        let checked = || -> Result<Value> {
            let (_, request) = ddea_record::control::prepare_worker(snapshot, |plan| {
                ddea_compiler::independent::Independent::compile(snapshot, plan)?;
                Ok(ddea_record::control::start_request(snapshot, root, plan))
            })?;
            Ok(request)
        };
        Some(checked().map_err(|e| {
            let name = source.file_name().unwrap_or_default().to_string_lossy();
            let response = control_inspection::failure(&e, &name, model, "file");
            let status = if response["diagnostics"][0]["code"] == "trust.denied" {
                5
            } else {
                2
            };
            Failure { status, response }
        })?)
    } else {
        None
    };
    if model.pointer("/experiment/workload").is_none() {
        return Err(Failure::new(
            5,
            source,
            "workload.unsupported",
            "/experiment/workload",
            "No workload declared",
        ));
    }
    let buck = ddea_g1::is_buck(snapshot);
    let io = |e| Failure::from_error(4, out, "io.error", e);
    reserve_output(out, expected.map(|_| source)).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            Failure::new(4, out, "output.conflict", "", &e.to_string())
        } else {
            io(e.into())
        }
    })?;
    save_snapshot(out, snapshot).map_err(io)?;
    let id = Uuid::new_v4().simple().to_string();
    let root = portable(root);
    let mut envelope;
    let payload = if let Some(request) = &control_request {
        request
    } else if let Some(report) = &circuit {
        envelope = json!({"format":CIRCUIT_START,"snapshot":snapshot,"projectRoot":root,
            "planDigest":report["planDigest"]});
        &envelope
    } else if buck {
        envelope = json!({"format":BUCK_START,"snapshot":snapshot,"projectRoot":root});
        if let Some(Replay::Legacy(frames)) = expected
            && let Some(request) = frames
                .first()
                .and_then(|frame| frame.get("voltageObservations"))
        {
            // 已验证记录的首帧与工作进程元数据必须一致，重放不读取原工程的当前视图。
            envelope["voltageObservations"] = request.clone();
        }
        &envelope
    } else if model.get("templates").is_some() {
        envelope = json!({"format":INSTANCE_START,"snapshot":snapshot});
        &envelope
    } else {
        model
    };
    let (terminal, info, manifest) = match run_worker(&id, out, payload, cancel) {
        Ok(mut session) => {
            let manifest = session
                .finish_and_publish(&id, &root, snapshot)
                .map_err(io)?;
            (
                session.result().clone(),
                session.started().clone(),
                manifest,
            )
        }
        Err(e) => {
            let result = RunResult {
                status: "failed".into(),
                error: format!("{e:#}"),
                ..Default::default()
            };
            let manifest = publish_record(
                out,
                &id,
                &root,
                snapshot,
                &result,
                &Value::Null,
                &["failed".into()],
            )
            .map_err(io)?;
            (result, Value::Null, manifest)
        }
    };
    if terminal.status != "completed" {
        return Err(Failure::new(6, out, "run.failed", "", &terminal.error));
    }
    let mut result = json!({"ok":true,"executor":"worker","simulated":manifest["simulated"],
        "workload":info["workload"],"S":manifest["S"],"D":terminal.durable,"runId":id,
        "digest":snapshot["digest"],"output":portable(out)});
    if circuit.is_some() || control {
        result["planDigest"] = info["planDigest"].clone();
        result["channels"] = info["channels"].clone();
    }
    if buck {
        result["mode"] = info["mode"].clone();
        for key in ["pi", "fixedDuty", "dutySource"] {
            if let Some(value) = info.get(key) {
                result[key] = value.clone();
            }
        }
    }
    if let Some(reference) = expected {
        let matches = match reference {
            Replay::Legacy(frames) => Recorder::verified_frames(out).eq(frames.iter().cloned()),
            Replay::Circuit(digest) => trace_digest(Recorder::verified_frames(out)) == *digest,
            Replay::Instance(expected) => {
                let mut n = 0;
                for frame in Recorder::verified_frames(out) {
                    for e in frame["events"].as_array().into_iter().flatten() {
                        if expected.get(n) != Some(&trace_digest(std::iter::once(e.clone()))) {
                            return Err(Failure::new(
                                3,
                                out,
                                "replay.difference",
                                "/waves",
                                &format!(
                                    "第 {} 个块事件不一致，块 {}，时刻 {} ps。",
                                    n + 1,
                                    e["source"],
                                    e["tick"]
                                ),
                            ));
                        }
                        n += 1;
                    }
                }
                result["comparedEvents"] = n.into();
                n == expected.len()
            }
        };
        if !matches {
            return Err(Failure::new(
                3,
                out,
                "replay.difference",
                "",
                "重新计算的提交帧与原记录不一致。",
            ));
        }
        result["match"] = true.into();
    }
    Ok(result)
}
