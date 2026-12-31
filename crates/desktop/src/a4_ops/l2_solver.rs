//! 桌面器件求解只负责授权、绑定本次 L1 和回收进程。模型、短窗、求解及落盘
//! 全部交给 P4 的 device 命令，工作台仍通过同一条记录导入路径复核波形。
use super::l2_record;
use crate::{
    bridge::{
        job_runner::{JobEvent, JobNotify, resolve_sibling_executable},
        project_ops::ProjectOps,
    },
    payload,
};
use anyhow::{Context, Result, bail, ensure};
use ddea_app::{OPEN_LOOP_REPLAY_LABEL, RunDirectoryResult, project_tree::lower_composite_run};
use ddea_project::{Project, local_root, lock_tree_snapshot, read_json};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

const WIN46: &str = "e5ef5b70cfd08a63cdfdb40fa2b610735921f624c53848363f33b20d05169576";
const BUSY: &str = "当前已有仿真或批量任务，请先停止或等待完成";

#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ContinuousWindow {
    origin_commit: u64,
    start_commit: u64,
    end_commit: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    request_id: String,
    kind: String,
    run_id: Option<String>,
    start_tick: u64,
    end_tick: u64,
    pre_run_ticks: u64,
    continuous_window: Option<ContinuousWindow>,
    card_path: Option<PathBuf>,
    #[serde(default)]
    fast_drive: bool,
    spice_path: Option<PathBuf>,
}

#[derive(Clone)]
struct L1 {
    id: String,
    dir: PathBuf,
    digest: String,
    engine: String,
}

struct Active {
    id: String,
    cancel: Arc<AtomicBool>,
    join: JoinHandle<()>,
}

#[derive(Default)]
pub(crate) struct DeviceRunner {
    active: Option<Active>,
    pending: Option<String>,
    latest: Option<L1>,
}

impl DeviceRunner {
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn reset_source(&mut self) {
        self.pending = None;
        self.latest = None;
    }

    // 只记录本窗口为当前工程实际启动的作业。打开记录、加载样例和前端传入的
    // 目录均不能成为短窗来源；后续重新冻结还会逐项比对模型与资源。
    pub fn track(&mut self, ops: &ProjectOps, input: &Value, status: &Value) {
        if status["status"] != "accepted" {
            return;
        }
        self.reset_source();
        let source = input["sourcePath"]
            .as_str()
            .map(Path::new)
            .or(ops.entry_path.as_deref());
        if source.is_some()
            && (source == ops.root_path.as_deref() || source == ops.entry_path.as_deref())
        {
            self.pending = status["runId"].as_str().map(str::to_owned);
        }
    }

    pub fn completed(&mut self, id: &str, result: &RunDirectoryResult) {
        let m = &result.manifest;
        if self.pending.as_deref() == Some(id)
            && m.run_id == id
            && result.ok
            && result.is_complete
            && result.simulated
            && m.status == "completed"
            && matches!(m.engine_version.as_str(), "buck-g1/1" | "circuit-l1/1")
        {
            self.pending = None;
            self.latest = Some(L1 {
                id: id.to_owned(),
                dir: result.run_dir.clone(),
                digest: m.digest.clone(),
                engine: m.engine_version.clone(),
            });
        }
    }

    pub fn start(
        &mut self,
        ops: &ProjectOps,
        input: &Value,
        busy: bool,
        notify: JobNotify,
    ) -> Option<Value> {
        let fail = |code, msg: &str| failure(input, code, msg);
        if busy || self.is_active() {
            return Some(fail("job.already_running", BUSY));
        }
        if !ops.trust.granted {
            return Some(fail(
                "trust.denied",
                "请先手动授予当前工程原生信任，再运行器件求解",
            ));
        }
        let Ok(req) = serde_json::from_value::<Request>(input.clone()) else {
            return Some(fail(
                "l2.invalid_request",
                "器件求解请求字段错误，时间刻度必须为非负整数",
            ));
        };
        if req.request_id.trim().is_empty() || !matches!(req.kind.as_str(), "shortWindow" | "dpt") {
            return Some(fail(
                "l2.invalid_request",
                "请指定请求标识和有效的器件求解类型",
            ));
        }
        if let Some(w) = &req.continuous_window
            && (req.kind != "shortWindow"
                || [req.start_tick, req.end_tick, req.pre_run_ticks] != [0; 3]
                || !(0 < w.origin_commit
                    && w.origin_commit < w.start_commit
                    && w.start_commit < w.end_commit))
        {
            return Some(fail(
                "l2.invalid_request",
                "连续短窗仅接受严格递增的三个提交号，从 1 开始，不能混用时钟刻度。",
            ));
        }
        let source = if req.kind == "shortWindow" {
            let Some(l1) = self
                .latest
                .as_ref()
                .filter(|r| req.run_id.as_ref() == Some(&r.id))
            else {
                return Some(fail(
                    "l2.source_mismatch",
                    "请先完成当前工程的 L1 仿真，并使用最新运行标识",
                ));
            };
            if (l1.engine == "circuit-l1/1") != req.continuous_window.is_some() {
                return Some(fail(
                    "l2.source_mismatch",
                    "通用 L1 须按提交号选窗，固定时钟 Buck 须按刻度选窗。",
                ));
            }
            Some(l1.clone())
        } else {
            None
        };
        let (Some(path), Some(document), Some(pin), Some(root)) = (
            &ops.root_path,
            &ops.root_document,
            &ops.trust.pinned_digest,
            &ops.trust.project_root,
        ) else {
            return Some(fail("trust.denied", "未找到当前工程的信任凭据，请重新授信"));
        };
        let project = Project {
            source: path.clone(),
            document: document.clone(),
        };
        let (root, pin) = (root.clone(), pin.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let token = cancel.clone();
        let id = req.request_id.clone();
        let original = input.clone();
        let task = thread::Builder::new()
            .name("ddea-l2".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    let dir = project.source.parent().context("无法确定当前工程目录")?;
                    ensure!(
                        local_root(dir)
                            && dir.canonicalize().ok().as_ref() == Some(&root)
                            && lock_tree_snapshot(&project).is_ok_and(|s| s["digest"] == pin),
                        "当前工程或资源与授信时不一致，请检查变更后重新授信"
                    );
                    if let Some(l1) = &source {
                        verify_source(&project, l1)?;
                    }
                    solve(&req, dir, source.as_ref(), &token)
                });
                let result = match result {
                    _ if token.load(Ordering::SeqCst) => {
                        failure(&original, "l2.cancelled", "器件求解已取消")
                    }
                    Ok(Ok(value)) => value,
                    Ok(Err(e)) => failure(&original, "l2.solve_failed", &e.to_string()),
                    Err(_) => failure(&original, "l2.solve_failed", "器件求解线程异常终止"),
                };
                notify.push(JobEvent::DeviceTerminal(result));
            });
        let Ok(join) = task else {
            return Some(fail("l2.solve_failed", "无法启动器件求解线程"));
        };
        self.active = Some(Active { id, cancel, join });
        None
    }

    pub fn cancel(&self, id: &str) {
        if let Some(job) = &self.active
            && job.id == id
        {
            job.cancel.store(true, Ordering::SeqCst);
        }
    }

    pub fn revoke(&mut self) {
        self.reset_source();
        if let Some(job) = &self.active {
            job.cancel.store(true, Ordering::SeqCst);
        }
    }

    pub fn finish(&mut self) {
        if let Some(job) = self.active.take() {
            let _ = job.join.join();
        }
    }
}

impl Drop for DeviceRunner {
    fn drop(&mut self) {
        self.revoke();
        self.finish();
    }
}

fn verify_source(project: &Project, l1: &L1) -> Result<()> {
    let frozen = lower_composite_run(project)
        .map_err(|_| anyhow::anyhow!("当前工程不能生成可重放的 L1 快照"))?;
    let manifest = read_json(l1.dir.join("manifest.json")).context("无法读取 L1 运行清单")?;
    ensure!(
        manifest["runId"] == l1.id
            && manifest["digest"] == l1.digest
            && manifest["engine"] == l1.engine
            && (frozen.workload_kind == "circuit-l1") == (l1.engine == "circuit-l1/1")
            && manifest["status"] == "completed"
            && manifest["recordComplete"] == true
            && manifest["simulated"] == true
            && manifest["projectRoot"].as_str().map(Path::new)
                == Some(frozen.project_root.as_path())
            && frozen.snapshot["digest"] == l1.digest
            && read_json(l1.dir.join("snapshot/input.json")).context("无法读取 L1 快照")?
                == frozen.snapshot,
        "最新 L1 记录与当前工程不一致，请重新运行 L1"
    );
    Ok(())
}

fn library(explicit: Option<&Path>, exe: &Path) -> Result<(PathBuf, String)> {
    let (path, grant) = if let Some(p) = explicit {
        (p.to_owned(), WIN46.to_owned())
    } else if let Some(path) = env::var_os("DDEA_NGSPICE") {
        (
            PathBuf::from(path),
            env::var("DDEA_NGSPICE_SHA256")
                .context("请同时设置 DDEA_NGSPICE_SHA256 以授权求解器")?
                .to_ascii_lowercase(),
        )
    } else {
        (
            exe.with_file_name("runtime").join("ngspice/ngspice.dll"),
            WIN46.to_owned(),
        )
    };
    ensure!(
        local_root(&path) && path.is_file(),
        "未找到 ngspice，请选择本机官方 Win46 动态库，或配置 DDEA_NGSPICE 和 DDEA_NGSPICE_SHA256"
    );
    ensure!(
        grant.len() == 64 && grant.bytes().all(|b| b.is_ascii_hexdigit()),
        "ngspice 授权摘要格式无效"
    );
    Ok((path, grant))
}

fn solve(req: &Request, dir: &Path, l1: Option<&L1>, cancel: &AtomicBool) -> Result<Value> {
    let selection = match &req.continuous_window {
        Some(window) => json!(window),
        None => {
            json!({"startTick":req.start_tick,"endTick":req.end_tick,"preRunTicks":req.pre_run_ticks})
        }
    };
    // 先给出具体的接线、测点和阶跃诊断。结束后核对本次求解消费的确为这份记录。
    let expected = if let Some(source) = l1.filter(|_| req.continuous_window.is_some()) {
        Some(ddea_runtime::window::extract(&source.dir, &selection)?)
    } else {
        None
    };
    let exe = env::current_exe().context("无法定位工作台安装目录")?;
    let cli = resolve_sibling_executable("ddea.exe")?;
    let (dll, grant) = library(req.spice_path.as_deref(), &exe)?;
    let card = if let Some(path) = &req.card_path {
        ensure!(!req.fast_drive, "自选模型卡不能同时指定内置驱动");
        path.clone()
    } else {
        let dir = exe.with_file_name("fixtures").join("p4");
        ensure!(
            dir.join("CSD18543Q3A.LIB").is_file(),
            "尚未配置 TI CSD18543Q3A 原厂模型，请按使用说明运行 configure_ti.ps1，或明确选择其他 P4 卡。不会自动切换为演示模型。"
        );
        let (file, expected) = if req.fast_drive {
            (
                "csd18543q3a-fast.json",
                include_str!("../../../../tests/platform/p4/csd18543q3a-fast.json"),
            )
        } else {
            (
                "csd18543q3a.json",
                include_str!("../../../../tests/platform/p4/csd18543q3a.json"),
            )
        };
        let path = dir.join(file);
        ensure!(
            read_json(&path).context("未找到内置器件卡，请检查安装目录")?
                == serde_json::from_str::<Value>(expected)?,
            "内置器件卡参数已更改，请明确指定自选器件卡"
        );
        path
    };
    ensure!(
        local_root(&card) && card.is_file(),
        "请选择存在的本机 P4 模型卡绝对路径，或检查默认模型卡是否已安装"
    );
    let base = dir.join(".ddea_runs");
    fs::create_dir_all(&base).context("无法创建工程运行目录")?;
    let out = base.join(format!("l2-{}", uuid::Uuid::new_v4().simple()));
    let mut command = Command::new(cli);
    command
        .arg("device")
        .arg(card)
        .arg("--out")
        .arg(&out)
        .arg("--spice")
        .arg(dll)
        .arg("--sha256")
        .arg(&grant)
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _window = if let Some(source) = l1 {
        let file = tempfile::NamedTempFile::new().context("无法创建短窗参数文件")?;
        serde_json::to_writer(file.as_file(), &selection).context("无法保存短窗参数")?;
        command
            .arg("--record")
            .arg(&source.dir)
            .arg("--window")
            .arg(file.path());
        Some(file)
    } else {
        None
    };
    ensure!(!cancel.load(Ordering::SeqCst), "器件求解已取消");
    let mut child = command.spawn().context("无法启动 P4 求解组件")?;
    // 由 CLI 先终止并回收 ddea_spice，再等待 CLI 自身退出；不直接杀掉父进程。
    let mut signalled = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => (),
            Err(_) => {
                let _ = fs::File::create_new(out.join("CANCEL"));
                let _ = child.wait();
                bail!("无法获取器件求解进程状态");
            }
        }
        if !signalled && cancel.load(Ordering::SeqCst) {
            signalled = fs::File::create_new(out.join("CANCEL")).is_ok();
        }
        thread::sleep(Duration::from_millis(15));
    };
    if !status.success() {
        bail!(match status.code() {
            Some(2) => "P4 模型卡、模型摘要、引脚或激励参数无效，请检查模型文件及积分窗口",
            Some(3) => "L1 记录或时间范围无效，请检查快照、预运行时长及短窗是否跨越负载阶跃",
            Some(4) => "无法创建 P4 运行记录，请检查工程目录权限",
            Some(5) => "ngspice 动态库授权校验失败，请检查版本及 SHA256 摘要",
            Some(6) => "ngspice 求解或波形校验失败，请检查模型、收敛情况及预运行初态",
            _ => "P4 器件求解组件异常退出",
        });
    }
    let mut result =
        l2_record::requested(&json!({"recordPath":out}), l1.is_some()).context("未生成器件记录")?;
    let m = &result["evidence"];
    if result["ok"] == true {
        if req.card_path.is_none() {
            let (rg, ld) = if req.fast_drive {
                (5., 5e-9)
            } else {
                (47., 1e-9)
            };
            ensure!(
                m["model"]["origin"] == "TI SLPM286"
                    && m["diff"]["drive"]["resistanceOhm"].as_f64() == Some(rg)
                    && m["diff"]["parasitics"]["drainL"]["valueH"].as_f64() == Some(ld),
                "实际求解与所选器件或换流条件不一致"
            );
        }
        ensure!(
            m["process"]["librarySha256"] == grant,
            "P4 求解器与授权摘要不一致"
        );
        if let Some(source) = l1 {
            let replay = &m["replay"];
            ensure!(
                replay["source"]["runId"] == source.id
                    && replay["source"]["digest"] == source.digest
                    && (if let Some(expected) = expected {
                        replay["source"]["engine"] == source.engine && *replay == expected
                    } else {
                        replay["source"]["loads"].is_array()
                            && ["startTick", "endTick", "preRunTicks"]
                                .iter()
                                .all(|&k| replay[k] == selection[k])
                    }),
                "P4 缺少冻结负载记录，或重放来源、窗口与本次请求不一致"
            );
        }
    }
    result["requestId"] = json!(req.request_id);
    result["recordPath"] = json!(out);
    Ok(result)
}

fn failure(input: &Value, code: &str, msg: &str) -> Value {
    let status = if code == "l2.cancelled" {
        "cancelled"
    } else {
        "failed"
    };
    let replay = input["kind"] == "shortWindow";
    json!({"requestId": input["requestId"].as_str().unwrap_or_default(), "source":"p4",
        "kind":if replay {"shortWindow"} else {"dpt"}, "openLoopReplay":replay, "openLoopLabel":OPEN_LOOP_REPLAY_LABEL,
        "runId":"l2-solve-error", "ok":false, "status":status, "reason":msg, "convergenceStatus":status,
        "windowStart":0, "windowEnd":0, "preRunS":0, "modelSource":"none", "metrics":null,
        "dataset":{"schemaVersion":"1.0", "fixtureId":"l2-solve-error", "signals":[], "events":[]},
        "diagnostics":[payload::diag_item("error", code, msg, "")]})
}

#[cfg(test)]
#[path = "l2_solver_tests.rs"]
mod tests;
