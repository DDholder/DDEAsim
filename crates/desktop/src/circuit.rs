//! 通用电路预检只产生回执。启动作业时从冻结文档再次解析依赖并核对回执。
use super::project_ops::{ProjectOps, requires_native_trust, template_digest};
use anyhow::{Context, Result, ensure};
use ddea_app::Diagnostic;
use ddea_project::Project;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::{Component, Path, PathBuf, Prefix},
};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, PartialEq)]
pub struct Receipt {
    source: Option<PathBuf>,
    revision: u64,
    document: String,
    plan: String,
}

/// 窗口线程只保留最后一次排队请求。正在求解的任务在有界初始化结束后交回结果，
/// 通过代次丢弃过期或已取消的回执。预检不继承原生执行权限。
#[derive(Default)]
pub(super) struct Reviews {
    generation: u64,
    current_id: Option<String>,
    busy: bool,
    pending: Option<Value>,
}

impl Reviews {
    pub(super) fn cancel(&mut self, id: Option<&str>) {
        if id.is_none() || id == self.current_id.as_deref() {
            self.generation = self.generation.wrapping_add(1);
            self.current_id = None;
            self.pending = None;
        }
    }

    pub(super) fn submit(&mut self, ops: &mut ProjectOps, request: &Value) {
        self.cancel(None);
        ops.circuit_receipt = None;
        self.current_id = request["requestId"].as_str().map(str::to_owned);
        self.pending = Some(request.clone());
    }

    pub(super) fn start(
        &mut self,
        ops: &ProjectOps,
        notify: super::job_runner::JobNotify,
    ) -> Result<()> {
        if self.busy {
            return Ok(());
        }
        let Some(request) = self.pending.take() else {
            return Ok(());
        };
        let generation = self.generation;
        let root_path = ops.root_path.clone();
        std::thread::Builder::new()
            .name("circuit-review".into())
            .spawn(move || {
                let (reply, receipt) = std::panic::catch_unwind(|| {
                    let mut context = ProjectOps {
                        root_path,
                        ..Default::default()
                    };
                    let reply = compile(&mut context, &request);
                    (reply, context.circuit_receipt)
                })
                .unwrap_or_else(|_| {
                    (
                        json!({"requestId":request["requestId"],"error":"电路预检异常终止。"}),
                        None,
                    )
                });
                notify.push(super::job_runner::JobEvent::CircuitReview {
                    generation,
                    reply,
                    receipt,
                });
            })
            .context("无法启动后台电路预检。")?;
        self.busy = true;
        Ok(())
    }

    pub(super) fn finish(
        &mut self,
        ops: &mut ProjectOps,
        generation: u64,
        receipt: Option<Receipt>,
    ) -> bool {
        self.busy = false;
        if self.generation != generation {
            return false;
        }
        ops.circuit_receipt = receipt;
        self.current_id = None;
        true
    }
}

fn error(code: &str, pointer: &str, message: &str) -> Diagnostic {
    let mut diagnostic = Diagnostic::new(code, message);
    diagnostic.pointer = pointer.to_owned();
    diagnostic
}

pub(super) fn diagnostics(diagnostic: Diagnostic, doc: &Value) -> Vec<Value> {
    diagnostic
        .into_list()
        .into_iter()
        .map(|d| {
            let mut item = json!(d);
            item["severity"] = json!("error");
            let suggestion = match d.code.as_str() {
                "trust.denied" if d.pointer.starts_with("/components/") => {
                    "请核对所示元件的参数名称和类型，并确认工作台与内置执行器来自同一版本。"
                }
                "trust.denied" => "请移除外部原生代码，或使用已授权的专用运行目标。",
                "circuit.stale_plan" => "请重新检查当前电路后再运行。",
                "circuit.source" => "请重新打开工程，或在独立电路中仅使用内置元件。",
                _ if d.pointer.starts_with("/experiment") => {
                    "请检查仿真时钟、激励、反馈与测点设置。"
                }
                _ => "请检查所示元件的端子、参考地、参数与所属网络。",
            };
            item["suggestion"] = json!(suggestion);
            if !d
                .message
                .chars()
                .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
            {
                item["message"] = json!(format!("无法编译电路，{suggestion}"));
            }
            if let Some(index) = d
                .pointer
                .strip_prefix("/components/")
                .and_then(|p| p.split('/').next())
                .and_then(|s| s.parse::<usize>().ok())
                && let Some(id) = doc["components"][index]["id"].as_str()
            {
                item["componentId"] = json!(id);
            }
            item
        })
        .collect()
}

fn standalone(doc: &Value) -> bool {
    doc.get("experimentRoot").is_none()
        && doc.get("templates").is_none()
        && ["instances", "resources"].into_iter().all(|key| {
            doc.get(key)
                .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
        })
        && !requires_native_trust(doc, None)
        && !doc["components"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| c["type"] == "CBlock")
}

/// 绝不从未绑定的编辑器退回上一次打开的工程目录。
pub(super) fn source(ops: &ProjectOps, request: &Value) -> Result<Option<PathBuf>, Diagnostic> {
    let doc = &request["frozenDocument"];
    if doc["kind"] != "circuit"
        || doc["experiment"]["workload"]["kind"] != "circuit-l1"
        || doc.get("experimentRoot").is_some()
        || request["frozenRevision"].as_u64().is_none()
        || request.get("voltageObservations").is_some()
    {
        return Err(error(
            "circuit.request",
            "/experiment/workload",
            "请传递完整的通用 L1 电路修订，测点必须属于冻结的实验。",
        ));
    }
    if request["sourcePath"].is_null() && standalone(doc) {
        return Ok(None);
    }
    if let Some(path) = request["sourcePath"].as_str().map(Path::new)
        && Some(path) == ops.root_path.as_deref()
        && path.is_file()
    {
        return Ok(Some(path.to_path_buf()));
    }
    Err(error(
        "circuit.source",
        "/sourcePath",
        "工程路径未绑定或临时电路包含外部依赖。",
    ))
}

fn receipt(source: Option<PathBuf>, request: &Value, digest: &str) -> Receipt {
    Receipt {
        source,
        revision: request["frozenRevision"].as_u64().unwrap_or_default(),
        document: template_digest(&request["frozenDocument"]),
        plan: digest.to_owned(),
    }
}

pub(super) fn check_receipt(
    ops: &ProjectOps,
    request: &Value,
    plan: &Value,
) -> Result<(), Diagnostic> {
    let path = source(ops, request)?;
    if let Some(digest) = plan.as_str().filter(|s| !s.is_empty())
        && request["circuitPlanDigest"] == digest
        && ops.circuit_receipt.as_ref() == Some(&receipt(path, request, digest))
    {
        return Ok(());
    }
    Err(error(
        "circuit.stale_plan",
        "/circuitPlanDigest",
        "预检回执缺失，或电路修订、测量计划及外部依赖已变化。",
    ))
}

fn prepare(ops: &mut ProjectOps, request: &Value) -> Result<Value, Diagnostic> {
    let bound = source(ops, request)?;
    let temporary;
    let path = if let Some(path) = &bound {
        path.clone()
    } else {
        temporary = tempfile::tempdir()
            .map_err(|_| error("io.error", "", "无法创建独立电路的临时目录。"))?;
        temporary.path().join("unsaved.ddec")
    };
    let document = &request["frozenDocument"];
    if let Err((_, diag)) = ops.verify_trust_for_run(&path, document) {
        return Err(error(
            "trust.denied",
            "/components",
            diag["message"].as_str().unwrap_or("缺少原生运行授权。"),
        ));
    }
    let report = ddea_app::compile_circuit(&Project {
        source: path,
        document: document.clone(),
    })?;
    let digest = report["planDigest"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| error("circuit.plan", "", "编译结果缺少执行计划摘要。"))?;
    ops.circuit_receipt = Some(receipt(bound, request, digest));
    Ok(report)
}

pub(super) fn compile(ops: &mut ProjectOps, request: &Value) -> Value {
    ops.circuit_receipt = None;
    let mut reply = match prepare(ops, request) {
        Ok(mut report) => {
            report["ok"] = json!(true);
            if !report["diagnostics"].is_array() {
                report["diagnostics"] = json!([]);
            }
            report
        }
        Err(d) => json!({"ok":false, "diagnostics":diagnostics(d, &request["frozenDocument"])}),
    };
    reply["requestId"] = request["requestId"].clone();
    reply["frozenRevision"] = request["frozenRevision"].clone();
    reply
}

/// 只认启动时指定的临时夹具目录，不从页面或随后打开的工程获取写入目标。
pub(super) fn smoke_target(project: Option<&Path>, name: Option<&str>) -> Result<Option<PathBuf>> {
    let Some(name) = name.filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    let stem = name
        .strip_suffix(".ddec")
        .context("冒烟文件名必须使用 .ddec 后缀。")?;
    let first = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    ensure!(
        !first.is_empty()
            && name.len() <= 180
            && stem
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.'))
            && !stem.ends_with('.')
            && !matches!(first.as_str(), "AUX" | "CON" | "PRN" | "NUL")
            && !["COM", "LPT"]
                .iter()
                .any(|key| first.strip_prefix(key).is_some_and(|n| matches!(
                    n,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                ))),
        "冒烟写入只允许指定普通文件名。"
    );
    let entry = project
        .filter(|p| p.is_file())
        .context("未指定冒烟入口工程。")?;
    let folder = entry
        .parent()
        .context("未找到入口工程目录。")?
        .canonicalize()?;
    let temp = std::env::temp_dir().canonicalize()?;
    ensure!(
        folder != temp
            && folder.starts_with(&temp)
            && entry.canonicalize()?.parent() == Some(folder.as_path()),
        "冒烟写入仅限临时目录下的独立工程目录。"
    );
    Ok(Some(std::path::absolute(entry)?.with_file_name(name)))
}

fn validate_template(doc: &Value) -> Result<()> {
    let allowed = [
        "schemaVersion",
        "interfaceVersion",
        "kind",
        "projectId",
        "ports",
        "parameters",
        "components",
        "netBindings",
        "view",
    ];
    ensure!(
        doc.as_object()
            .is_some_and(|obj| obj.keys().all(|k| allowed.contains(&k.as_str())))
            && standalone(doc)
            && doc["view"]
                .get("openNets")
                .is_none_or(|nets| nets.as_array().is_some_and(Vec::is_empty))
            && doc["components"]
                .as_array()
                .is_some_and(|parts| !parts.is_empty())
            && doc.get("parameters").is_none_or(Value::is_array),
        "模板只能包含完整的独立电路、端口、参数、绑定与视图。"
    );
    let ports = doc["ports"].as_array().context("模板缺少端口。")?;
    let bindings = doc["netBindings"]
        .as_array()
        .context("模板缺少端口绑定。")?;
    ensure!(
        !ports.is_empty()
            && ports.len() == bindings.len()
            && ports.iter().all(|port| port["kind"] == "physical"
                && port["direction"] == "inout"
                && bindings
                    .iter()
                    .filter(|b| b["instanceId"] == "self"
                        && b["portId"] == port["portId"]
                        && b["node"].as_str().is_some_and(|s| !s.is_empty())
                        && doc["components"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|c| c["p"] == b["node"] || c["n"] == b["node"]))
                    .count()
                    == 1),
        "每个模板端口必须唯一绑定到本电路的实际节点。"
    );
    Ok(())
}

pub(super) fn save_as(
    ops: &ProjectOps,
    request: &Value,
    template: bool,
    busy: bool,
    choose: impl FnOnce() -> Result<Option<PathBuf>>,
) -> Result<Option<PathBuf>> {
    ensure!(!busy, "当前无法另存电路，请在作业结束后重试。");
    let doc = &request["document"];
    let migration = request.get("sourcePath").is_some();
    ensure!(
        request
            .as_object()
            .is_some_and(|m| m.len() == 2 + usize::from(migration))
            && request["requestId"].is_string()
            && doc["kind"] == "circuit"
            && (if template {
                !migration
            } else {
                doc["experiment"]["workload"]["kind"] == "circuit-l1"
            })
            && doc.get("experimentRoot").is_none()
            && (migration || standalone(doc)),
        "只可另存独立电路，或为当前打开的旧格式工程创建副本。"
    );
    if migration {
        return save_migration(ops, request).map(Some);
    }
    if template {
        validate_template(doc)?;
    }
    ddea_project::validate_project(&Project {
        source: "circuit.ddec".into(),
        document: doc.clone(),
    })
    .context("电路工程结构无效，请修复后保存。")?;
    let Some(path) = choose()? else {
        return Ok(None);
    };
    write_temp(&path, doc)?
        .persist_noclobber(&path)
        .context("无法保存新工程，请检查目录权限并使用未占用的文件名。")?;
    Ok(Some(path))
}

/// 限定为同一目录下的新根文件。所有相对路径仍指向原来的只读依赖。
fn save_migration(ops: &ProjectOps, request: &Value) -> Result<PathBuf> {
    let root = ops
        .root_path
        .as_deref()
        .context("未打开需要另存的原工程。")?;
    let original = ops
        .saved_root_document
        .as_ref()
        .context("未找到旧工程的根文档。")?;
    let doc = &request["document"];
    ensure!(
        request["sourcePath"].as_str().map(Path::new) == Some(root)
            && original["projectId"] == doc["projectId"]
            && original["experiment"]["workload"]["kind"] == "buck-g1",
        "另存请求与当前打开的旧格式工程不符。"
    );
    ensure!(
        ddea_project::read_json(root).ok().as_ref() == Some(original),
        "原工程已更改，请先重新打开并核对差异。"
    );
    ddea_project::resolve_project_tree(&Project {
        source: root.to_owned(),
        document: doc.clone(),
    })
    .context("组合工程或相对依赖无效，请修复后再迁移。")?;
    let stem = root
        .file_stem()
        .and_then(|name| name.to_str())
        .context("原工程文件名无效。")?;
    let mut file = write_temp(root, doc)?;
    for number in 1..=1000 {
        let suffix = if number == 1 {
            String::new()
        } else {
            format!("-{number}")
        };
        let path = root.with_file_name(format!("{stem}.circuit-l1{suffix}.ddec"));
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => file = e.file,
            Err(_) => anyhow::bail!("无法保存迁移副本，请检查目录权限。"),
        }
    }
    anyhow::bail!("同名迁移副本过多，请先整理原工程目录。")
}

fn write_temp(path: &Path, doc: &Value) -> Result<NamedTempFile> {
    ensure!(
        path.is_absolute()
            && matches!(path.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            && path.components().all(|c| match c {
                Component::Normal(v) => !v.to_string_lossy().contains(':'),
                Component::ParentDir => false,
                _ => true,
            })
            && path.extension().is_some_and(|v| v == "ddec"),
        "请选择本地磁盘上的 .ddec 文件。"
    );
    let mut file = NamedTempFile::new_in(path.parent().context("未找到工程目录。")?)
        .context("无法创建临时工程文件。")?;
    writeln!(file, "{}", serde_json::to_string_pretty(doc)?).context("无法写入工程文件。")?;
    file.as_file().sync_all().context("无法同步工程文件。")?;
    Ok(file)
}

#[cfg(test)]
pub(super) fn divider() -> Value {
    json!({"schemaVersion":"1.0","interfaceVersion":"1.0","projectId":"bench",
        "kind":"circuit","ports":[],
        "components":[
            {"type":"Voltage","id":"E","p":"a","n":"0","value":9},
            {"type":"R","id":"ra","p":"a","n":"b","value":1000},
            {"type":"R","id":"rb","p":"b","n":"0","value":2000},
            {"type":"Ground","id":"ref"}
        ],
        "experiment":{"workload":{"kind":"circuit-l1"},"samplePeriod":0.00001,
            "endTime":0.000025,"observations":{"version":1,"pairs":[{"p":"0","n":"b"},{"p":"b","n":"b"}]}}
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn voltage_internal_resistance_passes_desktop_preflight_without_native_trust() {
        let mut ops = ProjectOps::default();
        let mut doc = divider();
        doc["components"][0]["id"] = json!("Vin");
        doc["components"][0]["modelLevel"] = json!("engineering");
        doc["components"][0]["internalResistance"] = json!(0.05);
        let mut req = json!({"requestId":"vin","frozenRevision":1,"frozenDocument":doc});
        let report = compile(&mut ops, &req);
        assert_eq!(report["ok"], true, "{report}");
        assert!(
            report["channels"]
                .as_array()
                .unwrap()
                .iter()
                .any(|ch| ch["component"] == "Vin"
                    && ch["kind"] == "power"
                    && ch["role"] == "loss")
        );

        req["frozenDocument"]["components"][0]["unknownField"] = json!(1);
        let rejected = compile(&mut ops, &req);
        let diagnostic = &rejected["diagnostics"][0];
        assert_eq!(diagnostic["code"], "trust.denied", "{rejected}");
        assert_eq!(diagnostic["pointer"], "/components/0/unknownField");
        assert_eq!(diagnostic["componentId"], "Vin");
        assert!(
            diagnostic["suggestion"]
                .as_str()
                .unwrap()
                .contains("同一版本")
        );
    }

    #[test]
    fn topology_latest_preflight_only_and_cancel() -> Result<()> {
        use super::super::job_runner::{JobEvent, JobNotify};
        let (tx, rx) = std::sync::mpsc::channel();
        let notifier = JobNotify::new(tx, None, Default::default());
        let mut reviews = Reviews::default();
        let mut ops = ProjectOps::default();
        let request = |id| json!({"requestId":format!("r{id}"),"frozenRevision":id,"frozenDocument":divider()});
        for id in 1..=3 {
            reviews.submit(&mut ops, &request(id));
            reviews.start(&ops, notifier.clone())?;
        }
        for id in [1, 3, 4] {
            if id == 4 {
                reviews.submit(&mut ops, &request(id));
                reviews.start(&ops, notifier.clone())?;
                reviews.cancel(Some("r4"));
            }
            let JobEvent::CircuitReview {
                generation,
                reply,
                receipt,
            } = rx.recv_timeout(std::time::Duration::from_secs(5))?
            else {
                panic!("应收到电路预检回执")
            };
            assert_eq!(reply["frozenRevision"], id);
            assert_eq!(reply["ok"], true, "{reply}");
            assert_eq!(reviews.finish(&mut ops, generation, receipt), id == 3);
            assert_eq!(ops.circuit_receipt.is_some(), id == 3);
            reviews.start(&ops, notifier.clone())?;
        }
        Ok(())
    }

    #[test]
    fn topology_template_export_and_smoke_limits() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let entry = tmp.path().join("root.ddec");
        fs::write(&entry, divider().to_string())?;
        let mut ops = ProjectOps::default();
        ops.open_path(&entry);
        let original = ops.root_document.clone();
        let doc = json!({"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit","projectId":"filter",
            "ports":[{"portId":"line","name":"line","kind":"physical","direction":"inout","clockId":"continuous","dtype":"double","width":1,"unit":"V"}],
            "parameters":[{"parameterId":"r","default":10,"unit":"ohm","visible":true,"structural":false}],
            "components":[{"id":"R","type":"R","p":"bus","n":"out","parameter":"r"},
                {"id":"C","type":"C","p":"out","n":"0","value":0.001,"initialVoltage":0}],
            "netBindings":[{"instanceId":"self","portId":"line","node":"bus"}],
            "view":{}
        });
        let request = json!({"requestId":"template","document":doc});
        assert!(smoke_target(None, None)?.is_none());
        assert!(smoke_target(None, Some("child.ddec")).is_err());
        assert!(
            smoke_target(
                Some(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("Cargo.toml")
                        .as_path()
                ),
                Some("child.ddec")
            )
            .is_err()
        );
        for bad in [
            "../x.ddec",
            "..\\x.ddec",
            "C:\\x.ddec",
            "test.txt",
            "a:b.ddec",
            "NUL.ddec",
            "COM1.ddec",
            ".ddec",
        ] {
            assert!(smoke_target(Some(&entry), Some(bad)).is_err(), "{bad}");
        }
        let pick = || smoke_target(Some(&entry), Some("滤波器.ddec"));
        assert!(save_as(&ops, &request, true, false, || Ok(None))?.is_none());
        let path = save_as(&ops, &request, true, false, pick)?.unwrap();
        assert_eq!(ddea_project::read_json(&path)?, doc);
        assert!(save_as(&ops, &request, true, false, pick).is_err());
        for name in [
            "experiment",
            "instances",
            "resources",
            "templates",
            "experimentRoot",
            "native",
            "workload",
        ] {
            let mut invalid = request.clone();
            invalid["document"][name] = json!([]);
            assert!(
                save_as(&ops, &invalid, true, false, || unreachable!()).is_err(),
                "{name}"
            );
        }
        assert_eq!(ops.root_path.as_deref(), Some(entry.as_path()));
        assert_eq!(ops.root_document, original);
        assert_eq!(ddea_project::read_json(&entry)?, divider());
        Ok(())
    }

    #[test]
    fn topology_save_new_preserves_previous_and_refuses_overwrite() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("new.ddec");
        let ops = ProjectOps::default();
        let req = json!({"requestId":"1","document":divider()});
        for (template, busy) in [(true, false), (false, true)] {
            assert!(save_as(&ops, &req, template, busy, || unreachable!()).is_err());
        }
        assert!(save_as(&ops, &req, false, false, || Ok(None))?.is_none());
        let mut injected = req.clone();
        injected["path"] = json!(file);
        assert!(save_as(&ops, &injected, false, false, || unreachable!()).is_err());
        save_as(&ops, &req, false, false, || Ok(Some(file.clone())))?;
        assert_eq!(ddea_project::read_json(&file)?, divider());
        let mut changed = req.clone();
        changed["document"]["components"][1]["value"] = json!(999);
        assert!(save_as(&ops, &changed, false, false, || Ok(Some(file.clone()))).is_err());
        assert_eq!(ddea_project::read_json(&file)?, divider());
        let mut ops = ProjectOps::default();
        let (loaded, trust, failed) = ops.open_path(&file);
        assert!(!failed);
        assert_eq!(loaded["document"], divider());
        assert_eq!(trust["trustGranted"], false);
        Ok(())
    }

    #[test]
    fn topology_dual_entry_rejects_changes_to_preflight_dependencies() -> Result<()> {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/app/fixtures/a3/v06_buck_coupled");
        let dir = tempfile::tempdir()?;
        for name in [
            "buck_circuit_entry.ddec",
            "buck_control_entry.ddea",
            "buck_pi.ddea",
            "buck_coupled.ddec",
            "buck-model.json",
        ] {
            fs::copy(fixtures.join(name), dir.path().join(name))?;
        }
        let mut ops = ProjectOps::default();
        let root = dir.path().join("buck_coupled.ddec");
        let mut doc = ddea_project::read_json(&root)?;
        doc["experiment"]["workload"]["kind"] = json!("circuit-l1");
        doc["experiment"]["feedback"] = json!({"p":"out","n":"0"});
        let mut request =
            json!({"requestId":"v06","frozenDocument":doc,"sourcePath":root,"frozenRevision":1});
        let mut previous = Value::Null;
        for alias in ["buck_circuit_entry.ddec", "buck_control_entry.ddea"] {
            let (_, _, bad) = ops.open_path(&dir.path().join(alias));
            assert!(!bad);
            let report = compile(&mut ops, &request);
            assert_eq!(report["ok"], true, "{report}");
            if previous != Value::Null {
                assert_eq!(previous, report["planDigest"]);
            }
            previous = report["planDigest"].clone();
        }
        request["circuitPlanDigest"] = previous.clone();
        let original = fs::read(&root)?;
        let migration = json!({"requestId":"save","sourcePath":root,"document":doc});
        assert!(ops.save(Some(&root), &doc, false).is_err());
        // 控制入口整定后会校验通用 L1 草稿。它只能另存，不能覆盖旧格式根文件。
        ops.validate_tree(Some(&root), &doc);
        assert_eq!(ops.root_document.as_ref(), Some(&doc));
        assert!(ops.save(Some(&root), &doc, false).is_err());
        let copy = save_as(&ops, &migration, false, false, || unreachable!())?.unwrap();
        let second = save_as(&ops, &migration, false, false, || unreachable!())?.unwrap();
        assert_eq!(copy, root.with_file_name("buck_coupled.circuit-l1.ddec"));
        assert_eq!(
            second,
            root.with_file_name("buck_coupled.circuit-l1-2.ddec")
        );
        assert_eq!(ddea_project::read_json(&copy)?, doc);
        assert_eq!(fs::read(&root)?, original);
        let mut invalid = migration.clone();
        invalid["sourcePath"] = json!(copy);
        assert!(save_as(&ops, &invalid, false, false, || unreachable!()).is_err());
        assert_eq!(ops.root_path.as_ref(), Some(&root));
        let mut external = ddea_project::read_json(&root)?;
        external["view"] = json!({"zoom":2});
        fs::write(&root, external.to_string())?;
        assert!(save_as(&ops, &migration, false, false, || unreachable!()).is_err());
        fs::write(&root, &original)?;
        let mut restored = ProjectOps::default();
        let (loaded, trust, bad) = restored.open_path(&copy);
        assert!(!bad);
        assert_eq!(trust["trustGranted"], false);
        let mut reopened = request.clone();
        reopened["sourcePath"] = json!(copy);
        reopened["frozenDocument"] = loaded["document"].clone();
        assert_eq!(compile(&mut restored, &reopened)["planDigest"], previous);
        restored.save(Some(&copy), &doc, false)?;
        let control = dir.path().join("buck_pi.ddea");
        let mut changed = ddea_project::read_json(&control)?;
        changed["probes"][0]["name"] = json!("新控制通道");
        fs::write(control, changed.to_string())?;
        let mut runner = super::super::job_runner::JobRunner::default();
        let response = runner
            .start_job(&mut ops, None, &request)
            .initial_job_status;
        assert_eq!(response["status"], "failed", "{response}");
        assert_eq!(
            response["diagnostics"][0]["code"], "circuit.stale_plan",
            "{response}"
        );
        assert!(!dir.path().join(".ddea_runs").exists());
        Ok(())
    }

    #[test]
    fn topology_preflight_pins_revision_source_digest_and_reports_terminal() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("root.ddec");
        fs::write(&file, divider().to_string())?;
        let mut ops = ProjectOps::default();
        ops.open_path(&file);
        let mut req = json!({"requestId":"pre","frozenRevision":2,"sourcePath":file,"frozenDocument":divider()});
        let reply = compile(&mut ops, &req);
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["samples"], 4);
        assert_eq!(reply["requestId"], "pre");
        let digest = &reply["planDigest"];
        req["circuitPlanDigest"] = digest.clone();
        check_receipt(&ops, &req, digest)?;
        for (ptr, alt) in [
            ("/sourcePath", Value::Null),
            ("/frozenRevision", json!(3)),
            ("/circuitPlanDigest", json!("stale")),
            ("/frozenDocument/components/1/value", json!(500)),
            (
                "/frozenDocument/experiment/observations/pairs/0/p",
                json!("a"),
            ),
        ] {
            let mut changed = req.clone();
            *changed.pointer_mut(ptr).unwrap() = alt;
            assert!(check_receipt(&ops, &changed, digest).is_err(), "{ptr}");
        }
        assert!(check_receipt(&ops, &req, &json!("other")).is_err());
        let mut bad = req.clone();
        bad["frozenDocument"]["components"][1]["p"] = json!("");
        let failed = compile(&mut ops, &bad);
        assert_eq!(failed["ok"], false, "{failed}");
        assert_eq!(failed["diagnostics"][0]["componentId"], "ra", "{failed}");
        assert!(check_receipt(&ops, &req, digest).is_err());
        bad = req.clone();
        bad["frozenDocument"]["experiment"]["workload"]["mode"] = json!("native");
        assert_eq!(
            compile(&mut ops, &bad)["diagnostics"][0]["code"],
            "trust.denied"
        );
        bad["sourcePath"] = Value::Null;
        assert_eq!(
            compile(&mut ops, &bad)["diagnostics"][0]["code"],
            "circuit.source"
        );
        let mut runner = super::super::job_runner::JobRunner::default();
        let start = runner.start_job(&mut ops, None, &req);
        assert_eq!(
            start.initial_job_status["diagnostics"][0]["code"],
            "circuit.stale_plan"
        );
        assert!(!dir.path().join(".ddea_runs").exists());
        Ok(())
    }
}
