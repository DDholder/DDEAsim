mod g3_pfc;
mod p4;

use anyhow::{Context, Result};
use ddea_cli::{BUCK_START, INSTANCE_START, local_root};
use ddea_project::{Diagnostics, instance_plan, prepare_entry, read_json, verify_snapshot};
use ddea_record::{Recorder, RunResult, publish_record, verify_record};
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
    "用法：ddea validate <工程> | run <工程> --out <目录> | replay <记录> --out <目录> | recover <记录>",
    " | tune <design.json> | pfc <replay.json> | g3-pfc <闭环配置> | sweep <sweep.json>",
    " | device-preview <配置> | device <配置> --out <目录> --spice <库> --sha256 <摘要>",
    " | batch <批次> --out <目录> [--spice <库> --sha256 <摘要>]",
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
    let input = Path::new(args.get(1).ok_or_else(usage)?);
    if matches!(command, "device-preview" | "device" | "batch") {
        return p4::dispatch(command, input, &args[2..]);
    }
    let out = match (command, &args[2..]) {
        ("validate" | "recover" | "tune" | "pfc" | "g3-pfc" | "sweep", []) => None,
        ("run" | "replay", [flag, path]) if flag == "--out" && !path.is_empty() => {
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
        return replay(input, out);
    }
    let path =
        absolute(input).map_err(|e| Failure::from_error(2, input, "input.path", e.into()))?;
    path.parent()
        .filter(|root| local_root(root))
        .ok_or_else(|| Failure::new(2, input, "input.path", "", "Expected a local project"))?;
    if command == "g3-pfc" {
        return g3_pfc::run(input).map_err(|e| Failure::from_error(2, input, "pfc.closed_loop", e));
    }
    if matches!(command, "tune" | "pfc" | "sweep") {
        let design =
            read_json(input).map_err(|e| Failure::from_error(2, input, "input.invalid", e))?;
        return match command {
            "pfc" => ddea_control::pfc_replay::analyze(design),
            "sweep" => ddea_control::sweep::analyze(design),
            _ => ddea_control::buck_tuning::analyze(design),
        }
        .map_err(|e| Failure::new(2, input, "control.design", "", &e));
    }
    let (root, snapshot) =
        prepare_entry(input).map_err(|e| Failure::from_error(2, input, "input.invalid", e))?;
    if let Some(out) = out {
        return execute(&snapshot, &root, out, input, None, None);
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

fn replay(record: &Path, out: &Path) -> Reply {
    let manifest_path = record.join("manifest.json");
    let frozen_path = record.join("snapshot/input.json");
    let invalid = |e| Failure::from_error(3, &manifest_path, "record.invalid", e);
    let invalid_snapshot = |e| Failure::from_error(3, &frozen_path, "record.invalid", e);
    let manifest = read_json(&manifest_path).map_err(invalid)?;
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
    let frames = verify_record(record, &manifest, &snapshot).map_err(invalid)?;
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
) -> Result<(RunResult, Value, Vec<String>)> {
    let worker = std::env::current_exe()?.with_file_name("ddea_worker.exe");
    let mut session = RunSession::new(&worker, id, out, Duration::from_secs(10), 64)?;
    session.start(payload)?;
    let info = session.started().clone();
    if session.result().status.is_empty() {
        let steps = info["steps"].as_u64().context("Missing sample count")?;
        while session.result().status.is_empty() && session.result().last_seen < steps {
            if cancel.is_some_and(|requested| requested()) {
                session.cancel()?;
                break;
            }
            session.step()?;
        }
    }
    let terminal = session.finish()?.clone();
    Ok((terminal, info, session.transitions().to_vec()))
}

fn execute(
    snapshot: &Value,
    root: &Path,
    out: &Path,
    source: &Path,
    expected: Option<&[Value]>,
    cancel: Option<&dyn Fn() -> bool>,
) -> Reply {
    authorize_builtin(snapshot).map_err(|e| Failure::from_error(5, source, "trust.denied", e))?;
    let model = &snapshot["model"];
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
    let payload = if buck {
        envelope = json!({"format":BUCK_START,"snapshot":snapshot,"projectRoot":root});
        if let Some(request) =
            expected.and_then(|frames| frames.first()?.get("voltageObservations"))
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
    let (terminal, info, transitions) = run_worker(&id, out, payload, cancel).unwrap_or_else(|e| {
        let result = RunResult {
            status: "failed".into(),
            error: format!("{e:#}"),
            ..Default::default()
        };
        (result, Value::Null, vec!["failed".into()])
    });
    let manifest =
        publish_record(out, &id, &root, snapshot, &terminal, &info, &transitions).map_err(io)?;
    if terminal.status != "completed" {
        return Err(Failure::new(6, out, "run.failed", "", &terminal.error));
    }
    let mut result = json!({"ok":true,"executor":"worker","simulated":manifest["simulated"],
        "workload":info["workload"],"S":manifest["S"],"D":terminal.durable,"runId":id,
        "digest":snapshot["digest"],"output":portable(out)});
    if buck {
        result["mode"] = info["mode"].clone();
        for key in ["pi", "fixedDuty", "dutySource"] {
            if let Some(value) = info.get(key) {
                result[key] = value.clone();
            }
        }
    }
    if let Some(frames) = expected {
        if Recorder::read_verified(out) != frames {
            return Err(Failure::new(
                3,
                out,
                "replay.difference",
                "",
                "Committed frames differ from original",
            ));
        }
        result["match"] = true.into();
    }
    Ok(result)
}
