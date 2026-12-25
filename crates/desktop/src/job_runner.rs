use crate::bridge::{circuit, project_ops::ProjectOps};
use crate::payload;
use anyhow::{Context, Result, bail};
use ddea_app::cblock_build::{
    CBlockBuildConfig, CBlockBuildProfile, CBlockCompileResult, compile_cblock_dll,
};
use ddea_app::project_tree::{format_affected_connections, lower_composite_run};
use ddea_app::{
    SampleSide, SignalDescriptor, SignalQuantity, SignalSeries, Timescale, WaveformDataset,
    WaveformSample,
};
use ddea_project::{Project, canonical_json, read_json, sha256};
use ddea_record::{RunResult, publish_record};
use ddea_runtime::{InterruptHandle, RunSession, WorkerProcess};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf, absolute},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

#[derive(Debug, Clone)]
pub enum Breakpoint {
    Commit(u64),
    Tick(u64),
    TimeS(f64),
}

pub fn parse_breakpoints(val: &Value) -> Vec<Breakpoint> {
    let mut out = Vec::new();
    match val {
        Value::Array(items) => {
            for item in items {
                if let Some(c) = item.as_u64() {
                    out.push(Breakpoint::Commit(c));
                } else if let Some(obj) = item.as_object() {
                    if let Some(c) = obj
                        .get("commit")
                        .or_else(|| obj.get("s"))
                        .and_then(Value::as_u64)
                    {
                        out.push(Breakpoint::Commit(c));
                    }
                    if let Some(t) = obj.get("tick").and_then(Value::as_u64) {
                        out.push(Breakpoint::Tick(t));
                    }
                    if let Some(ts) = obj
                        .get("timeS")
                        .or_else(|| obj.get("time"))
                        .and_then(Value::as_f64)
                        && ts.is_finite()
                    {
                        out.push(Breakpoint::TimeS(ts));
                    }
                }
            }
        }
        Value::Object(obj) => {
            for c in obj["commits"].as_array().into_iter().flatten() {
                if let Some(n) = c.as_u64() {
                    out.push(Breakpoint::Commit(n));
                }
            }
            for t in obj["ticks"].as_array().into_iter().flatten() {
                if let Some(n) = t.as_u64() {
                    out.push(Breakpoint::Tick(n));
                }
            }
            for ts in obj["times"].as_array().into_iter().flatten() {
                if let Some(n) = ts.as_f64()
                    && n.is_finite()
                {
                    out.push(Breakpoint::TimeS(n));
                }
            }
        }
        _ => {}
    }
    out
}

#[derive(Debug, Clone)]
pub enum JobCommand {
    Pause,
    Resume,
    StepCircuit,
    Cancel,
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum JobEvent {
    PcbProgress(Value),
    PcbTerminal(Value),
    CircuitReview {
        generation: u64,
        reply: Value,
        receipt: Option<circuit::Receipt>,
    },
    DeviceTerminal(Value),
    Running {
        run_id: String,
        out_dir: PathBuf,
        s: u64,
        d: u64,
        time_s: f64,
        frozen_revision: Value,
    },
    Progress {
        run_id: String,
        out_dir: PathBuf,
        snapshot: Value,
        s: u64,
        d: u64,
        time_s: f64,
        frozen_revision: Value,
    },
    Paused {
        run_id: String,
        out_dir: PathBuf,
        snapshot: Value,
        prepared: Option<Box<ddea_app::RunDirectoryResult>>,
        s: u64,
        d: u64,
        time_s: f64,
        frozen_revision: Value,
    },
    Terminal {
        circuit: bool,
        run_id: String,
        out_dir: PathBuf,
        prepared: Option<Box<ddea_app::RunDirectoryResult>>,
        status: String,
        s: u64,
        d: u64,
        time_s: f64,
        frozen_revision: Value,
        is_complete: bool,
        error: String,
    },
    CBlockBuildUpdate {
        profile: String,
        toolchain: String,
        cache_key: String,
        dll_path: Option<PathBuf>,
        symbol_path: Option<PathBuf>,
        has_debug_symbols: bool,
        worker_pid: Option<u32>,
    },
    CBlockRunning {
        run_id: String,
        out_dir: PathBuf,
        s: u64,
        d: u64,
        time_s: f64,
        frozen_revision: Value,
        worker_pid: Option<u32>,
        symbol_path: Option<PathBuf>,
    },
    CBlockPaused {
        run_id: String,
        out_dir: PathBuf,
        s: u64,
        d: u64,
        time_s: f64,
        frozen_revision: Value,
        worker_pid: Option<u32>,
        symbol_path: Option<PathBuf>,
        dataset: Option<WaveformDataset>,
    },
    CBlockTerminal {
        run_id: String,
        out_dir: PathBuf,
        status: String,
        s: u64,
        d: u64,
        time_s: f64,
        frozen_revision: Value,
        is_complete: bool,
        error: String,
        worker_pid: Option<u32>,
        symbol_path: Option<PathBuf>,
        dataset: Option<WaveformDataset>,
    },
}

#[derive(Clone)]
pub struct JobNotify {
    tx: Sender<JobEvent>,
    hwnd: Option<isize>,
    shutting_down: Arc<AtomicBool>,
}

impl JobNotify {
    pub fn new(tx: Sender<JobEvent>, hwnd: Option<HWND>, shutting_down: Arc<AtomicBool>) -> Self {
        Self {
            tx,
            hwnd: hwnd.map(|h| h.0 as isize),
            shutting_down,
        }
    }

    pub fn push(&self, event: JobEvent) {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        if self.tx.send(event).is_ok()
            && let Some(raw) = self.hwnd
            && !self.shutting_down.load(Ordering::SeqCst)
        {
            unsafe {
                let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_APP, WPARAM(0), LPARAM(0));
            }
        }
    }
}

pub struct ActiveJob {
    pub run_id: String,
    cmd_tx: Sender<JobCommand>,
    interrupt: Arc<Mutex<Option<InterruptHandle>>>,
    cblock_worker: Arc<Mutex<Option<Arc<WorkerProcess>>>>,
    cblock_force_cancelled: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    unsaved_temp: Option<TempDir>,
}

pub struct JobRunner {
    active: Option<ActiveJob>,
    // 保留最近一次内存电路的记录供示波器重读，窗口关闭时统一清理。
    memory_circuit: Option<TempDir>,
    event_tx: Sender<JobEvent>,
    event_rx: Receiver<JobEvent>,
    shutting_down: Arc<AtomicBool>,
}

impl Default for JobRunner {
    fn default() -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        Self {
            active: None,
            memory_circuit: None,
            event_tx,
            event_rx,
            shutting_down: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Drop for JobRunner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn resolve_worker_executable() -> Result<PathBuf> {
    resolve_sibling_executable("ddea_worker.exe")
}

pub fn resolve_cblock_runner_executable() -> Result<PathBuf> {
    resolve_sibling_executable("ddea_cblock_runner.exe")
}

pub(super) fn resolve_sibling_executable(name: &str) -> Result<PathBuf> {
    let exe = std::env::current_exe().context("无法定位 DDEAsim 的安装路径")?;
    resolve_tool_at(&exe, name)
}

fn resolve_tool_at(exe: &Path, name: &str) -> Result<PathBuf> {
    // 发布包只暴露一个工作台入口。开发构建和旧包仍从宿主同目录加载。
    let bundled = exe.with_file_name("runtime").join(name);
    if bundled.is_file() {
        return Ok(bundled);
    }
    let direct = exe.with_file_name(name);
    if direct.is_file() {
        return Ok(direct);
    }
    if exe.parent().and_then(|p| p.file_name()) == Some(OsStr::new("deps"))
        && let Some(parent_bin) = exe.parent().and_then(|p| p.parent()).map(|p| p.join(name))
        && parent_bin.is_file()
    {
        return Ok(parent_bin);
    }
    bail!("未找到 DDEAsim 运行组件 {name}，请检查程序包是否完整")
}

fn commit_tick_and_time(
    timing: Option<ddea_project::BuckTiming>,
    period_s: f64,
    s: u64,
) -> (u64, f64) {
    if s == 0 {
        return (0, 0.0);
    }
    if let Some(timing) = timing {
        let tick = timing.tick(s);
        (tick, tick as f64 * ddea_project::BuckTiming::TICK_SECONDS)
    } else {
        let tick = s - 1;
        (tick, tick as f64 * period_s)
    }
}

// 以默认 20 ms 工况为实时预览预算，按原始采样点数而非 PWM 帧数判断。
// 长工况仍上报 S、D 与仿真时间；仅在暂停和终态读回完整精度的波形。
fn long_buck(timing: Option<ddea_project::BuckTiming>) -> bool {
    timing.is_some_and(|b| b.end() > 200_000)
}

fn hit_breakpoint(
    breakpoints: &[Breakpoint],
    fired: &mut HashSet<usize>,
    s: u64,
    tick: u64,
    time_s: f64,
) -> bool {
    let mut hit = false;
    for (idx, bp) in breakpoints.iter().enumerate() {
        if fired.contains(&idx) {
            continue;
        }
        let matched = match *bp {
            Breakpoint::Commit(c) => s >= c,
            Breakpoint::Tick(t) => tick >= t,
            Breakpoint::TimeS(ts) => time_s + 1e-15 >= ts,
        };
        if matched {
            fired.insert(idx);
            hit = true;
        }
    }
    hit
}

pub struct RunStartOutcome {
    pub initial_job_status: Value,
    pub trust_update: Option<Value>,
    pub external_diff: Option<Value>,
}

impl JobRunner {
    pub(super) fn notifier(&self, hwnd: Option<HWND>) -> JobNotify {
        JobNotify::new(self.event_tx.clone(), hwnd, self.shutting_down.clone())
    }

    pub fn try_recv_event(&self) -> Option<JobEvent> {
        self.event_rx.try_recv().ok()
    }

    pub fn is_active(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|job| !job.finished.load(Ordering::SeqCst))
    }

    pub fn clear_if_finished(&mut self, run_id: &str) {
        if let Some(job) = &self.active
            && job.run_id == run_id
            && job.finished.load(Ordering::SeqCst)
            && let Some(mut finished_job) = self.active.take()
            && let Some(handle) = finished_job.join.take()
        {
            let _ = handle.join();
        }
    }

    pub(super) fn retain_verified_circuit(&mut self, run_id: &str) {
        if let Some(job) = &mut self.active
            && job.run_id == run_id
        {
            self.memory_circuit = job.unsaved_temp.take();
        }
    }

    /// Start a frozen simulation job in a dedicated `RunSession` background thread.
    /// Fails BEFORE creating an output dir or spawning `ddea_worker.exe` if:
    /// - another job is already active
    /// - external templates have breaking port changes
    /// - host-pinned `TrustGate` denies native/C-Block execution
    /// - composite lowering / built-in authorization fails
    pub fn start_job(
        &mut self,
        project_ops: &mut ProjectOps,
        hwnd: Option<HWND>,
        payload_val: &Value,
    ) -> RunStartOutcome {
        let frozen_revision = payload_val["frozenRevision"].clone();
        let temp_run_id = Uuid::new_v4().simple().to_string();

        let fail = |run_id: &str,
                    diags: Vec<Value>,
                    trust_update: Option<Value>,
                    external_diff: Option<Value>| RunStartOutcome {
            initial_job_status: payload::job_status(
                run_id,
                "failed",
                0,
                0,
                0.0,
                None,
                &frozen_revision,
                false,
                None,
                &diags,
            ),
            trust_update,
            external_diff,
        };

        if self.is_active() {
            return fail(
                &temp_run_id,
                vec![payload::diag_item(
                    "error",
                    "job.already_running",
                    "当前已有正在运行或暂停的仿真作业",
                    "",
                )],
                None,
                None,
            );
        }
        // Join any previously finished thread handle before starting a new job.
        if let Some(mut old) = self.active.take()
            && let Some(join) = old.join.take()
        {
            let _ = join.join();
        }

        let Some(frozen_doc) = payload_val
            .get("frozenDocument")
            .filter(|v| v.is_object())
            .cloned()
        else {
            return fail(
                &temp_run_id,
                vec![payload::diag_item(
                    "error",
                    "field.required",
                    "缺少 frozenDocument 对象",
                    "/frozenDocument",
                )],
                None,
                None,
            );
        };

        let mut unsaved_temp: Option<TempDir> = None;
        let explicit_source = payload_val["sourcePath"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let circuit = frozen_doc["experiment"]["workload"]["kind"] == "circuit-l1"
            || payload_val.get("circuitPlanDigest").is_some();
        let candidate_source = if circuit {
            match circuit::source(project_ops, payload_val) {
                Ok(path) => path,
                Err(diag) => {
                    return fail(
                        &temp_run_id,
                        circuit::diagnostics(diag, &frozen_doc),
                        None,
                        None,
                    );
                }
            }
        } else {
            explicit_source.or_else(|| project_ops.entry_path.clone())
        };

        let (effective_source, project_dir) = if let Some(src) = candidate_source {
            let abs = absolute(&src).unwrap_or(src);
            if let Some(parent) = abs.parent()
                && parent.is_dir()
            {
                (abs.clone(), parent.to_path_buf())
            } else {
                let Ok(td) = tempfile::Builder::new().prefix("ddea_unsaved_").tempdir() else {
                    return fail(
                        &temp_run_id,
                        vec![payload::diag_item(
                            "error",
                            "io.error",
                            "无法为未保存缓冲区创建临时目录",
                            "",
                        )],
                        None,
                        None,
                    );
                };
                let fname = abs
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("unsaved.ddec")
                    .to_owned();
                let dir = td.path().to_path_buf();
                unsaved_temp = Some(td);
                (dir.join(fname), dir)
            }
        } else {
            let Ok(td) = tempfile::Builder::new().prefix("ddea_unsaved_").tempdir() else {
                return fail(
                    &temp_run_id,
                    vec![payload::diag_item(
                        "error",
                        "io.error",
                        "无法为未保存电路创建临时目录",
                        "",
                    )],
                    None,
                    None,
                );
            };
            let ext = if frozen_doc["kind"] == "control" {
                "unsaved.ddea"
            } else {
                "unsaved.ddec"
            };
            let dir = td.path().to_path_buf();
            unsaved_temp = Some(td);
            (dir.join(ext), dir)
        };

        // 1. Check external diff for breaking port changes BEFORE running.
        let mut diff_payload_opt = None;
        if unsaved_temp.is_none() && !project_ops.known_digests.is_empty() {
            let (diff_val, has_changes, trust_upd) =
                project_ops.check_external_diff(Some(&effective_source), Some(&frozen_doc));
            if diff_val["breaking"] == true {
                let summary = format_affected_connections(
                    &serde_json::from_value::<Vec<_>>(diff_val["affectedConnections"].clone())
                        .unwrap_or_default(),
                );
                let msg = if summary.is_empty() {
                    "外部模板存在破坏性端口或参数变更".to_owned()
                } else {
                    format!("外部端口破坏性变更：{summary}")
                };
                return fail(
                    &temp_run_id,
                    vec![payload::diag_item(
                        "error",
                        "reference.port_breaking",
                        &msg,
                        "",
                    )],
                    trust_upd,
                    Some(diff_val),
                );
            }
            if has_changes {
                diff_payload_opt = Some(diff_val);
            }
        }

        // 2. Host-pinned TrustGate check BEFORE creating output dir or spawning worker.
        if let Err((trust_payload, diag)) =
            project_ops.verify_trust_for_run(&effective_source, &frozen_doc)
        {
            return fail(
                &temp_run_id,
                vec![diag],
                Some(trust_payload),
                diff_payload_opt,
            );
        }

        // 3. Validate & lower composite/standalone project BEFORE creating output dir.
        let mut lowered = match lower_composite_run(&Project {
            source: effective_source.clone(),
            document: frozen_doc,
        }) {
            Ok(l) => l,
            Err(diag) => {
                let errors = if circuit {
                    circuit::diagnostics(diag, &payload_val["frozenDocument"])
                } else {
                    vec![json!(diag)]
                };
                return fail(&temp_run_id, errors, None, diff_payload_opt);
            }
        };
        if (circuit || lowered.workload_kind == "circuit-l1")
            && let Err(diag) = circuit::check_receipt(
                project_ops,
                payload_val,
                &lowered.worker_payload["planDigest"],
            )
        {
            return fail(
                &temp_run_id,
                circuit::diagnostics(diag, &payload_val["frozenDocument"]),
                None,
                diff_payload_opt,
            );
        }

        // 测点只能来自本次作业的显式请求。冻结文档的视图字段不参与执行计划。
        if let Some(request) = payload_val.get("voltageObservations") {
            match ddea_project::VoltageObservations::parse(request, &lowered.snapshot["model"]) {
                Ok(plan) => lowered.worker_payload["voltageObservations"] = json!(plan),
                Err(error) => {
                    return fail(
                        &temp_run_id,
                        vec![payload::diag_item(
                            "error",
                            "circuit.measurement_probe",
                            &error.to_string(),
                            "/voltageObservations",
                        )],
                        None,
                        diff_payload_opt,
                    );
                }
            }
        }

        // 4. Resolve ddea_worker.exe BEFORE creating output dir.
        let worker_exe = match resolve_worker_executable() {
            Ok(p) => p,
            Err(e) => {
                return fail(
                    &temp_run_id,
                    vec![payload::diag_item(
                        "error",
                        "worker.not_found",
                        &e.to_string(),
                        "",
                    )],
                    None,
                    diff_payload_opt,
                );
            }
        };

        // 5. Create fresh output directory & persist immutable frozen snapshot.
        let runs_base = project_dir.join(".ddea_runs");
        let out_dir = runs_base.join(&temp_run_id);
        let setup_res = (|| -> Result<()> {
            fs::create_dir_all(&runs_base)?;
            fs::create_dir(&out_dir)?;
            let snap_dir = out_dir.join("snapshot");
            fs::create_dir(&snap_dir)?;
            let mut file = File::create_new(snap_dir.join("input.json"))?;
            writeln!(file, "{}", canonical_json(&lowered.snapshot))?;
            Ok(())
        })();
        if let Err(e) = setup_res {
            return fail(
                &temp_run_id,
                vec![payload::diag_item("error", "io.error", &e.to_string(), "")],
                None,
                diff_payload_opt,
            );
        }

        let breakpoints = parse_breakpoints(&payload_val["breakpoints"]);
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let interrupt = Arc::new(Mutex::new(None));
        let finished = Arc::new(AtomicBool::new(false));
        let notify = self.notifier(hwnd);

        let run_id_thread = temp_run_id.clone();
        let out_dir_thread = out_dir.clone();
        let rev_thread = frozen_revision.clone();
        let interrupt_thread = interrupt.clone();
        let finished_thread = finished.clone();
        let project_root_str = lowered.project_root.to_string_lossy().replace('\\', "/");

        let join = thread::spawn(move || {
            drive_session(
                &worker_exe,
                &run_id_thread,
                &out_dir_thread,
                &project_root_str,
                &lowered.snapshot,
                &lowered.worker_payload,
                &rev_thread,
                &breakpoints,
                cmd_rx,
                interrupt_thread,
                &notify,
            );
            finished_thread.store(true, Ordering::SeqCst);
        });

        self.active = Some(ActiveJob {
            run_id: temp_run_id.clone(),
            cmd_tx,
            interrupt,
            cblock_worker: Arc::new(Mutex::new(None)),
            cblock_force_cancelled: Arc::new(AtomicBool::new(false)),
            finished,
            join: Some(join),
            unsaved_temp,
        });

        RunStartOutcome {
            initial_job_status: payload::job_status(
                &temp_run_id,
                "accepted",
                0,
                0,
                0.0,
                None,
                &frozen_revision,
                false,
                Some(&out_dir),
                &[],
            ),
            trust_update: None,
            external_diff: diff_payload_opt,
        }
    }

    pub fn pause(&self, run_id: &str) -> bool {
        let Some(job) = &self.active else {
            return false;
        };
        if !run_id.is_empty() && job.run_id != run_id {
            return false;
        }
        job.cmd_tx.send(JobCommand::Pause).is_ok()
    }

    pub fn resume(&self, run_id: &str) -> bool {
        let Some(job) = &self.active else {
            return false;
        };
        if !run_id.is_empty() && job.run_id != run_id {
            return false;
        }
        job.cmd_tx.send(JobCommand::Resume).is_ok()
    }

    pub fn step_circuit(&self, run_id: &str) -> bool {
        self.active.as_ref().is_some_and(|job| {
            job.run_id == run_id && job.cmd_tx.send(JobCommand::StepCircuit).is_ok()
        })
    }

    pub fn cancel(&self, run_id: &str, force: bool) -> bool {
        let Some(job) = &self.active else {
            return false;
        };
        if !run_id.is_empty() && job.run_id != run_id {
            return false;
        }
        if force {
            job.cblock_force_cancelled.store(true, Ordering::SeqCst);
            if let Some(handle) = job
                .interrupt
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                handle.interrupt();
            }
            if let Some(worker) = job
                .cblock_worker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                worker.terminate();
            }
        }
        job.cmd_tx.send(JobCommand::Cancel).is_ok()
    }

    pub fn shutdown(&mut self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let Some(mut job) = self.active.take() else {
            return;
        };
        job.cblock_force_cancelled.store(true, Ordering::SeqCst);
        let _ = job.cmd_tx.send(JobCommand::Shutdown);
        if let Some(handle) = job
            .interrupt
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            handle.interrupt();
        }
        if let Some(worker) = job
            .cblock_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            worker.terminate();
        }
        if let Some(join) = job.join.take() {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !join.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            if join.is_finished() {
                let _ = join.join();
            }
        }
    }
}

pub struct CBlockJobRequest {
    pub source_path: Option<PathBuf>,
    pub document: Value,
    pub component_id: String,
    pub config: CBlockBuildConfig,
    pub samples: Vec<f64>,
    pub breakpoints: Vec<Breakpoint>,
    pub pause_for_debugger: bool,
    pub frozen_revision: Value,
}

pub struct CBlockStartOutcome {
    pub build_result: Value,
    pub initial_job_status: Value,
    pub trust_update: Option<Value>,
}

impl JobRunner {
    pub fn start_cblock_job(
        &mut self,
        project_ops: &mut ProjectOps,
        hwnd: Option<HWND>,
        req: CBlockJobRequest,
    ) -> CBlockStartOutcome {
        let step_timeout = if req.config.profile == CBlockBuildProfile::Debug {
            Duration::from_secs(300)
        } else {
            Duration::from_secs(30)
        };
        self.start_cblock_job_with_timeout(project_ops, hwnd, req, step_timeout)
    }

    pub fn start_cblock_job_with_timeout(
        &mut self,
        project_ops: &mut ProjectOps,
        hwnd: Option<HWND>,
        req: CBlockJobRequest,
        step_timeout: Duration,
    ) -> CBlockStartOutcome {
        let run_id = Uuid::new_v4().simple().to_string();
        let profile_str = req.config.profile.as_str().to_owned();
        let toolchain_str = req.config.toolchain.as_str().to_owned();

        let fail = |diags: Vec<Value>,
                    trust_update: Option<Value>,
                    build_override: Option<Value>| CBlockStartOutcome {
            build_result: build_override.unwrap_or_else(|| {
                payload::cblock_build_result(
                    false,
                    &profile_str,
                    &toolchain_str,
                    None,
                    None,
                    None,
                    false,
                    None,
                    &diags,
                )
            }),
            initial_job_status: payload::job_status(
                &run_id,
                "failed",
                0,
                0,
                0.0,
                None,
                &req.frozen_revision,
                false,
                None,
                &diags,
            ),
            trust_update,
        };

        if self.is_active() {
            return fail(
                vec![payload::diag_item(
                    "error",
                    "job.already_running",
                    "当前已有正在运行或暂停的仿真作业",
                    "",
                )],
                None,
                None,
            );
        }
        if let Some(mut old) = self.active.take()
            && let Some(join) = old.join.take()
        {
            let _ = join.join();
        }

        // 1. Verify TrustGate & build config BEFORE compiling or creating .ddea_runs/<run_id>.
        let (project_root, comp_gi) = match project_ops.verify_cblock_trust(
            req.source_path.as_deref(),
            &req.document,
            &req.component_id,
            &req.config,
        ) {
            Ok(pair) => pair,
            Err((trust_upd, diag)) => return fail(vec![diag], trust_upd, None),
        };

        // 2. Compile DLL (debug -O0 -g with symbols or release -O2).
        let build_out = project_root.join(".ddea_build").join(&req.component_id);
        let compile_res: CBlockCompileResult = match compile_cblock_dll(
            &project_root,
            &req.config,
            comp_gi.as_deref(),
            &build_out,
            &req.component_id,
        ) {
            Ok(res) => res,
            Err(diag) => return fail(vec![json!(diag)], None, None),
        };

        let compile_diags: Vec<Value> = compile_res.diagnostics.iter().map(|d| json!(d)).collect();
        let build_payload = payload::cblock_build_result(
            compile_res.ok,
            compile_res.profile.as_str(),
            &compile_res.toolchain,
            Some(&compile_res.cache_key),
            compile_res.dll_path.as_deref(),
            compile_res.symbol_path.as_deref(),
            compile_res.has_debug_symbols,
            None,
            &compile_diags,
        );
        if !compile_res.ok {
            return fail(compile_diags, None, Some(build_payload));
        }

        // 3. Resolve ddea_cblock_runner.exe BEFORE creating .ddea_runs/<run_id>.
        let runner_exe = match resolve_cblock_runner_executable() {
            Ok(p) => p,
            Err(e) => {
                return fail(
                    vec![payload::diag_item(
                        "error",
                        "cblock.runner_not_found",
                        &e.to_string(),
                        "",
                    )],
                    None,
                    None,
                );
            }
        };

        // 4. Re-verify TrustGate immediately prior to creating .ddea_runs/<run_id>.
        if let Err((trust_upd, diag)) = project_ops.verify_cblock_trust(
            req.source_path.as_deref(),
            &req.document,
            &req.component_id,
            &req.config,
        ) {
            return fail(vec![diag], trust_upd, None);
        }

        let runs_base = project_root.join(".ddea_runs");
        let out_dir = runs_base.join(&run_id);
        let frozen_snapshot = json!({
            "format": "ddea.cblock-snapshot/1",
            "componentId": req.component_id,
            "model": req.document,
            "cblockConfig": req.config,
            "cacheKey": compile_res.cache_key,
            "dllPath": compile_res.dll_path,
            "dllSha256": compile_res.dll_sha256,
            "symbolPath": compile_res.symbol_path,
            "digest": sha256(canonical_json(&req.document).as_bytes()),
        });

        let setup_res = (|| -> Result<()> {
            fs::create_dir_all(&runs_base)?;
            fs::create_dir(&out_dir)?;
            let snap_dir = out_dir.join("snapshot");
            fs::create_dir(&snap_dir)?;
            let mut file = File::create_new(snap_dir.join("input.json"))?;
            writeln!(file, "{}", canonical_json(&frozen_snapshot))?;
            Ok(())
        })();
        if let Err(e) = setup_res {
            return fail(
                vec![payload::diag_item("error", "io.error", &e.to_string(), "")],
                None,
                None,
            );
        }

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let cblock_worker = Arc::new(Mutex::new(None));
        let force_cancelled = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let notify = self.notifier(hwnd);

        let run_id_thread = run_id.clone();
        let out_dir_thread = out_dir.clone();
        let cblock_worker_thread = cblock_worker.clone();
        let force_thread = force_cancelled.clone();
        let finished_thread = finished.clone();
        let project_root_str = project_root.to_string_lossy().replace('\\', "/");
        let frozen_rev_copy = req.frozen_revision.clone();
        let symbol_path_copy = compile_res.symbol_path.clone();

        let join = thread::spawn(move || {
            drive_cblock_session(
                &runner_exe,
                &run_id_thread,
                &out_dir_thread,
                &project_root_str,
                &req,
                &compile_res,
                step_timeout,
                cmd_rx,
                cblock_worker_thread,
                force_thread,
                &notify,
            );
            finished_thread.store(true, Ordering::SeqCst);
        });

        self.active = Some(ActiveJob {
            run_id: run_id.clone(),
            cmd_tx,
            interrupt: Arc::new(Mutex::new(None)),
            cblock_worker,
            cblock_force_cancelled: force_cancelled,
            finished,
            join: Some(join),
            unsaved_temp: None,
        });

        let mut initial_job = payload::job_status(
            &run_id,
            "accepted",
            0,
            0,
            0.0,
            None,
            &frozen_rev_copy,
            false,
            Some(&out_dir),
            &[],
        );
        if let Some(sym) = &symbol_path_copy {
            initial_job["symbolPath"] = json!(sym);
        }

        CBlockStartOutcome {
            build_result: build_payload,
            initial_job_status: initial_job,
            trust_update: None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drive_session(
    worker_exe: &Path,
    run_id: &str,
    out_dir: &Path,
    project_root_str: &str,
    snapshot: &Value,
    worker_payload: &Value,
    frozen_revision: &Value,
    breakpoints: &[Breakpoint],
    cmd_rx: Receiver<JobCommand>,
    interrupt_slot: Arc<Mutex<Option<InterruptHandle>>>,
    notify: &JobNotify,
) {
    let timing = (snapshot["model"]["experiment"]["workload"]["kind"] == "buck-g1")
        .then(|| ddea_project::BuckTiming::from_model(&snapshot["model"]).ok())
        .flatten();
    let circuit = ddea_record::is_circuit_l1(snapshot);
    let defer_preview = long_buck(timing)
        || (circuit
            && ddea_project::circuit_plan(snapshot).is_ok_and(|report| {
                report["samples"].as_u64().unwrap_or(0)
                    * report["channels"].as_array().map_or(0, |c| c.len() as u64)
                    > 200_000
            }));
    let mut period_s = snapshot["model"]["clocks"][0]["period"]
        .as_f64()
        .filter(|&p| p > 0.0)
        .unwrap_or(1e-5);

    let mut session =
        match RunSession::new(worker_exe, run_id, out_dir, Duration::from_secs(10), 64) {
            Ok(s) => s,
            Err(e) => {
                let terminal = RunResult {
                    status: "failed".into(),
                    error: format!("{e:#}"),
                    ..Default::default()
                };
                let _ = publish_record(
                    out_dir,
                    run_id,
                    project_root_str,
                    snapshot,
                    &terminal,
                    &Value::Null,
                    &["failed".into()],
                );
                notify.push(JobEvent::Terminal {
                    circuit,
                    run_id: run_id.into(),
                    out_dir: out_dir.to_path_buf(),
                    prepared: None,
                    status: "failed".into(),
                    s: 0,
                    d: 0,
                    time_s: 0.0,
                    frozen_revision: frozen_revision.clone(),
                    is_complete: false,
                    error: terminal.error,
                });
                return;
            }
        };

    *interrupt_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(session.interrupt_handle());

    let mut run_error: Option<String> = None;
    let mut paused = false;
    let mut fired_breakpoints = HashSet::new();
    let mut last_reported_d = 0u64;
    let mut last_progress_at = Instant::now();
    let send_paused = |s, d, time_s| {
        let prepared = (defer_preview && !notify.shutting_down.load(Ordering::SeqCst)).then(|| {
            Box::new(ddea_app::load_live_run_prefix(
                out_dir,
                snapshot,
                run_id,
                "paused",
                Some(s),
                d,
            ))
        });
        notify.push(JobEvent::Paused {
            run_id: run_id.into(),
            out_dir: out_dir.to_path_buf(),
            snapshot: snapshot.clone(),
            prepared,
            s,
            d,
            time_s,
            frozen_revision: frozen_revision.clone(),
        });
    };

    if let Err(e) = session.start(worker_payload) {
        run_error = Some(format!("{e:#}"));
    }

    let end = if circuit {
        period_s = session.started()["samplePeriod"]
            .as_f64()
            .unwrap_or(period_s);
        session.started()["endTime"].as_f64()
    } else {
        None
    };
    let position = |s| {
        let (tick, time) = commit_tick_and_time(timing, period_s, s);
        (tick, end.map_or(time, |limit| time.min(limit)))
    };
    if run_error.is_none() && session.result().status.is_empty() {
        let total_steps = session.started()["steps"].as_u64().unwrap_or(0);
        notify.push(JobEvent::Running {
            run_id: run_id.into(),
            out_dir: out_dir.to_path_buf(),
            s: 0,
            d: 0,
            time_s: 0.0,
            frozen_revision: frozen_revision.clone(),
        });

        'driver: loop {
            let mut single_step = false;
            loop {
                let cmd = if paused {
                    cmd_rx.recv().unwrap_or(JobCommand::Shutdown)
                } else if let Ok(cmd) = cmd_rx.try_recv() {
                    cmd
                } else {
                    break;
                };
                match cmd {
                    JobCommand::Pause => {
                        if !paused {
                            if let Err(e) = session.pause() {
                                run_error = Some(format!("{e:#}"));
                                break 'driver;
                            }
                            if !session.result().status.is_empty() {
                                break 'driver;
                            }
                            paused = true;
                            let s = session.result().last_seen;
                            let d = session.result().durable;
                            let (_, time_s) = position(s);
                            send_paused(s, d, time_s);
                        }
                    }
                    JobCommand::StepCircuit if !circuit => {}
                    JobCommand::Resume | JobCommand::StepCircuit => {
                        if paused {
                            if let Err(e) = session.resume() {
                                run_error = Some(format!("{e:#}"));
                                break 'driver;
                            }
                            if !session.result().status.is_empty() {
                                break 'driver;
                            }
                            paused = false;
                            if matches!(cmd, JobCommand::StepCircuit) {
                                single_step = true;
                                break;
                            }
                            let s = session.result().last_seen;
                            let d = session.result().durable;
                            let (_, time_s) = position(s);
                            notify.push(JobEvent::Running {
                                run_id: run_id.into(),
                                out_dir: out_dir.to_path_buf(),
                                s,
                                d,
                                time_s,
                                frozen_revision: frozen_revision.clone(),
                            });
                        }
                    }
                    JobCommand::Cancel | JobCommand::Shutdown => {
                        if let Err(e) = session.cancel() {
                            run_error = Some(format!("{e:#}"));
                        }
                        break 'driver;
                    }
                }
            }

            if !session.result().status.is_empty() {
                break 'driver;
            }

            if session.result().last_seen >= total_steps {
                if let Err(e) = session.finish() {
                    run_error = Some(format!("{e:#}"));
                }
                break 'driver;
            }

            if let Err(e) = session.step() {
                run_error = Some(format!("{e:#}"));
                break 'driver;
            }
            if !session.result().status.is_empty() {
                break 'driver;
            }

            let s = session.result().last_seen;
            let (tick, time_s) = position(s);

            if (!circuit || s < total_steps)
                && (hit_breakpoint(breakpoints, &mut fired_breakpoints, s, tick, time_s)
                    || single_step)
            {
                if let Err(e) = session.pause() {
                    run_error = Some(format!("{e:#}"));
                    break 'driver;
                }
                if !session.result().status.is_empty() {
                    break 'driver;
                }
                paused = true;
                let d = session.result().durable;
                last_reported_d = d;
                send_paused(s, d, time_s);
                continue 'driver;
            }

            let d = session.result().durable;
            if d > last_reported_d
                && (last_progress_at.elapsed() >= Duration::from_millis(150) || d == total_steps)
            {
                last_reported_d = d;
                last_progress_at = Instant::now();
                notify.push(if defer_preview || (timing.is_some() && s == total_steps) {
                    JobEvent::Running {
                        run_id: run_id.into(),
                        out_dir: out_dir.to_path_buf(),
                        s,
                        d,
                        time_s,
                        frozen_revision: frozen_revision.clone(),
                    }
                } else {
                    JobEvent::Progress {
                        run_id: run_id.into(),
                        out_dir: out_dir.to_path_buf(),
                        snapshot: snapshot.clone(),
                        s,
                        d,
                        time_s,
                        frozen_revision: frozen_revision.clone(),
                    }
                });
            }
        }
    }

    let mut terminal = session.result().clone();
    let started = session.started().clone();
    let mut transitions = session.transitions().to_vec();
    if terminal.status.is_empty() {
        terminal.status = "failed".into();
        terminal.error = run_error.unwrap_or_else(|| "运行会话未返回终态即终止".into());
        transitions.push("failed".into());
    }

    if let Err(error) = publish_record(
        out_dir,
        run_id,
        project_root_str,
        snapshot,
        &terminal,
        &started,
        &transitions,
    ) {
        terminal.complete = false;
        terminal.status = "failed".into();
        terminal.error = format!("无法发布运行记录：{error:#}。{}", terminal.error);
    }

    let (_, time_s) = position(terminal.last_seen);
    // 长记录的校验与解码在作业线程完成，直接移交结果，不在窗口线程再次读盘。
    let prepared = (defer_preview
        && !notify.shutting_down.load(Ordering::SeqCst)
        && out_dir.join("manifest.json").is_file())
    .then(|| Box::new(ddea_app::load_run_directory(out_dir)));
    notify.push(JobEvent::Terminal {
        circuit,
        run_id: run_id.into(),
        out_dir: out_dir.to_path_buf(),
        prepared,
        status: terminal.status.clone(),
        s: terminal.last_seen,
        d: terminal.durable,
        time_s,
        frozen_revision: frozen_revision.clone(),
        is_complete: terminal.complete && terminal.status == "completed",
        error: terminal.error.clone(),
    });

    // Clean up snapshot read sanity check only in debug builds? No-op here; snapshot stays in out_dir.
    let _ = read_json(out_dir.join("snapshot/input.json"));
}

fn build_cblock_dataset(run_id: &str, period_s: f64, frames: &[Value]) -> WaveformDataset {
    let mut ds = WaveformDataset {
        schema_version: "1.0".into(),
        fixture_id: run_id.to_owned(),
        timescale: Timescale {
            time_unit: "s".into(),
            tick_seconds: period_s,
            epoch_seconds: 0.0,
        },
        signals: Vec::new(),
        events: Vec::new(),
        analytical_reference: None,
    };
    let Some(first) = frames.first() else {
        return ds;
    };
    let Some(vals) = first["values"].as_object() else {
        return ds;
    };
    let mut ids: Vec<String> = vals.keys().cloned().collect();
    ids.sort();
    for id in ids {
        let mut samples = Vec::with_capacity(frames.len());
        for f in frames {
            if let (Some(t), Some(v)) = (f["time"].as_f64(), f["values"][&id].as_f64())
                && t.is_finite()
                && v.is_finite()
            {
                samples.push(WaveformSample {
                    time: t,
                    side: SampleSide::Continuous,
                    value: v,
                });
            }
        }
        ds.signals.push(SignalSeries {
            descriptor: SignalDescriptor {
                id: id.clone(),
                name: id,
                quantity: SignalQuantity::Dimensionless,
                unit: "1".into(),
                kind: "analog".into(),
            },
            samples,
        });
    }
    ds
}

#[allow(clippy::too_many_arguments)]
fn publish_cblock_record(
    out_dir: &Path,
    run_id: &str,
    project_root_str: &str,
    compile_res: &CBlockCompileResult,
    status: &str,
    s: u64,
    d: u64,
    worker_pid: Option<u32>,
    frames: &[Value],
    transitions: &[String],
    error: &str,
) -> Result<()> {
    let mut frames_buf = String::new();
    for f in frames {
        frames_buf.push_str(&canonical_json(f));
        frames_buf.push('\n');
    }
    fs::write(out_dir.join("frames.jsonl"), frames_buf.as_bytes())?;
    fs::write(out_dir.join("events.jsonl"), b"")?;

    let metrics = json!({
        "schemaVersion": "1.0",
        "samples": frames.len(),
        "events": 0,
        "lastTime": frames.last().and_then(|f| f["time"].as_f64()).unwrap_or(0.0),
    });
    fs::write(
        out_dir.join("metrics.json"),
        serde_json::to_vec_pretty(&metrics)?,
    )?;

    let diag_text = if error.is_empty() {
        String::new()
    } else {
        format!(
            "{}\n",
            canonical_json(&json!({
                "severity": "error",
                "code": format!("run.{status}"),
                "message": error,
                "S": s,
                "D": d,
            }))
        )
    };
    fs::write(out_dir.join("diagnostics.jsonl"), diag_text.as_bytes())?;

    let complete = status == "completed" && s == d;
    let manifest = json!({
        "format": "ddea.cblock-debug/1",
        "engine": "cblock-runner/1",
        "executor": "cblock-runner",
        "platform": "windows",
        "runId": run_id,
        "projectRoot": project_root_str,
        "status": status,
        "recordComplete": complete,
        "S": s,
        "lastSeen": s,
        "D": d,
        "workerPid": worker_pid,
        "profile": compile_res.profile.as_str(),
        "toolchain": compile_res.toolchain,
        "cacheKey": compile_res.cache_key,
        "dllPath": compile_res.dll_path,
        "dllSha256": compile_res.dll_sha256,
        "symbolPath": compile_res.symbol_path,
        "hasDebugSymbols": compile_res.has_debug_symbols,
        "transitions": transitions,
        "simulated": false,
    });
    let manifest_bytes = serde_json::to_string_pretty(&manifest)? + "\n";
    let tmp = out_dir.join("manifest.json.tmp");
    fs::write(&tmp, manifest_bytes.as_bytes())?;
    fs::rename(&tmp, out_dir.join("manifest.json"))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn drive_cblock_session(
    runner_exe: &Path,
    run_id: &str,
    out_dir: &Path,
    project_root_str: &str,
    req: &CBlockJobRequest,
    compile_res: &CBlockCompileResult,
    step_timeout: Duration,
    cmd_rx: Receiver<JobCommand>,
    worker_slot: Arc<Mutex<Option<Arc<WorkerProcess>>>>,
    force_cancelled: Arc<AtomicBool>,
    notify: &JobNotify,
) {
    let comp = req.document["components"].as_array().and_then(|arr| {
        arr.iter()
            .find(|c| c["id"].as_str() == Some(req.component_id.as_str()))
    });
    let mut cblock_spec = comp
        .and_then(|c| c.get("cblock"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    if cblock_spec
        .get("blockName")
        .and_then(Value::as_str)
        .is_none()
    {
        cblock_spec["blockName"] = json!(req.component_id);
    }

    let mut params_map = serde_json::Map::new();
    if let Some(c) = comp
        && let Some(p_arr) = cblock_spec["params"].as_array()
    {
        for p in p_arr {
            if let Some(id) = p["id"].as_str() {
                if let Some(v) = c.get(id).and_then(Value::as_f64) {
                    params_map.insert(id.to_owned(), json!(v));
                } else if let Some(v) = c["params"][id].as_f64() {
                    params_map.insert(id.to_owned(), json!(v));
                }
            }
        }
    }

    let period_s = req.document["clocks"][0]["period"]
        .as_f64()
        .filter(|&p| p.is_finite() && p > 0.0)
        .unwrap_or(1e-5);
    let steps = if req.samples.is_empty() {
        20u64
    } else {
        req.samples.len() as u64
    };

    let worker = match WorkerProcess::new(runner_exe, run_id, step_timeout) {
        Ok(w) => Arc::new(w),
        Err(e) => {
            let err_msg = format!("{e:#}");
            let _ = publish_cblock_record(
                out_dir,
                run_id,
                project_root_str,
                compile_res,
                "failed",
                0,
                0,
                None,
                &[],
                &["failed".into()],
                &err_msg,
            );
            notify.push(JobEvent::CBlockTerminal {
                run_id: run_id.into(),
                out_dir: out_dir.to_path_buf(),
                status: "failed".into(),
                s: 0,
                d: 0,
                time_s: 0.0,
                frozen_revision: req.frozen_revision.clone(),
                is_complete: false,
                error: err_msg,
                worker_pid: None,
                symbol_path: compile_res.symbol_path.clone(),
                dataset: None,
            });
            return;
        }
    };

    *worker_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(worker.clone());

    let mut seq = 1u64;
    let start_payload = json!({
        "dllPath": compile_res.dll_path,
        "expectedDllSha256": compile_res.dll_sha256,
        "spec": cblock_spec,
        "params": Value::Object(params_map),
        "periodS": period_s,
        "samples": req.samples,
        "steps": steps,
    });

    let mut transitions = vec!["accepted".to_owned()];
    let mut frames: Vec<Value> = Vec::new();
    let mut s = 0u64;
    let mut d = 0u64;
    let mut worker_pid: Option<u32> = None;
    let mut status = "failed".to_owned();
    let mut error = String::new();

    match worker.request(seq, "start", &start_payload) {
        Ok(started) => {
            worker_pid = started["pid"].as_u64().map(|p| p as u32);
            let total_steps = started["steps"].as_u64().unwrap_or(steps);
            notify.push(JobEvent::CBlockBuildUpdate {
                profile: compile_res.profile.as_str().into(),
                toolchain: compile_res.toolchain.clone(),
                cache_key: compile_res.cache_key.clone(),
                dll_path: compile_res.dll_path.clone(),
                symbol_path: compile_res.symbol_path.clone(),
                has_debug_symbols: compile_res.has_debug_symbols,
                worker_pid,
            });

            let mut paused = false;
            let mut fired_breakpoints = HashSet::new();

            if req.pause_for_debugger {
                seq += 1;
                if let Err(e) = worker.request(seq, "pause", &Value::Null) {
                    error = if force_cancelled.load(Ordering::SeqCst) {
                        status = "cancelled".into();
                        "已强制取消工作进程".into()
                    } else {
                        format!("{e:#}")
                    };
                } else {
                    paused = true;
                    transitions.push("paused".into());
                    notify.push(JobEvent::CBlockPaused {
                        run_id: run_id.into(),
                        out_dir: out_dir.to_path_buf(),
                        s,
                        d,
                        time_s: 0.0,
                        frozen_revision: req.frozen_revision.clone(),
                        worker_pid,
                        symbol_path: compile_res.symbol_path.clone(),
                        dataset: None,
                    });
                }
            } else {
                notify.push(JobEvent::CBlockRunning {
                    run_id: run_id.into(),
                    out_dir: out_dir.to_path_buf(),
                    s: 0,
                    d: 0,
                    time_s: 0.0,
                    frozen_revision: req.frozen_revision.clone(),
                    worker_pid,
                    symbol_path: compile_res.symbol_path.clone(),
                });
            }

            if error.is_empty() {
                'driver: loop {
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            JobCommand::Pause => {
                                if !paused {
                                    seq += 1;
                                    if let Err(e) = worker.request(seq, "pause", &Value::Null) {
                                        if force_cancelled.load(Ordering::SeqCst) {
                                            status = "cancelled".into();
                                            error = "Forced worker cancellation".into();
                                        } else {
                                            error = format!("{e:#}");
                                        }
                                        break 'driver;
                                    }
                                    paused = true;
                                    transitions.push("paused".into());
                                    let time_s = s.saturating_sub(1) as f64 * period_s;
                                    let ds = (!frames.is_empty())
                                        .then(|| build_cblock_dataset(run_id, period_s, &frames));
                                    notify.push(JobEvent::CBlockPaused {
                                        run_id: run_id.into(),
                                        out_dir: out_dir.to_path_buf(),
                                        s,
                                        d,
                                        time_s,
                                        frozen_revision: req.frozen_revision.clone(),
                                        worker_pid,
                                        symbol_path: compile_res.symbol_path.clone(),
                                        dataset: ds,
                                    });
                                }
                            }
                            JobCommand::StepCircuit => {}
                            JobCommand::Resume => {
                                if paused {
                                    seq += 1;
                                    if let Err(e) = worker.request(seq, "resume", &Value::Null) {
                                        if force_cancelled.load(Ordering::SeqCst) {
                                            status = "cancelled".into();
                                            error = "Forced worker cancellation".into();
                                        } else {
                                            error = format!("{e:#}");
                                        }
                                        break 'driver;
                                    }
                                    paused = false;
                                    transitions.push("resumed".into());
                                    let time_s = s.saturating_sub(1) as f64 * period_s;
                                    notify.push(JobEvent::CBlockRunning {
                                        run_id: run_id.into(),
                                        out_dir: out_dir.to_path_buf(),
                                        s,
                                        d,
                                        time_s,
                                        frozen_revision: req.frozen_revision.clone(),
                                        worker_pid,
                                        symbol_path: compile_res.symbol_path.clone(),
                                    });
                                }
                            }
                            JobCommand::Cancel | JobCommand::Shutdown => {
                                transitions.push("cancel-requested".into());
                                if !force_cancelled.load(Ordering::SeqCst) {
                                    seq += 1;
                                    let _ = worker.request(seq, "cancel", &Value::Null);
                                }
                                status = "cancelled".into();
                                if force_cancelled.load(Ordering::SeqCst) {
                                    error = "Forced worker cancellation".into();
                                }
                                break 'driver;
                            }
                        }
                    }

                    // Debugger Pause Timeout Safety: while paused, block strictly on host `cmd_rx`
                    // without issuing ANY timed worker requests so `lldb`-paused workers never time out.
                    if paused {
                        match cmd_rx.recv() {
                            Ok(JobCommand::Resume) => {
                                seq += 1;
                                if let Err(e) = worker.request(seq, "resume", &Value::Null) {
                                    if force_cancelled.load(Ordering::SeqCst) {
                                        status = "cancelled".into();
                                        error = "Forced worker cancellation".into();
                                    } else {
                                        error = format!("{e:#}");
                                    }
                                    break 'driver;
                                }
                                paused = false;
                                transitions.push("resumed".into());
                                let time_s = s.saturating_sub(1) as f64 * period_s;
                                notify.push(JobEvent::CBlockRunning {
                                    run_id: run_id.into(),
                                    out_dir: out_dir.to_path_buf(),
                                    s,
                                    d,
                                    time_s,
                                    frozen_revision: req.frozen_revision.clone(),
                                    worker_pid,
                                    symbol_path: compile_res.symbol_path.clone(),
                                });
                                continue 'driver;
                            }
                            Ok(JobCommand::Pause | JobCommand::StepCircuit) => continue 'driver,
                            Ok(JobCommand::Cancel) | Ok(JobCommand::Shutdown) | Err(_) => {
                                transitions.push("cancel-requested".into());
                                if !force_cancelled.load(Ordering::SeqCst) {
                                    seq += 1;
                                    let _ = worker.request(seq, "cancel", &Value::Null);
                                }
                                status = "cancelled".into();
                                if force_cancelled.load(Ordering::SeqCst) {
                                    error = "Forced worker cancellation".into();
                                }
                                break 'driver;
                            }
                        }
                    }

                    if s >= total_steps {
                        seq += 1;
                        match worker.request(seq, "finish", &Value::Null) {
                            Ok(_) => {
                                status = "completed".into();
                                transitions.push("completed".into());
                            }
                            Err(e) => {
                                if force_cancelled.load(Ordering::SeqCst) {
                                    status = "cancelled".into();
                                    error = "Forced worker cancellation".into();
                                } else {
                                    status = "failed".into();
                                    error = format!("{e:#}");
                                }
                            }
                        }
                        break 'driver;
                    }

                    seq += 1;
                    match worker.request(seq, "step", &Value::Null) {
                        Ok(frame) => {
                            s = frame["s"].as_u64().unwrap_or(s + 1);
                            d = s;
                            let time_s = frame["time"]
                                .as_f64()
                                .unwrap_or_else(|| s.saturating_sub(1) as f64 * period_s);
                            let tick = s.saturating_sub(1);
                            frames.push(frame);

                            if hit_breakpoint(
                                &req.breakpoints,
                                &mut fired_breakpoints,
                                s,
                                tick,
                                time_s,
                            ) {
                                seq += 1;
                                if let Err(e) = worker.request(seq, "pause", &Value::Null) {
                                    if force_cancelled.load(Ordering::SeqCst) {
                                        status = "cancelled".into();
                                        error = "Forced worker cancellation".into();
                                    } else {
                                        error = format!("{e:#}");
                                    }
                                    break 'driver;
                                }
                                paused = true;
                                transitions.push("paused".into());
                                let ds = Some(build_cblock_dataset(run_id, period_s, &frames));
                                notify.push(JobEvent::CBlockPaused {
                                    run_id: run_id.into(),
                                    out_dir: out_dir.to_path_buf(),
                                    s,
                                    d,
                                    time_s,
                                    frozen_revision: req.frozen_revision.clone(),
                                    worker_pid,
                                    symbol_path: compile_res.symbol_path.clone(),
                                    dataset: ds,
                                });
                            }
                        }
                        Err(e) => {
                            if force_cancelled.load(Ordering::SeqCst) {
                                status = "cancelled".into();
                                error = "Forced worker cancellation".into();
                            } else {
                                status = "failed".into();
                                error = format!("{e:#}");
                            }
                            break 'driver;
                        }
                    }
                }
            }
        }
        Err(e) => {
            if force_cancelled.load(Ordering::SeqCst) {
                status = "cancelled".into();
                error = "Forced worker cancellation".into();
            } else {
                status = "failed".into();
                error = format!("{e:#}");
            }
        }
    }

    worker.terminate();
    if let Err(e) = publish_cblock_record(
        out_dir,
        run_id,
        project_root_str,
        compile_res,
        &status,
        s,
        d,
        worker_pid,
        &frames,
        &transitions,
        &error,
    ) {
        status = "failed".into();
        error = format!("无法发布 C-Block 记录：{e:#}。{error}");
    }

    let time_s = frames
        .last()
        .and_then(|f| f["time"].as_f64())
        .unwrap_or(0.0);
    let final_ds = (!frames.is_empty()).then(|| build_cblock_dataset(run_id, period_s, &frames));

    notify.push(JobEvent::CBlockTerminal {
        run_id: run_id.into(),
        out_dir: out_dir.to_path_buf(),
        status: status.clone(),
        s,
        d,
        time_s,
        frozen_revision: req.frozen_revision.clone(),
        is_complete: status == "completed" && s == d,
        error,
        worker_pid,
        symbol_path: compile_res.symbol_path.clone(),
        dataset: final_ds,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ddea_app::cblock_build::CBlockToolchain;
    use ddea_app::{load_live_run_prefix, load_run_directory};
    use tempfile::tempdir;

    #[test]
    fn long_buck_preview_budget_counts_ticks_not_pwm_frames() {
        let timing = |end, frequency| {
            ddea_project::BuckTiming::from_model(&json!({"experiment": {
                "endTime": end, "switchFrequency": frequency
            }}))
            .unwrap()
        };
        assert!(!long_buck(None));
        assert!(!long_buck(Some(timing(0.02, 500_000))));
        let long = timing(0.0200001, 10_000);
        assert!(long_buck(Some(long)));
        assert_eq!(
            commit_tick_and_time(Some(long), 0., long.commits()).0,
            200_001
        );
    }

    #[test]
    fn resolve_packaged_and_development_tools() -> Result<()> {
        let root = tempdir()?;
        let exe = root.path().join("DDEAsim.exe");
        let runtime = root.path().join("runtime");
        fs::create_dir(&runtime)?;
        for name in ["ddea_worker.exe", "ddea_cblock_runner.exe"] {
            assert!(resolve_tool_at(&exe, name).is_err());
            let direct = root.path().join(name);
            fs::write(&direct, b"")?;
            assert_eq!(resolve_tool_at(&exe, name)?, direct);
            assert_eq!(
                resolve_tool_at(&root.path().join("deps/test.exe"), name)?,
                direct
            );
            let bundled = runtime.join(name);
            fs::write(&bundled, b"")?;
            assert_eq!(resolve_tool_at(&exe, name)?, bundled);
        }
        Ok(())
    }

    fn write_test_buck_project(dir: &Path, mode: &str) -> (PathBuf, Value) {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/fixtures");
        fs::copy(
            fixtures.join("buck-model.json"),
            dir.join("buck-model.json"),
        )
        .unwrap();
        let mut doc = read_json(fixtures.join("buck.ddec")).unwrap();
        doc["experiment"]["workload"] = json!({"kind": "buck-g1", "mode": mode});
        let p = dir.join("buck.ddec");
        fs::write(&p, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
        (p, doc)
    }

    #[test]
    fn topology_memory_step_pause_freeze_and_replay() -> Result<()> {
        if resolve_worker_executable().is_err() {
            // 与现有真实作业测试一致。只构建宿主单测时不一定存在同目录工作进程。
            eprintln!("未找到 ddea_worker.exe，跳过真实工作进程回归。");
            return Ok(());
        }
        let temp = tempdir()?;
        let (old_path, _) = write_test_buck_project(temp.path(), "open");
        let mut ops = ProjectOps::default();
        ops.open_path(&old_path);
        let mut req = json!({"requestId":"memory","frozenRevision":8,"frozenDocument":circuit::divider(),"breakpoints":[2]});
        let report = circuit::compile(&mut ops, &req);
        assert_eq!(report["ok"], true, "{report}");
        req["circuitPlanDigest"] = report["planDigest"].clone();
        let mut runner = JobRunner::default();
        let initial = runner.start_job(&mut ops, None, &req).initial_job_status;
        assert_eq!(initial["status"], "accepted", "{initial}");
        let mut pauses = Vec::new();
        loop {
            match runner.event_rx.recv_timeout(Duration::from_secs(15))? {
                JobEvent::Paused {
                    run_id,
                    out_dir,
                    s,
                    d,
                    snapshot,
                    frozen_revision,
                    ..
                } => {
                    assert_eq!(s, d);
                    assert_eq!(frozen_revision, 8);
                    pauses.push(s);
                    let live = ddea_app::load_live_run_prefix(
                        &out_dir,
                        &snapshot,
                        &run_id,
                        "paused",
                        Some(s),
                        d,
                    );
                    assert!(live.diagnostics.is_empty(), "{:?}", live.diagnostics);
                    assert_eq!(
                        live.dataset.find_signal("I[\"ra\"]").unwrap().samples.len(),
                        s as usize
                    );
                    if s == 2 {
                        req["frozenRevision"] = json!(9);
                        req["frozenDocument"]["components"][1]["value"] = json!(500);
                        assert_eq!(circuit::compile(&mut ops, &req)["ok"], true);
                        assert!(runner.step_circuit(&run_id));
                    } else {
                        assert!(runner.resume(&run_id));
                    }
                }
                JobEvent::Terminal {
                    run_id,
                    status,
                    error,
                    out_dir,
                    s,
                    d,
                    time_s,
                    frozen_revision,
                    ..
                } => {
                    assert_eq!(status, "completed", "{error}");
                    assert_eq!(pauses, [2, 3]);
                    assert_eq!(frozen_revision, 8);
                    assert_eq!((s, d, time_s), (4, 4, 0.000025));
                    runner.retain_verified_circuit(&run_id);
                    runner.clear_if_finished(&run_id);
                    assert!(!temp.path().join(".ddea_runs").exists());
                    let loaded = ddea_app::load_run_directory(&out_dir);
                    assert!(
                        loaded.simulated && loaded.is_complete,
                        "{:?}",
                        loaded.diagnostics
                    );
                    for (id, expected) in [
                        ("V[\"b\",\"0\"]", 6.),
                        ("V[\"0\",\"b\"]", -6.),
                        ("V[\"b\",\"b\"]", 0.),
                    ] {
                        let signal = loaded.dataset.find_signal(id).unwrap();
                        assert_eq!(signal.samples.len(), 4);
                        assert!(
                            signal.samples.iter().all(|v| v.side == SampleSide::Right
                                && (v.value - expected).abs() < 1e-6)
                        );
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
    }

    #[test]
    fn trust_gate_blocks_native_run_before_creating_output_dir() {
        let tmp = tempdir().unwrap();
        let (path, doc) = write_test_buck_project(tmp.path(), "native");
        let mut ops = ProjectOps::default();
        ops.open_path(&path);

        let mut runner = JobRunner::default();
        let outcome = runner.start_job(
            &mut ops,
            None,
            &json!({
                "frozenDocument": doc,
                "frozenRevision": 1,
                "sourcePath": path,
            }),
        );
        assert_eq!(outcome.initial_job_status["status"], "failed");
        assert_eq!(
            outcome.initial_job_status["diagnostics"][0]["code"],
            "trust.denied"
        );
        assert_eq!(
            outcome.trust_update.as_ref().unwrap()["trustGranted"],
            false
        );
        assert!(!tmp.path().join(".ddea_runs").exists());
    }

    #[test]
    fn sibling_instances_pause_and_resume_from_both_entries() {
        if resolve_worker_executable().is_err() {
            return; // Like the Buck tests, requires a separately built worker.
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/p3");
        let tmp = tempdir().unwrap();
        for name in ["entry.ddea", "root.ddec", "block.ddea"] {
            fs::copy(fixtures.join(name), tmp.path().join(name)).unwrap();
        }
        let expected = ddea_project::prepare_project(tmp.path().join("root.ddec")).unwrap();
        for entry in ["entry.ddea", "root.ddec"] {
            let mut ops = ProjectOps::default();
            let path = tmp.path().join(entry);
            let (loaded, _, _) = ops.open_path(&path);
            let mut runner = JobRunner::default();
            let outcome = runner.start_job(
                &mut ops,
                None,
                &json!({
                    "frozenDocument": loaded["document"], "sourcePath": path,
                    "frozenRevision": 0, "breakpoints": [2],
                }),
            );
            let initial = outcome.initial_job_status;
            assert_eq!(initial["status"], "accepted", "{initial}");
            let mut paused = false;
            loop {
                match runner
                    .event_rx
                    .recv_timeout(Duration::from_secs(15))
                    .unwrap()
                {
                    JobEvent::Paused {
                        run_id,
                        out_dir,
                        snapshot,
                        s,
                        d,
                        time_s,
                        ..
                    } => {
                        assert_eq!((s, d, time_s), (2, 2, 0.001));
                        assert_eq!(snapshot, expected);
                        let live = load_live_run_prefix(
                            &out_dir,
                            &snapshot,
                            &run_id,
                            "paused",
                            Some(s),
                            d,
                        );
                        assert!(live.ok && !live.is_complete, "{:?}", live.diagnostics);
                        for (id, value) in [("left/out", 9.), ("right/out", 6.)] {
                            let samples = &live.dataset.find_signal(id).unwrap().samples;
                            assert_eq!(samples.len(), 2);
                            assert_eq!(samples[1].value, value);
                        }
                        paused = true;
                        assert!(runner.resume(&run_id));
                    }
                    JobEvent::Terminal {
                        status,
                        error,
                        out_dir,
                        s,
                        d,
                        ..
                    } => {
                        assert_eq!(status, "completed", "{error}");
                        assert!(paused);
                        assert_eq!((s, d), (4, 4));
                        let run = load_run_directory(&out_dir);
                        assert!(
                            run.ok && run.is_complete && !run.simulated,
                            "{:?}",
                            run.diagnostics
                        );
                        assert_eq!(run.dataset.events.len(), 4);
                        for (id, value) in [("left/out", 6.), ("right/out", 4.)] {
                            assert_eq!(
                                run.dataset.find_signal(id).unwrap().samples[3].value,
                                value
                            );
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn breakpoint_pause_live_prefix_save_during_run_and_resume_complete() {
        if resolve_worker_executable().is_err() {
            // Skip worker execution test only if ddea_worker.exe has not been built yet.
            return;
        }
        let tmp = tempdir().unwrap();
        let (path, doc) = write_test_buck_project(tmp.path(), "pi");
        let mut ops = ProjectOps::default();
        ops.open_path(&path);

        let mut runner = JobRunner::default();
        let outcome = runner.start_job(
            &mut ops,
            None,
            &json!({
                "frozenDocument": doc,
                "frozenRevision": 1,
                "sourcePath": path,
                "breakpoints": [50],
            }),
        );
        assert_eq!(outcome.initial_job_status["status"], "accepted");

        let mut paused_ev = None;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Some(ev) = runner.try_recv_event() {
                if matches!(ev, JobEvent::Paused { .. }) {
                    paused_ev = Some(ev);
                    break;
                }
            } else {
                thread::sleep(Duration::from_millis(10));
            }
        }
        let Some(JobEvent::Paused {
            run_id,
            out_dir,
            snapshot,
            s,
            d,
            ..
        }) = paused_ev
        else {
            panic!("Expected JobEvent::Paused at breakpoint 50");
        };
        assert_eq!(s, 50);
        assert_eq!(d, 50);
        assert!(!out_dir.join("manifest.json").exists());

        // Inspect live prefix while paused (without manifest.json)
        let prefix = load_live_run_prefix(&out_dir, &snapshot, &run_id, "paused", Some(s), d);
        assert!(prefix.ok, "{:?}", prefix.diagnostics);
        assert!(!prefix.is_complete);
        assert_eq!(prefix.verified_prefix_d, 50);
        assert_eq!(prefix.last_commit_s, Some(50));

        // Save modified project document while paused -> must NOT mutate frozen snapshot!
        let mut edited = doc.clone();
        edited["components"][5]["value"] = json!(24);
        let (saved, _) = ops.save(None, &edited, false).unwrap();
        assert_eq!(saved["savedRevision"], 2);
        let frozen_on_disk = read_json(out_dir.join("snapshot/input.json")).unwrap();
        assert_eq!(frozen_on_disk["model"]["components"][5]["value"], 12);

        // Resume and run to completion
        assert!(runner.resume(&run_id));
        let mut terminal_ev = None;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Some(ev) = runner.try_recv_event() {
                if matches!(ev, JobEvent::Terminal { .. }) {
                    terminal_ev = Some(ev);
                    break;
                }
            } else {
                thread::sleep(Duration::from_millis(10));
            }
        }
        let Some(JobEvent::Terminal {
            status,
            s,
            d,
            is_complete,
            ..
        }) = terminal_ev
        else {
            panic!("Expected JobEvent::Terminal");
        };
        assert_eq!(status, "completed");
        assert!(is_complete);
        assert_eq!(s, 2001);
        assert_eq!(d, 2001);
        assert!(out_dir.join("manifest.json").is_file());
        let loaded = load_run_directory(&out_dir);
        assert!(loaded.ok && loaded.is_complete);
        runner.clear_if_finished(&run_id);
        assert!(!runner.is_active());
    }

    #[test]
    fn force_cancel_while_paused_and_shutdown_cleanup() {
        if resolve_worker_executable().is_err() {
            return;
        }
        let tmp = tempdir().unwrap();
        let (path, doc) = write_test_buck_project(tmp.path(), "pi");
        let mut ops = ProjectOps::default();
        ops.open_path(&path);

        let mut runner = JobRunner::default();
        let outcome = runner.start_job(
            &mut ops,
            None,
            &json!({
                "frozenDocument": doc,
                "frozenRevision": 1,
                "sourcePath": path,
                "breakpoints": [10],
            }),
        );
        let run_id = outcome.initial_job_status["runId"]
            .as_str()
            .unwrap()
            .to_owned();

        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Some(JobEvent::Paused { .. }) = runner.try_recv_event() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        assert!(runner.cancel(&run_id, true));
        let mut terminal_ev = None;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(ev) = runner.try_recv_event() {
                if matches!(ev, JobEvent::Terminal { .. }) {
                    terminal_ev = Some(ev);
                    break;
                }
            } else {
                thread::sleep(Duration::from_millis(10));
            }
        }
        let Some(JobEvent::Terminal {
            status,
            out_dir,
            is_complete,
            ..
        }) = terminal_ev
        else {
            panic!("Expected Terminal cancelled event");
        };
        assert_eq!(status, "cancelled");
        assert!(!is_complete);
        let loaded = load_run_directory(&out_dir);
        assert!(loaded.ok);
        assert!(!loaded.is_complete);
        runner.shutdown();
    }

    #[test]
    fn unsaved_buffer_run_keeps_temp_dir_alive_until_clear_if_finished() {
        if resolve_worker_executable().is_err() {
            return;
        }
        let unsaved_doc = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "unsaved-pi",
            "kind": "control",
            "clocks": [{"clockId": "sample", "period": 0.001}],
            "ports": [
                {"portId": "vout", "name": "Vout", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "sample"},
                {"portId": "duty", "name": "Duty", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "sample", "directInputs": ["vout"]}
            ],
            "components": [
                {"id": "PI1", "type": "PI", "target": 12.0, "kp": 0.01, "ki": 10.0, "bias": 0.5, "initialIntegral": 0.0, "min": 0.0, "max": 1.0}
            ],
            "experiment": {
                "endTime": 0.01,
                "workload": {"kind": "pi-samples", "signal": "vout", "samples": [12.0, 11.5, 12.0]}
            }
        });

        let mut ops = ProjectOps::default();
        let mut runner = JobRunner::default();
        let outcome = runner.start_job(
            &mut ops,
            None,
            &json!({
                "frozenDocument": unsaved_doc,
                "frozenRevision": 1,
            }),
        );
        assert_eq!(
            outcome.initial_job_status["status"], "accepted",
            "{:?}",
            outcome.initial_job_status
        );

        let mut terminal_ev = None;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Some(ev) = runner.try_recv_event() {
                if matches!(ev, JobEvent::Terminal { .. }) {
                    terminal_ev = Some(ev);
                    break;
                }
            } else {
                thread::sleep(Duration::from_millis(10));
            }
        }
        let Some(JobEvent::Terminal {
            run_id,
            out_dir,
            status,
            is_complete,
            ..
        }) = terminal_ev
        else {
            panic!("Expected Terminal event for unsaved buffer run");
        };
        assert_eq!(status, "completed");
        assert!(is_complete);
        // Before clear_if_finished(&run_id), TempDir and manifest.json MUST still exist!
        assert!(out_dir.join("manifest.json").is_file());
        let loaded = load_run_directory(&out_dir);
        assert!(loaded.ok && loaded.is_complete);
        assert!(loaded.has_waveforms);

        // Once Bridge::poll_jobs finishes loading and calls clear_if_finished, TempDir is cleaned up.
        runner.clear_if_finished(&run_id);
        assert!(!out_dir.exists());
    }

    fn write_test_cblock_project(dir: &Path) -> (PathBuf, Value, CBlockBuildConfig) {
        fs::write(
            dir.join("pi_ctrl.h"),
            "#ifndef PI_CTRL_H\n#define PI_CTRL_H\ntypedef struct { double kp; } BlockParams;\ntypedef struct { double u; } BlockInputs;\ntypedef struct { double y; } BlockOutputs;\ntypedef struct { double acc; } BlockState;\nvoid ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y);\nvoid ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y, BlockState *s, const BlockParams *p);\nvoid ddea_terminate(BlockState *s, const BlockParams *p);\n#endif\n",
        )
        .unwrap();
        fs::write(
            dir.join("pi_ctrl.c"),
            "#include \"pi_ctrl.h\"\nvoid ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y) { (void)p; s->acc = 0.0; y->y = 0.0; }\nvoid ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y, BlockState *s, const BlockParams *p) { (void)t; s->acc += u->u * dt; y->y = p->kp * u->u + s->acc; }\nvoid ddea_terminate(BlockState *s, const BlockParams *p) { (void)s; (void)p; }\n",
        )
        .unwrap();

        let doc = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "cblock-debug-test",
            "kind": "control",
            "clocks": [{"clockId": "sample", "period": 0.001}],
            "ports": [
                {"portId": "u", "name": "U", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "sample"},
                {"portId": "y", "name": "Y", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "sample", "directInputs": ["u"]}
            ],
            "components": [{
                "id": "CB1",
                "type": "CBlock",
                "kp": 2.5,
                "cblock": {
                    "blockName": "pi_ctrl",
                    "sources": ["pi_ctrl.c"],
                    "generatedInterface": "pi_ctrl.h",
                    "params": [{"id": "kp", "dtype": "double", "width": 1}],
                    "inputs": [{"id": "u", "dtype": "double", "width": 1}],
                    "outputs": [{"id": "y", "dtype": "double", "width": 1}],
                    "state": [{"id": "acc", "dtype": "double", "width": 1}]
                }
            }]
        });
        let p = dir.join("cblock.ddea");
        fs::write(&p, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
        let cfg = CBlockBuildConfig {
            sources: vec!["pi_ctrl.c".into()],
            include_dirs: Vec::new(),
            defines: Vec::new(),
            extra_options: Vec::new(),
            toolchain: CBlockToolchain::Auto,
            profile: CBlockBuildProfile::Debug,
        };
        (p, doc, cfg)
    }

    #[test]
    fn cblock_debug_blocks_untrusted_before_creating_runs_dir() {
        let tmp = tempdir().unwrap();
        let (path, doc, cfg) = write_test_cblock_project(tmp.path());
        let mut ops = ProjectOps::default();
        ops.open_path(&path);

        let mut runner = JobRunner::default();
        let outcome = runner.start_cblock_job(
            &mut ops,
            None,
            CBlockJobRequest {
                source_path: Some(path),
                document: doc,
                component_id: "CB1".into(),
                config: cfg,
                samples: vec![1.0, 2.0, 3.0],
                breakpoints: Vec::new(),
                pause_for_debugger: false,
                frozen_revision: json!(1),
            },
        );
        assert_eq!(outcome.initial_job_status["status"], "failed");
        assert_eq!(
            outcome.initial_job_status["diagnostics"][0]["code"],
            "trust.denied"
        );
        assert_eq!(outcome.build_result["ok"], false);
        assert!(!tmp.path().join(".ddea_runs").exists());
    }

    #[test]
    fn cblock_debug_pause_survives_exceeding_step_timeout_then_resumes_and_completes() {
        if resolve_cblock_runner_executable().is_err() {
            return;
        }
        let tmp = tempdir().unwrap();
        let (path, doc, cfg) = write_test_cblock_project(tmp.path());
        let mut ops = ProjectOps::default();
        ops.open_path(&path);
        assert_eq!(ops.grant_trust("native")["trustGranted"], true);

        let mut runner = JobRunner::default();
        let outcome = runner.start_cblock_job_with_timeout(
            &mut ops,
            None,
            CBlockJobRequest {
                source_path: Some(path),
                document: doc,
                component_id: "CB1".into(),
                config: cfg,
                samples: vec![1.0, 2.0, 3.0, 4.0, 5.0],
                breakpoints: vec![Breakpoint::Commit(3)],
                pause_for_debugger: true,
                frozen_revision: json!(1),
            },
            Duration::from_millis(350),
        );
        assert_eq!(
            outcome.initial_job_status["status"], "accepted",
            "{:?}",
            outcome.initial_job_status
        );
        assert_eq!(outcome.build_result["ok"], true);
        assert_eq!(outcome.build_result["hasDebugSymbols"], true);

        let mut saw_pid = None;
        let mut paused_at_zero = false;
        let mut paused_at_bp = false;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Some(ev) = runner.try_recv_event() {
                match ev {
                    JobEvent::CBlockBuildUpdate { worker_pid, .. } => {
                        saw_pid = worker_pid;
                    }
                    JobEvent::CBlockPaused {
                        run_id,
                        s,
                        worker_pid,
                        symbol_path,
                        ..
                    } => {
                        assert!(worker_pid.is_some());
                        assert!(symbol_path.is_some());
                        if s == 0 {
                            paused_at_zero = true;
                            // Wait 700ms (> 2x 350ms step_timeout!) to prove paused job NEVER times out.
                            thread::sleep(Duration::from_millis(700));
                            assert!(runner.resume(&run_id));
                        } else if s == 3 {
                            paused_at_bp = true;
                            thread::sleep(Duration::from_millis(700));
                            assert!(runner.resume(&run_id));
                        }
                    }
                    JobEvent::CBlockTerminal {
                        run_id,
                        out_dir,
                        status,
                        s,
                        d,
                        is_complete,
                        dataset,
                        error,
                        ..
                    } => {
                        assert_eq!(status, "completed", "{error}");
                        assert!(is_complete);
                        assert_eq!((s, d), (5, 5));
                        assert!(paused_at_zero && paused_at_bp);
                        assert!(saw_pid.is_some());
                        let manifest = read_json(out_dir.join("manifest.json")).unwrap();
                        assert_eq!(manifest["format"], "ddea.cblock-debug/1");
                        assert_eq!(manifest["status"], "completed");
                        let ds = dataset.unwrap();
                        let y_sig = ds.find_signal("y").unwrap();
                        assert_eq!(y_sig.samples.len(), 5);
                        assert!((y_sig.samples[0].value - 2.501).abs() < 1e-6);
                        runner.clear_if_finished(&run_id);
                        return;
                    }
                    _ => {}
                }
            } else {
                thread::sleep(Duration::from_millis(10));
            }
        }
        panic!("Timed out waiting for C-Block debug run completion");
    }

    #[test]
    fn cblock_force_cancel_while_paused_terminates_worker_cleanly() {
        if resolve_cblock_runner_executable().is_err() {
            return;
        }
        let tmp = tempdir().unwrap();
        let (path, doc, cfg) = write_test_cblock_project(tmp.path());
        let mut ops = ProjectOps::default();
        ops.open_path(&path);
        assert_eq!(ops.grant_trust("native")["trustGranted"], true);

        let mut runner = JobRunner::default();
        let outcome = runner.start_cblock_job(
            &mut ops,
            None,
            CBlockJobRequest {
                source_path: Some(path),
                document: doc,
                component_id: "CB1".into(),
                config: cfg,
                samples: vec![1.0; 10],
                breakpoints: Vec::new(),
                pause_for_debugger: true,
                frozen_revision: json!(1),
            },
        );
        let run_id = outcome.initial_job_status["runId"]
            .as_str()
            .unwrap()
            .to_owned();

        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Some(JobEvent::CBlockPaused { .. }) = runner.try_recv_event() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        assert!(runner.cancel(&run_id, true));
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(JobEvent::CBlockTerminal {
                out_dir,
                status,
                is_complete,
                ..
            }) = runner.try_recv_event()
            {
                assert_eq!(status, "cancelled");
                assert!(!is_complete);
                let manifest = read_json(out_dir.join("manifest.json")).unwrap();
                assert_eq!(manifest["format"], "ddea.cblock-debug/1");
                assert_eq!(manifest["status"], "cancelled");
                runner.clear_if_finished(&run_id);
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("Timed out waiting for C-Block force cancel");
    }
}
