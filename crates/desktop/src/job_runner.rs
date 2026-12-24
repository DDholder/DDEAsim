use crate::bridge::project_ops::ProjectOps;
use crate::payload;
use anyhow::{Context, Result, bail};
use ddea_app::project_tree::{format_affected_connections, lower_composite_run};
use ddea_project::{Project, canonical_json, read_json};
use ddea_record::{RunResult, publish_record};
use ddea_runtime::{InterruptHandle, RunSession};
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
    Cancel,
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum JobEvent {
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
        s: u64,
        d: u64,
        time_s: f64,
        frozen_revision: Value,
    },
    Terminal {
        run_id: String,
        out_dir: PathBuf,
        status: String,
        s: u64,
        d: u64,
        time_s: f64,
        frozen_revision: Value,
        is_complete: bool,
        error: String,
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
    finished: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    _unsaved_temp: Option<TempDir>,
}

pub struct JobRunner {
    active: Option<ActiveJob>,
    event_tx: Sender<JobEvent>,
    event_rx: Receiver<JobEvent>,
    shutting_down: Arc<AtomicBool>,
}

impl Default for JobRunner {
    fn default() -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        Self {
            active: None,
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
    let exe = std::env::current_exe().context("Cannot locate current executable")?;
    let direct = exe.with_file_name("ddea_worker.exe");
    if direct.is_file() {
        return Ok(direct);
    }
    if exe.parent().and_then(|p| p.file_name()) == Some(OsStr::new("deps"))
        && let Some(parent_bin) = exe
            .parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("ddea_worker.exe"))
        && parent_bin.is_file()
    {
        return Ok(parent_bin);
    }
    bail!("ddea_worker.exe not found next to {}", exe.display())
}

fn commit_tick_and_time(is_buck: bool, period_s: f64, s: u64) -> (u64, f64) {
    if s == 0 {
        return (0, 0.0);
    }
    if is_buck {
        let tick = (s - 1) * 100;
        (tick, tick as f64 * 1e-7)
    } else {
        let tick = s - 1;
        (tick, tick as f64 * period_s)
    }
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
                    "Another simulation job is already running or paused",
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
                    "Missing frozenDocument object",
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
        let candidate_source = explicit_source.or_else(|| project_ops.entry_path.clone());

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
                            "Cannot create temporary directory for unsaved buffer",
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
                        "Cannot create temporary directory for unsaved buffer",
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
                    "External template has breaking port or parameter changes".to_owned()
                } else {
                    format!("Breaking external port change: {summary}")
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
        let lowered = match lower_composite_run(&Project {
            source: effective_source.clone(),
            document: frozen_doc,
        }) {
            Ok(l) => l,
            Err(diag) => {
                return fail(&temp_run_id, vec![json!(diag)], None, diff_payload_opt);
            }
        };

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
        let notify = JobNotify::new(self.event_tx.clone(), hwnd, self.shutting_down.clone());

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
            finished,
            join: Some(join),
            _unsaved_temp: unsaved_temp,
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

    pub fn cancel(&self, run_id: &str, force: bool) -> bool {
        let Some(job) = &self.active else {
            return false;
        };
        if !run_id.is_empty() && job.run_id != run_id {
            return false;
        }
        if force
            && let Some(handle) = job
                .interrupt
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
        {
            handle.interrupt();
        }
        job.cmd_tx.send(JobCommand::Cancel).is_ok()
    }

    pub fn shutdown(&mut self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let Some(mut job) = self.active.take() else {
            return;
        };
        let _ = job.cmd_tx.send(JobCommand::Shutdown);
        if let Some(handle) = job
            .interrupt
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            handle.interrupt();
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
    let is_buck = snapshot["model"]["experiment"]["workload"]["kind"] == "buck-g1";
    let period_s = snapshot["model"]["clocks"][0]["period"]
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
                    run_id: run_id.into(),
                    out_dir: out_dir.to_path_buf(),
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

    if let Err(e) = session.start(worker_payload) {
        run_error = Some(format!("{e:#}"));
    }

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
            while let Ok(cmd) = cmd_rx.try_recv() {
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
                            let (_, time_s) = commit_tick_and_time(is_buck, period_s, s);
                            notify.push(JobEvent::Paused {
                                run_id: run_id.into(),
                                out_dir: out_dir.to_path_buf(),
                                snapshot: snapshot.clone(),
                                s,
                                d,
                                time_s,
                                frozen_revision: frozen_revision.clone(),
                            });
                        }
                    }
                    JobCommand::Resume => {
                        if paused {
                            if let Err(e) = session.resume() {
                                run_error = Some(format!("{e:#}"));
                                break 'driver;
                            }
                            if !session.result().status.is_empty() {
                                break 'driver;
                            }
                            paused = false;
                            let s = session.result().last_seen;
                            let d = session.result().durable;
                            let (_, time_s) = commit_tick_and_time(is_buck, period_s, s);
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

            if paused {
                match cmd_rx.recv() {
                    Ok(JobCommand::Resume) => {
                        if let Err(e) = session.resume() {
                            run_error = Some(format!("{e:#}"));
                            break 'driver;
                        }
                        if !session.result().status.is_empty() {
                            break 'driver;
                        }
                        paused = false;
                        let s = session.result().last_seen;
                        let d = session.result().durable;
                        let (_, time_s) = commit_tick_and_time(is_buck, period_s, s);
                        notify.push(JobEvent::Running {
                            run_id: run_id.into(),
                            out_dir: out_dir.to_path_buf(),
                            s,
                            d,
                            time_s,
                            frozen_revision: frozen_revision.clone(),
                        });
                        continue 'driver;
                    }
                    Ok(JobCommand::Pause) => continue 'driver,
                    Ok(JobCommand::Cancel) | Ok(JobCommand::Shutdown) | Err(_) => {
                        if let Err(e) = session.cancel() {
                            run_error = Some(format!("{e:#}"));
                        }
                        break 'driver;
                    }
                }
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
            let (tick, time_s) = commit_tick_and_time(is_buck, period_s, s);

            if hit_breakpoint(breakpoints, &mut fired_breakpoints, s, tick, time_s) {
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
                notify.push(JobEvent::Paused {
                    run_id: run_id.into(),
                    out_dir: out_dir.to_path_buf(),
                    snapshot: snapshot.clone(),
                    s,
                    d,
                    time_s,
                    frozen_revision: frozen_revision.clone(),
                });
                continue 'driver;
            }

            let d = session.result().durable;
            if d > last_reported_d
                && (last_progress_at.elapsed() >= Duration::from_millis(150) || d == total_steps)
            {
                last_reported_d = d;
                last_progress_at = Instant::now();
                notify.push(JobEvent::Progress {
                    run_id: run_id.into(),
                    out_dir: out_dir.to_path_buf(),
                    snapshot: snapshot.clone(),
                    s,
                    d,
                    time_s,
                    frozen_revision: frozen_revision.clone(),
                });
            }
        }
    }

    let mut terminal = session.result().clone();
    let started = session.started().clone();
    let mut transitions = session.transitions().to_vec();
    if terminal.status.is_empty() {
        terminal.status = "failed".into();
        terminal.error =
            run_error.unwrap_or_else(|| "Run session terminated without status".into());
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
        terminal.error = format!("Cannot publish run record: {error:#}. {}", terminal.error);
    }

    let (_, time_s) = commit_tick_and_time(is_buck, period_s, terminal.last_seen);
    notify.push(JobEvent::Terminal {
        run_id: run_id.into(),
        out_dir: out_dir.to_path_buf(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use ddea_app::{load_live_run_prefix, load_run_directory};
    use tempfile::tempdir;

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
}
