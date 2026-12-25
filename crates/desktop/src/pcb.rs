//! PCB 作业使用独立的文档、取消标志与历史记录。所有 I/O 和数值计算
//! 在工作线程中执行，原生对话框和 IPC 回执留在窗口线程。

#[path = "pcb/experiment.rs"]
mod experiment_ui;

use super::job_runner::{JobEvent, JobNotify};
use crate::{config::Launch, native::Host};
use ddea_app::pcb::{Document, chunk};
use ddea_pcb::{Analysis, Diagnostic, Mesh, Point, Study, section_mean};
use ddea_runtime::pcb::{self, Record};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};
use tempfile::NamedTempFile;

type Result<T> = std::result::Result<T, Box<Diagnostic>>;

fn error(code: &str, message: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(
        code,
        "desktop",
        message,
        "请核对当前版图与运行记录，完成或取消正在执行的作业后重试",
    ))
}
fn invalid() -> Box<Diagnostic> {
    error("pcb.request", "PCB 工作台请求字段缺失或无效")
}

fn index(p: &Value, key: &str) -> Result<usize> {
    p[key]
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(invalid)
}

fn result(p: &Value, outcome: Result<Value>) -> Value {
    let mut response =
        json!({"requestId":p["requestId"],"action":p["action"],"ok":outcome.is_ok()});
    match outcome {
        Ok(value) => response["data"] = value,
        Err(diagnostic) => {
            if diagnostic.code == "pcb.cancelled" {
                response["cancelled"] = json!(true);
            }
            response["diagnostic"] = json!(diagnostic);
        }
    }
    response
}

/// 当前会话只接收宿主签发或用户通过对话框复开的运行 ID，绝不采用界面传入的目录。
#[derive(Default)]
struct Session {
    document: Option<Document>,
    runs: BTreeMap<String, (PathBuf, String)>,
    cache: Option<Cache>,
    experiments: experiment_ui::Experiments,
}

struct Cache {
    key: (String, usize, usize),
    mesh: Mesh,
    analysis: Analysis,
}

impl Session {
    fn bind(&mut self, doc: Document) -> Value {
        let stale = doc
            .study
            .as_ref()
            .is_some_and(|s| s.board_sha256 != doc.board.sha256);
        let value = json!({"board":doc.board,"study":doc.study,"name":doc.name,"boardPath":doc.board_path,"stale":stale});
        self.document = Some(doc);
        self.cache = None;
        value
    }

    fn register(&mut self, dir: &Path, record: &Record) -> Result<()> {
        if let Some((_, hash)) = self.runs.get(&record.run_id)
            && hash != &record.input_digest
        {
            return Err(error(
                "pcb.record.conflict",
                "同一运行 ID 对应不同求解输入，无法合并历史记录",
            ));
        }
        self.runs.insert(
            record.run_id.clone(),
            (dir.to_owned(), record.input_digest.clone()),
        );
        Ok(())
    }

    fn lookup(&self, id: &Value) -> Result<&(PathBuf, String)> {
        self.runs
            .get(id.as_str().ok_or_else(invalid)?)
            .ok_or_else(|| error("pcb.record.missing", "该运行记录尚未在当前会话打开"))
    }

    fn verified(&self, id: &Value) -> Result<Record> {
        let (dir, hash) = self.lookup(id)?;
        let record = pcb::verify_record(dir)?;
        if record.input_digest != *hash || record.run_id != *id {
            return Err(error(
                "pcb.record.changed",
                "磁盘运行记录已更换，请重新打开",
            ));
        }
        Ok(record)
    }

    fn field(&mut self, p: &Value) -> Result<&Cache> {
        let key = (
            p["runId"].as_str().ok_or_else(invalid)?.to_owned(),
            index(p, "pathIndex")?,
            index(p, "levelIndex")?,
        );
        if self.cache.as_ref().is_none_or(|c| c.key != key) {
            let (dir, hash) = self.lookup(&p["runId"])?;
            let (mesh, analysis) = pcb::read_bound_level(dir, key.1, key.2, &key.0, hash)?;
            self.cache = Some(Cache {
                key,
                mesh,
                analysis,
            });
        }
        self.cache.as_ref().ok_or_else(invalid)
    }

    fn handle(
        &mut self,
        p: &Value,
        chosen: Option<&Path>,
        runs: &Path,
        cancel: &AtomicBool,
        notify: &JobNotify,
    ) -> Result<Value> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Box::new(Diagnostic::cancelled()));
        }
        let selected = || chosen.ok_or_else(|| Box::new(Diagnostic::cancelled()));
        match p["action"].as_str().unwrap_or_default() {
            "experimentPlan" | "experimentRun" | "experimentPart" | "experimentHistory"
            | "experimentCompare" | "experimentExport" | "experimentWindow" => {
                self.experiment_request(p, chosen, runs, cancel, notify)
            }
            "open" => Ok(self.bind(Document::open(selected()?)?)),
            "demo" => {
                let case = match p.get("case") {
                    None => "t04-gnd-a",
                    Some(v) => v.as_str().ok_or_else(invalid)?,
                };
                let path = pcb::demo::case_path(case)?;
                let doc = Document::open(&path)?;
                if doc.board.sha256 != pcb::demo::BOARD_SHA256 {
                    return Err(error("pcb.demo.changed", "演示版图已变更，请恢复 EKA 原件"));
                }
                let mut value = self.bind(doc);
                value["demoCase"] = json!(case);
                Ok(value)
            }
            "history" => {
                let dir = selected()?;
                let record = pcb::verify_record(dir)?;
                let document = Document::open(&dir.join("study.json"))?;
                if document.board.sha256 != record.study.board_sha256 {
                    return Err(error(
                        "pcb.record.changed",
                        "记录中的冻结版图与运行摘要不符",
                    ));
                }
                self.register(dir, &record)?;
                let mut value = self.bind(document);
                value["runId"] = json!(record.run_id);
                value["record"] = json!(record);
                value["dir"] = json!(dir);
                Ok(value)
            }
            "save" | "preview" | "run" => {
                let doc = self
                    .document
                    .as_ref()
                    .ok_or_else(|| error("pcb.no_board", "请先打开 PCB 版图或独立分析配置"))?;
                let study: Study = serde_json::from_value(p["study"].clone()).map_err(|_| {
                    error("pcb.study.schema", "配置字段、数值或单位无效，请检查输入")
                })?;
                if p["action"] == "save" {
                    let path = selected()?;
                    let rebased = doc.for_save(study, path)?;
                    write_study(path, &rebased)?;
                    self.document = Some(Document::open(path)?);
                    return Ok(json!({"study":rebased,"path":path}));
                }
                let bytes = doc.checked_bytes(&study)?;
                let frozen = pcb::freeze(study, &bytes)?;
                drop(bytes);
                if p["action"] == "preview" {
                    return Ok(json!(pcb::preview(&frozen, cancel)?));
                }
                self.cache = None;
                if !ddea_project::local_root(runs) || fs::create_dir_all(runs).is_err() {
                    return Err(error("pcb.output", "无法创建本地 PCB 运行目录"));
                }
                let dir = runs.join(uuid::Uuid::new_v4().to_string());
                let record = pcb::run(&frozen, &dir, cancel, |progress| {
                    // 最终结果仅由 pcb.result.v1 通知一次。
                    if !matches!(progress.stage, "completed" | "failed" | "cancelled") {
                        notify.push(JobEvent::PcbProgress(
                            json!({"action":"run","requestId":p["requestId"],"progress":progress}),
                        ));
                    }
                })?;
                self.register(&dir, &record)?;
                Ok(json!({"dir":dir,"runId":record.run_id,"record":record}))
            }
            "level" => {
                let c = self.field(p)?;
                let part = chunk(
                    &c.mesh,
                    &c.analysis.solution,
                    index(p, "offset")?,
                    index(p, "limit")?,
                )?;
                Ok(json!(part))
            }
            "section" => {
                let c = self.field(p)?;
                let point = |key: &str| -> Result<Point> {
                    serde_json::from_value(p[key].clone()).map_err(|_| invalid())
                };
                let mean = section_mean(
                    &c.mesh,
                    &c.analysis.solution,
                    index(p, "layer")?,
                    point("start")?,
                    point("end")?,
                )?;
                Ok(json!({"meanApm2":mean}))
            }
            "compare" | "export" => {
                let a = self.verified(&p["a"])?;
                let b = self.verified(&p["b"])?;
                if p["action"] == "export" {
                    let path = selected()?;
                    if !path
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("md"))
                    {
                        return Err(error("pcb.report.extension", "对照报告须保存为 .md 文件"));
                    }
                    Ok(json!({"path":path,"comparison":pcb::export_comparison(&a,&b,path)?}))
                } else {
                    Ok(json!(pcb::compare(&a, &b)))
                }
            }
            _ => Err(invalid()),
        }
    }
}

fn write_study(path: &Path, study: &Study) -> Result<()> {
    let fail = || {
        error(
            "pcb.study.save",
            "无法另存 PCB 配置，请选择新的本地 JSON 文件名",
        )
    };
    if !ddea_project::local_root(path)
        || !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("json"))
    {
        return Err(fail());
    }
    let mut file = NamedTempFile::new_in(path.parent().ok_or_else(fail)?).map_err(|_| fail())?;
    let data = serde_json::to_vec_pretty(study).map_err(|_| fail())?;
    if data.len() > 4 << 20 {
        return Err(fail());
    }
    file.write_all(&data)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| fail())?;
    file.persist_noclobber(path).map_err(|_| fail())?;
    Ok(())
}

#[derive(Default)]
pub(super) struct Runner {
    active: Option<Active>,
    session: Arc<Mutex<Session>>,
}
struct Active {
    id: String,
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

impl Runner {
    pub(super) fn finish(&mut self) {
        if let Some(job) = self.active.take() {
            job.cancel.store(true, Ordering::Relaxed);
            let _ = job.worker.join();
        }
    }

    fn start(
        &mut self,
        p: &Value,
        chosen: Option<PathBuf>,
        runs: PathBuf,
        notify: JobNotify,
    ) -> Result<()> {
        let id = p["requestId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .ok_or_else(invalid)?
            .to_owned();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let session = Arc::clone(&self.session);
        let request = p.clone();
        let worker = thread::Builder::new()
            .name("PCB 仿真分析".into())
            .spawn(move || {
                let fail = || {
                    error(
                        "pcb.worker",
                        "PCB 工作线程异常终止，已有完整记录仍可重新打开",
                    )
                };
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut session = session.lock().unwrap_or_else(|poisoned| {
                        let mut state = poisoned.into_inner();
                        *state = Session::default();
                        session.clear_poison();
                        state
                    });
                    session.handle(&request, chosen.as_deref(), &runs, &flag, &notify)
                }))
                .unwrap_or_else(|_| Err(fail()));
                notify.push(JobEvent::PcbTerminal(result(&request, outcome)));
            })
            .map_err(|_| error("pcb.worker", "无法启动 PCB 工作线程"))?;
        self.active = Some(Active { id, cancel, worker });
        Ok(())
    }

    pub(super) fn request(
        &mut self,
        host: &mut Host,
        config: &Launch,
        p: &Value,
        notify: JobNotify,
    ) -> anyhow::Result<()> {
        let action = p["action"].as_str().unwrap_or_default();
        let immediate = if action == "cancel" {
            let found = self.active.as_ref().is_some_and(|job| {
                if p["targetId"] != job.id {
                    return false;
                }
                job.cancel.store(true, Ordering::Relaxed);
                true
            });
            Ok(json!({"accepted":found}))
        } else if self.active.is_some() {
            Err(error("pcb.busy", "仍有未完成的 PCB 请求"))
        } else {
            let selected = if matches!(
                action,
                "open"
                    | "save"
                    | "history"
                    | "export"
                    | "experimentHistory"
                    | "experimentExport"
                    | "experimentWindow"
            ) {
                let path = if config.smoke {
                    smoke_path(config, action)
                } else {
                    host.pick_pcb(action)
                };
                if path.is_none() {
                    return host.send(
                        "pcb.result.v1",
                        result(p, Err(Box::new(Diagnostic::cancelled()))),
                    );
                }
                path
            } else {
                None
            };
            let runs = if config.smoke {
                config
                    .project
                    .as_deref()
                    .and_then(Path::parent)
                    .unwrap_or(&config.profile)
                    .join("pcb-runs")
            } else {
                std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| config.profile.clone())
                    .join("DDEAsim/pcb-runs")
            };
            match self.start(p, selected, runs, notify) {
                Ok(()) => return Ok(()),
                Err(d) => Err(d),
            }
        };
        host.send("pcb.result.v1", result(p, immediate))
    }
}

// 冒烟测试仅允许宿主进程指定的本地文件，不接受页面传入的路径。
fn smoke_path(config: &Launch, action: &str) -> Option<PathBuf> {
    let base = config.project.as_deref()?.parent()?;
    let name = std::env::var_os(format!("DDEA_SMOKE_PCB_{}", action.to_ascii_uppercase()))?;
    let path = Path::new(&name);
    if !matches!(
        path.components().collect::<Vec<_>>().as_slice(),
        [std::path::Component::Normal(_)]
    ) || name.to_string_lossy().contains(':')
    {
        return None;
    }
    Some(base.join(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc::channel, time::Duration};

    fn source(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/pcb/studies")
            .join(name)
    }

    #[test]
    fn desktop_demo_binds_eka_without_user_path() {
        let mut session = Session::default();
        let (tx, _rx) = channel();
        let notify = JobNotify::new(tx, None, Arc::new(AtomicBool::new(false)));
        let work = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let mut request = |case: &str| {
            session.handle(
                &json!({"action":"demo","case":case}),
                None,
                work.path(),
                &cancel,
                &notify,
            )
        };
        let value = request("t04-l101-a").unwrap();
        assert_eq!(value["board"]["sha256"], pcb::demo::BOARD_SHA256);
        assert_eq!(value["study"]["paths"][0]["inlet"]["reference"], "L101");
        assert_eq!(value["demoCase"], "t04-l101-a");
        assert_eq!(request("../bad").unwrap_err().code, "pcb.demo.invalid");
        assert_eq!(session.document.unwrap().name, "t04-l101-a.json");
    }

    #[test]
    fn desktop_run_preview_reopen_query_and_comparison() {
        let work = tempfile::tempdir().unwrap();
        let base = work.path();
        let config = base.join("原配置.json");
        let mut study: Study =
            serde_json::from_slice(&fs::read(source("t01.json")).unwrap()).unwrap();
        let board = source("t01.json").parent().unwrap().join(&study.board_path);
        study.board_path = "工作台试片.json".into();
        fs::copy(board, base.join(&study.board_path)).unwrap();
        fs::write(&config, serde_json::to_vec(&study).unwrap()).unwrap();
        let mut session = Session::default();
        let (tx, rx) = channel();
        let notify = JobNotify::new(tx, None, Arc::new(AtomicBool::new(false)));
        let cancel = AtomicBool::new(false);
        let mut request = |input: Value, path: Option<&Path>| {
            session.handle(&input, path, base, &cancel, &notify)
        };
        let doc = request(json!({"action":"open"}), Some(&config)).unwrap();
        let study = &doc["study"];
        assert_eq!(doc["stale"], false);
        let preview = request(json!({"action":"preview","study":study}), None).unwrap();
        let run = request(
            json!({"requestId":"测试运行","action":"run","study":study}),
            None,
        )
        .unwrap();
        assert_eq!(preview["inputDigest"], run["record"]["inputDigest"]);
        assert_eq!(run["record"]["converged"], true);
        let id = &run["runId"];
        let mut seen = 0;
        while let Ok(event) = rx.try_recv() {
            let JobEvent::PcbProgress(row) = event else {
                panic!("只应收到 PCB 作业进度")
            };
            seen += 1;
            assert_eq!(row["requestId"], "测试运行");
            assert_eq!(row["progress"]["runId"], *id);
            assert_eq!(row["progress"]["sequence"], seen);
        }
        assert!(seen >= 10);
        let target = base.join("PCB 回放.json");
        let saved = request(json!({"action":"save","study":study}), Some(&target)).unwrap();
        assert_eq!(pcb::load(&target).unwrap().digest(), preview["inputDigest"]);
        assert!(
            request(
                json!({"action":"save","study":saved["study"]}),
                Some(&target)
            )
            .is_err()
        );
        let dir = Path::new(run["dir"].as_str().unwrap());
        let reopened = request(json!({"action":"history"}), Some(dir)).unwrap();
        assert_eq!(reopened["record"], run["record"]);
        assert_eq!(reopened["board"]["sha256"], doc["board"]["sha256"]);
        let part = request(
            json!({"action":"level","runId":id,"pathIndex":0,"levelIndex":2,"offset":5,"limit":10}),
            None,
        )
        .unwrap();
        assert_eq!(part["offset"], 5);
        assert_eq!(part["cells"].as_array().unwrap().len(), 10);
        assert_eq!(part["total"], preview["paths"][0][2]["triangles"]);
        let section=request(json!({"action":"section","runId":id,"pathIndex":0,"levelIndex":2,"layer":0,"start":[0.025,0.0],"end":[0.025,0.005]}),None).unwrap();
        assert!((section["meanApm2"].as_f64().unwrap() / 1e6 - 57.142857).abs() < 0.001);
        let comparison = request(json!({"action":"compare","a":id,"b":id}), None).unwrap();
        assert_eq!(comparison["comparable"], true);
        assert_eq!(comparison["voltageDropV"]["resolved"], false);
        let exported = base.join("布局对照.md");
        let output = request(json!({"action":"export","a":id,"b":id}), Some(&exported)).unwrap();
        assert_eq!(output["comparison"], comparison);
        assert!(
            fs::read_to_string(exported)
                .unwrap()
                .contains("当前网格下差异未分辨")
        );
        assert!(request(json!({"action":"compare","a":"未知","b":id}), None).is_err());
        fs::write(dir.join("checks.json"), "损坏").unwrap();
        assert!(request(json!({"action":"history"}), Some(dir)).is_err());
    }

    #[test]
    fn worker_cancellation_publishes_one_terminal_and_preserves_binding() {
        let work = tempfile::tempdir().unwrap();
        let mut runner = Runner::default();
        let doc = Document::open(&source("t01.json")).unwrap();
        let mut study = doc.study.clone().unwrap();
        study.mesh.levels = 1;
        study.mesh.edge_m = 0.00005;
        runner.session.lock().unwrap().bind(doc);
        let (tx, rx) = channel();
        let notify = JobNotify::new(tx, None, Arc::new(AtomicBool::new(false)));
        runner
            .start(
                &json!({"requestId":"取消测试","action":"run","study":study}),
                None,
                work.path().into(),
                notify,
            )
            .unwrap();
        let event = rx.recv_timeout(Duration::from_secs(8)).unwrap();
        assert!(matches!(event, JobEvent::PcbProgress(_)));
        runner
            .active
            .as_ref()
            .unwrap()
            .cancel
            .store(true, Ordering::Relaxed);
        runner.finish();
        let terminals: Vec<_> = rx
            .try_iter()
            .filter_map(|event| match event {
                JobEvent::PcbTerminal(p) => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(terminals.len(), 1);
        assert_eq!(terminals[0]["cancelled"], true);
        assert_eq!(terminals[0]["requestId"], "取消测试");
        assert_eq!(terminals[0]["diagnostic"]["code"], "pcb.cancelled");
        let session = runner.session.lock().unwrap();
        assert!(session.document.is_some());
        assert!(session.runs.is_empty());
    }
}
