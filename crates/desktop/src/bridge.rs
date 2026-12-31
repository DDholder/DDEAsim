#[path = "a4_ops.rs"]
pub mod a4_ops;
#[path = "circuit.rs"]
mod circuit;
#[path = "control.rs"]
mod control;
#[path = "editor_draft.rs"]
mod editor_draft;
#[path = "job_runner.rs"]
pub mod job_runner;
#[path = "pcb.rs"]
mod pcb;
#[path = "project_ops.rs"]
pub mod project_ops;
#[path = "study.rs"]
mod study;
#[path = "upgrade.rs"]
mod upgrade;

use crate::{
    config::{Launch, Report},
    native::Host,
    payload,
};
use a4_ops::{A4State, BatchEvent, l2_solver::DeviceRunner};
use anyhow::{Context, Result};
use ddea_app::cblock_build::CBlockBuildConfig;
use ddea_app::project_tree::load_live_run_prefix;
use ddea_app::*;
use job_runner::{CBlockJobRequest, JobEvent, JobRunner, parse_breakpoints};
use project_ops::ProjectOps;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct Bridge {
    dataset: Option<WaveformDataset>,
    cache: MultiResEnvelopeCache,
    consumer: ShmPreviewConsumer,
    run_id: Option<String>,
    status: Value,
    last_view: Option<(f64, f64, usize)>,
    generation: u64,
    project_ops: ProjectOps,
    job_runner: JobRunner,
    reviews: circuit::Reviews,
    sweeps: circuit::Sweeps,
    verified_circuit: Option<PathBuf>,
    circuit_origin: Option<(Option<PathBuf>, String)>,
    devices: DeviceRunner,
    a4_state: A4State,
    pcb: pcb::Runner,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct LoadError {
    run: bool,
    source: String,
    diagnostics: Value,
}
impl LoadError {
    fn new(run: bool, source: &str, code: &str, message: &str) -> Self {
        Self {
            run,
            source: source.into(),
            diagnostics: json!([{"severity":"error","code":code,"message":message}]),
        }
    }
    fn send(self, host: &mut Host, config: &Launch, report: &mut Report) -> Result<bool> {
        let message = self.diagnostics[0]["message"]
            .as_str()
            .unwrap_or("加载失败");
        host.send(
            if self.run {
                "run.error"
            } else {
                "fixture.error"
            },
            json!({"source":self.source,"message":message,"diagnostics":self.diagnostics}),
        )?;
        if config.smoke {
            report.stage = if self.run {
                "run_error"
            } else {
                "fixture_error"
            };
            report.finish(2, message);
            report.details["diagnostics"] = self.diagnostics;
        }
        Ok(config.smoke)
    }
}

enum Input {
    Fixture(PathBuf),
    Run(PathBuf),
    Shm(String, u32),
}
impl Input {
    fn target(config: &Launch) -> Option<Self> {
        config
            .shm
            .clone()
            .map(|s| Self::Shm(s, 50))
            .or_else(|| config.run.clone().map(Self::Run))
            .or_else(|| config.fixture.clone().map(Self::Fixture))
    }
}

impl Bridge {
    pub fn shutdown(&mut self) {
        self.sweeps.cancel(None);
        self.pcb.finish();
        self.devices.revoke();
        self.job_runner.shutdown();
        self.devices.finish();
        self.a4_state.shutdown();
    }

    pub fn on_window_activate(&mut self, host: &mut Host) -> Result<()> {
        let (diff, has_changes, trust_upd) = self.project_ops.check_external_diff(None, None);
        if has_changes {
            host.send("project.externalDiff", diff)?;
        }
        if let Some(t) = trust_upd {
            self.devices.revoke();
            host.send("trust.status", t)?;
        }
        Ok(())
    }

    pub fn poll_jobs(&mut self, host: &mut Host, report: &mut Report) -> Result<()> {
        while let Some(ev) = self.job_runner.try_recv_event() {
            match ev {
                JobEvent::PcbProgress(reply) => host.send("pcb.progress.v1", reply)?,
                JobEvent::PcbTerminal(reply) => {
                    self.pcb.finish();
                    host.send("pcb.result.v1", reply)?;
                }
                JobEvent::CircuitReview {
                    generation,
                    reply,
                    receipt,
                } => {
                    if self
                        .reviews
                        .finish(&mut self.project_ops, generation, receipt)
                    {
                        host.send("circuit.compiled.v1", reply)?;
                    }
                    self.reviews.start(
                        &self.project_ops,
                        self.job_runner.notifier(Some(host.hwnd())),
                    )?;
                }
                JobEvent::CircuitSweep(reply) => {
                    if self.sweeps.finish() {
                        host.send("circuit.sweepResult.v1", reply)?;
                    }
                    self.sweeps.start(
                        &self.project_ops,
                        self.job_runner.notifier(Some(host.hwnd())),
                    )?;
                }
                JobEvent::DeviceTerminal(result) => {
                    self.devices.finish();
                    host.send("l2.result", result)?;
                }
                JobEvent::Running {
                    run_id,
                    out_dir,
                    s,
                    d,
                    time_s,
                    frozen_revision,
                } => {
                    host.send(
                        "job.status",
                        payload::job_status(
                            &run_id,
                            "running",
                            s,
                            d,
                            time_s,
                            None,
                            &frozen_revision,
                            false,
                            Some(&out_dir),
                            &[],
                        ),
                    )?;
                }
                JobEvent::Waveforms(batch) => {
                    self.detach(host)?;
                    if let Some(data) = self.append_preview(*batch) {
                        self.send_run(host, data)?;
                        self.envelope(host, report)?;
                    }
                }
                JobEvent::Paused {
                    run_id,
                    out_dir,
                    snapshot,
                    prepared,
                    s,
                    d,
                    time_s,
                    frozen_revision,
                } => {
                    let prefix = match prepared {
                        Some(prefix) => *prefix,
                        None => {
                            load_live_run_prefix(&out_dir, &snapshot, &run_id, "paused", Some(s), d)
                        }
                    };
                    if prefix.ok {
                        self.apply_run_result(host, report, &out_dir, prefix)?;
                    }
                    host.send(
                        "job.status",
                        payload::job_status(
                            &run_id,
                            "paused",
                            s,
                            d,
                            time_s,
                            Some(s),
                            &frozen_revision,
                            false,
                            Some(&out_dir),
                            &[],
                        ),
                    )?;
                }
                JobEvent::Terminal {
                    circuit,
                    control,
                    run_id,
                    out_dir,
                    prepared,
                    mut status,
                    s,
                    d,
                    time_s,
                    frozen_revision,
                    mut is_complete,
                    mut error,
                } => {
                    let mut verified = false;
                    if out_dir.join("manifest.json").is_file() {
                        let result = match prepared {
                            Some(result) => *result,
                            None => load_run_directory(&out_dir),
                        };
                        verified =
                            is_complete && status == "completed" && result.ok && result.is_complete;
                        if verified {
                            self.devices.completed(&run_id, &result);
                            if circuit || control {
                                self.job_runner.retain_verified_record(&run_id);
                            }
                            if circuit {
                                self.verified_circuit = Some(out_dir.clone());
                            } else {
                                self.verified_circuit = None;
                            }
                        }
                        if result.ok
                            && (verified || (!circuit && (!control || status != "completed")))
                        {
                            self.apply_run_result(host, report, &out_dir, result)?;
                        }
                    }
                    if control && !verified && status == "completed" {
                        status = "failed".into();
                        is_complete = false;
                        error = "控制运行记录未通过完整性检查，无法发布为成功结果。".into();
                    }
                    if circuit && !verified {
                        if status == "completed" {
                            status = "failed".into();
                            is_complete = false;
                            error = "电路运行记录未通过完整性检查，无法发布为成功结果。".into();
                        }
                        // 预览已占用波形窗口时，仅恢复同一工程最近一次完整且仍可校验的记录。
                        if self.run_id.as_deref() == Some(&run_id)
                            && let Some(path) = self.verified_circuit.clone()
                        {
                            let old = load_run_directory(&path);
                            if old.ok && old.is_complete {
                                self.apply_run_result(host, report, &path, old)?;
                            }
                        }
                    }
                    self.job_runner.clear_if_finished(&run_id);
                    let diags = if error.is_empty() {
                        Vec::new()
                    } else {
                        vec![payload::diag_item(
                            "error",
                            &format!("run.{status}"),
                            &error,
                            "",
                        )]
                    };
                    host.send(
                        "job.status",
                        payload::job_status(
                            &run_id,
                            &status,
                            s,
                            d,
                            time_s,
                            None,
                            &frozen_revision,
                            is_complete,
                            Some(&out_dir),
                            &diags,
                        ),
                    )?;
                }
                JobEvent::CBlockBuildUpdate {
                    profile,
                    toolchain,
                    cache_key,
                    dll_path,
                    symbol_path,
                    has_debug_symbols,
                    worker_pid,
                    ..
                } => {
                    host.send(
                        "cblock.buildResult",
                        payload::cblock_build_result(
                            true,
                            &profile,
                            &toolchain,
                            Some(&cache_key),
                            dll_path.as_deref(),
                            symbol_path.as_deref(),
                            has_debug_symbols,
                            worker_pid,
                            &[],
                        ),
                    )?;
                }
                JobEvent::CBlockRunning {
                    run_id,
                    out_dir,
                    s,
                    d,
                    time_s,
                    frozen_revision,
                    worker_pid,
                    symbol_path,
                } => {
                    let mut st = payload::job_status(
                        &run_id,
                        "running",
                        s,
                        d,
                        time_s,
                        None,
                        &frozen_revision,
                        false,
                        Some(&out_dir),
                        &[],
                    );
                    if let Some(pid) = worker_pid {
                        st["workerPid"] = json!(pid);
                    }
                    if let Some(sym) = symbol_path {
                        st["symbolPath"] = json!(sym);
                    }
                    host.send("job.status", st)?;
                }
                JobEvent::CBlockPaused {
                    run_id,
                    out_dir,
                    s,
                    d,
                    time_s,
                    frozen_revision,
                    worker_pid,
                    symbol_path,
                    dataset,
                } => {
                    if let Some(ds) = dataset {
                        self.apply_cblock_dataset(
                            host, report, &out_dir, &run_id, "paused", s, d, false, ds,
                        )?;
                    }
                    let mut st = payload::job_status(
                        &run_id,
                        "paused",
                        s,
                        d,
                        time_s,
                        Some(s),
                        &frozen_revision,
                        false,
                        Some(&out_dir),
                        &[],
                    );
                    if let Some(pid) = worker_pid {
                        st["workerPid"] = json!(pid);
                    }
                    if let Some(sym) = symbol_path {
                        st["symbolPath"] = json!(sym);
                    }
                    host.send("job.status", st)?;
                }
                JobEvent::CBlockTerminal {
                    run_id,
                    out_dir,
                    status,
                    s,
                    d,
                    time_s,
                    frozen_revision,
                    is_complete,
                    error,
                    worker_pid,
                    symbol_path,
                    dataset,
                } => {
                    if let Some(ds) = dataset {
                        self.apply_cblock_dataset(
                            host,
                            report,
                            &out_dir,
                            &run_id,
                            &status,
                            s,
                            d,
                            is_complete,
                            ds,
                        )?;
                    }
                    self.job_runner.clear_if_finished(&run_id);
                    let diags = if error.is_empty() {
                        Vec::new()
                    } else {
                        vec![payload::diag_item(
                            "error",
                            &format!("run.{status}"),
                            &error,
                            "",
                        )]
                    };
                    let mut st = payload::job_status(
                        &run_id,
                        &status,
                        s,
                        d,
                        time_s,
                        None,
                        &frozen_revision,
                        is_complete,
                        Some(&out_dir),
                        &diags,
                    );
                    if let Some(pid) = worker_pid {
                        st["workerPid"] = json!(pid);
                    }
                    if let Some(sym) = symbol_path {
                        st["symbolPath"] = json!(sym);
                    }
                    host.send("job.status", st)?;
                }
            }
        }
        while let Some(bev) = self.a4_state.batch_coordinator.try_recv_event() {
            match bev {
                BatchEvent::Progress(val) => {
                    host.send("batch.updated", val)?;
                }
                BatchEvent::Terminal { summary, .. } => {
                    if let Ok(parsed) = serde_json::from_value::<BatchSummary>(summary.clone()) {
                        self.a4_state.last_batch_summary = Some(parsed);
                    }
                    host.send("batch.updated", summary)?;
                }
            }
        }
        Ok(())
    }

    /// 通道样本只追加一次。包括暂时关闭的示波器在内，各窗口从同一缓存按各自视图取数。
    fn append_preview(&mut self, batch: job_runner::WaveformBatch) -> Option<Value> {
        let job_runner::WaveformBatch {
            out_dir,
            engine,
            previous,
            s,
            d,
            mut dataset,
        } = batch;
        let run_id = dataset.fixture_id.clone();
        let native = engine == "cblock-runner/1";
        if previous == 0 {
            self.last_view = None;
            self.run_id = Some(run_id.clone());
            self.cache.configure(&dataset.timescale, &[]);
            self.dataset = Some(WaveformDataset {
                fixture_id: run_id.clone(),
                timescale: dataset.timescale.clone(),
                ..Default::default()
            });
        } else if self.run_id.as_ref() != Some(&run_id)
            || self.status["verifiedPrefixD"] != previous
        {
            // 切换工程、重跑或缺少前一批时，不能把不同前缀拼成同一次运行。
            return None;
        }
        let current = self.dataset.as_mut()?;
        let offset = current.events.len();
        if native {
            for event in &mut dataset.events {
                event.key.priority += offset as u32;
                event.key.sequence += offset as u64;
            }
            if !dataset.events.is_empty() {
                current.timescale = dataset.timescale;
            }
        }
        current.events.append(&mut dataset.events);
        for (i, mut series) in dataset.signals.into_iter().enumerate() {
            // 不同原生实例的输出可能在不同拍首次出现，统一按稳定标识追加。
            let index = if current
                .signals
                .get(i)
                .is_some_and(|old| old.descriptor.id == series.descriptor.id)
            {
                Some(i)
            } else {
                current
                    .signals
                    .iter()
                    .position(|old| old.descriptor.id == series.descriptor.id)
            };
            if let Some(index) = index {
                self.cache.append_samples(index, &series.samples);
                current.signals[index].samples.append(&mut series.samples);
            } else {
                self.cache.ingest_signal(&series);
                current.signals.push(series);
            }
        }
        let data = json!({
            "runId":run_id, "sourcePath":out_dir, "engine":engine, "status":"running",
            "format": if native { "ddea.cblock-debug/1" } else { "ddea.p2/1" },
            "isComplete":false,"inferredCrash":false,"simulated":false,
            "hasWaveforms":!current.signals.is_empty(), "verifiedPrefixD":d,
            "lastCommitS":s,"hasGap":false,"hasPartialTail":false,"diagnostics":[],
            "eventOffset":offset
        });
        self.set_status(&data);
        Some(data)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_cblock_dataset(
        &mut self,
        host: &mut Host,
        report: &mut Report,
        out_dir: &Path,
        run_id: &str,
        status: &str,
        s: u64,
        d: u64,
        is_complete: bool,
        ds: WaveformDataset,
    ) -> Result<()> {
        self.detach(host)?;
        if self.run_id.as_deref() != Some(run_id) {
            self.last_view = None;
            report.buffer_bytes = 0;
        }
        let has_waveforms = !ds.signals.is_empty();
        let mut data = json!({
            "runId": run_id,
            "format": "ddea.cblock-debug/1",
            "engine": "cblock-runner/1",
            "sourcePath": out_dir,
            "status": status,
            "isComplete": is_complete,
            "inferredCrash": false,
            "simulated": false,
            "hasWaveforms": has_waveforms,
            "verifiedPrefixD": d,
            "hasGap": false,
            "hasPartialTail": false,
            "diagnostics": [],
            "lastCommitS": s,
        });
        if let Some(win) = default_statistical_window(&ds)
            && let Ok(sig_metrics) = compute_dataset_metrics(&ds, &win)
        {
            data["metrics"] = json!({ "signals": sig_metrics });
        }
        self.cache.ingest_dataset(&ds);
        self.dataset = Some(ds);
        self.run_id = Some(run_id.to_owned());
        self.set_status(&data);
        self.send_run(host, data)?;
        if has_waveforms && host.supports_shared() {
            self.envelope(host, report)?;
        }
        Ok(())
    }

    fn apply_run_result(
        &mut self,
        host: &mut Host,
        report: &mut Report,
        out_dir: &Path,
        result: RunDirectoryResult,
    ) -> Result<()> {
        self.detach(host)?;
        if self.run_id.as_deref() != Some(result.manifest.run_id.as_str()) {
            self.last_view = None;
            report.buffer_bytes = 0;
        }
        let has_waveforms = result.has_waveforms;
        let data = payload::run(out_dir, &result);
        self.cache.ingest_dataset(&result.dataset);
        self.dataset = Some(result.dataset);
        self.run_id = Some(result.manifest.run_id);
        self.set_status(&data);
        self.send_run(host, data)?;
        if has_waveforms && host.supports_shared() {
            self.envelope(host, report)?;
        }
        Ok(())
    }

    fn open_project_path(
        &mut self,
        host: &mut Host,
        config: &Launch,
        report: &mut Report,
        path: &Path,
    ) -> Result<bool> {
        report.stage = "loading_project";
        let (loaded, trust_status, doc_null) = if self.job_runner.is_active()
            || self.a4_state.batch_coordinator.is_active()
            || self.devices.is_active()
        {
            self.project_ops.failed_open(
                path,
                json!([payload::diag_item(
                    "error",
                    "project.busy",
                    "请先完成或停止仿真、器件求解与批量任务，再切换工程。",
                    "",
                )]),
            )
        } else {
            let opened = self.project_ops.open_path(path);
            if !opened.2 {
                self.reviews.cancel(None);
                self.sweeps.cancel(None);
                self.verified_circuit = None;
                self.devices.reset_source();
            }
            opened
        };
        host.send("project.loaded", loaded.clone())?;
        host.send("trust.status", trust_status)?;
        if doc_null && config.smoke && self.project_ops.current_document.is_none() {
            let message = loaded["diagnostics"][0]["message"]
                .as_str()
                .unwrap_or("工程加载失败");
            report.stage = "project_error";
            report.finish(2, message);
            report.details["diagnostics"] = loaded["diagnostics"].clone();
            return Ok(true);
        }
        report.stage = "waiting_a3_rendered";
        Ok(false)
    }

    fn open_peer(
        &self,
        host: &mut Host,
        config: &Launch,
        target_path: &str,
        target_kind: &str,
    ) -> Result<()> {
        // 只回传已确认的关联路径。工作台负责未保存编辑检查和返回导航，
        // 通过 project.openPath 在当前窗口打开，不启动第二个宿主进程。
        let peer = self.project_ops.resolve_peer(target_path, target_kind);
        if config.peer_unavailable {
            return host.send(
                "editor.peerUnavailable",
                json!({
                    "targetPath": target_path,
                    "targetKind": target_kind,
                    "reason": "工作台的关联组件导航已禁用（--peer-unavailable）",
                    "targetSummary": peer.map(|(_, summary)| summary).unwrap_or_else(|_| target_path.to_owned()),
                }),
            );
        }
        match peer {
            Ok((resolved, _)) => host.send(
                "editor.peerOpened",
                json!({
                    "targetPath": resolved,
                    "targetKind": target_kind,
                }),
            ),
            Err(e) => host.send(
                "editor.peerUnavailable",
                json!({
                    "targetPath": target_path,
                    "targetKind": target_kind,
                    "reason": e.to_string(),
                    "targetSummary": target_path,
                }),
            ),
        }
    }

    pub fn handle(
        &mut self,
        host: &mut Host,
        config: &Launch,
        report: &mut Report,
        text: &str,
    ) -> Result<bool> {
        let mut msg: Value = match serde_json::from_str(text) {
            Ok(msg) => msg,
            Err(e) => {
                return LoadError::new(false, "ipc", "ipc.parse_error", &e.to_string())
                    .send(host, config, report);
            }
        };
        if !msg.is_object() {
            return LoadError::new(
                false,
                "ipc",
                "ipc.invalid_envelope",
                "IPC 消息必须是 JSON 对象",
            )
            .send(host, config, report);
        }
        if msg.get("protocolVersion").is_some_and(|v| v != "1.0") {
            return LoadError::new(
                false,
                "ipc",
                "ipc.version_mismatch",
                "protocolVersion 必须为 1.0",
            )
            .send(host, config, report);
        }
        if let Some(kind) = msg["type"].as_str().map(str::to_owned)
            && let Some(payload) = msg.get_mut("payload")
        {
            self.project_ops.restore_editor_numbers(&kind, payload);
        }
        let p = &msg["payload"];
        let kind = msg["type"].as_str().unwrap_or_default();
        if self.devices.is_active()
            && matches!(
                kind,
                "job.run" | "batch.run" | "cblock.compile" | "cblock.debugRun"
            )
        {
            let diags = [payload::diag_item(
                "error",
                "job.already_running",
                "请先完成或取消器件求解",
                "",
            )];
            match kind {
                "job.run" => host.send("job.status", payload::job_status(
                    &uuid::Uuid::new_v4().simple().to_string(), "failed", 0, 0, 0., None,
                    &p["frozenRevision"], false, None, &diags,
                ))?,
                "batch.run" => host.send("batch.updated", json!({
                    "totalCases":0,"completedCount":0,"failedCount":0,"cancelledCount":0,
                    "notExecutedCount":0,"allPassed":false,"medianElapsedMs":0,"p95ElapsedMs":0,
                    "maxPeakMemoryBytes":0,"totalOutputBytes":0,"running":false,"cases":[],"diagnostics":diags,
                }))?,
                _ => host.send("cblock.buildResult", payload::cblock_build_result(
                    false, "debug", "auto", None, None, None, false, None, &diags,
                ))?,
            }
            return Ok(false);
        }
        let input = match kind {
            "ui.ready" => {
                report.stage = "ui_ready";
                if let Some(input) = Input::target(config) {
                    input
                } else if let Some(project_path) = &config.project {
                    return self.open_project_path(host, config, report, project_path);
                } else {
                    report.stage = "waiting_a3_rendered";
                    return Ok(false);
                }
            }
            "pcb.request.v1" => {
                let notify = self.job_runner.notifier(Some(host.hwnd()));
                self.pcb.request(host, config, p, notify)?;
                return Ok(false);
            }
            "project.openDialog" => {
                if config.smoke {
                    return LoadError::new(
                        false,
                        kind,
                        "dialog.suppressed",
                        "冒烟模式下已抑制弹窗对话框",
                    )
                    .send(host, config, report);
                }
                let Some(path) = host.pick_project() else {
                    return Ok(false);
                };
                return self.open_project_path(host, config, report, &path);
            }
            "project.openPath" => {
                let Some(path) = field(p, "path") else {
                    return LoadError::new(false, kind, "field.required", "缺少 path 字段")
                        .send(host, config, report);
                };
                return self.open_project_path(host, config, report, Path::new(path));
            }
            "circuit.compile.v1" => {
                self.sweeps.cancel(None);
                self.reviews.submit(&mut self.project_ops, p);
                self.reviews.start(
                    &self.project_ops,
                    self.job_runner.notifier(Some(host.hwnd())),
                )?;
                return Ok(false);
            }
            "circuit.sweep.v1" => {
                self.sweeps.submit(p);
                self.sweeps.start(
                    &self.project_ops,
                    self.job_runner.notifier(Some(host.hwnd())),
                )?;
                return Ok(false);
            }
            "circuit.sweepCancel.v1" => {
                if let Some(id) = field(p, "requestId") {
                    self.sweeps.cancel(Some(id));
                }
                return Ok(false);
            }
            "circuit.cancel.v1" => {
                if let Some(id) = field(p, "requestId") {
                    self.reviews.cancel(Some(id));
                }
                return Ok(false);
            }
            "circuit.step.v1" => {
                if let Some(id) = field(p, "runId") {
                    self.job_runner.step_circuit(id);
                }
                return Ok(false);
            }
            "control.step.v1" => {
                if let Some(id) = field(p, "runId") {
                    self.job_runner.step_control(id);
                }
                return Ok(false);
            }
            "project.upgrade.v1" => {
                let busy = self.job_runner.is_active()
                    || self.devices.is_active()
                    || self.a4_state.batch_coordinator.is_active();
                let mut reply = upgrade::request(&self.project_ops, p, busy)
                    .unwrap_or_else(|error| json!({"error":format!("{error:#}")}));
                reply["requestId"] = p["requestId"].clone();
                if let Some(path) = reply["path"].as_str() {
                    self.open_project_path(host, config, report, Path::new(path))?;
                }
                host.send("project.upgraded.v1", reply)?;
                return Ok(false);
            }
            "control.saveAs.v1" | "control.exportTemplate.v1" => {
                let template = kind == "control.exportTemplate.v1";
                let busy = self.job_runner.is_active()
                    || self.devices.is_active()
                    || self.a4_state.batch_coordinator.is_active();
                let mut reply = json!({"requestId":p["requestId"]});
                match control::save_as(p, busy, template, || {
                    if config.smoke {
                        circuit::smoke_file(
                            config.project.as_deref(),
                            std::env::var("DDEA_SMOKE_SAVE_CONTROL").ok().as_deref(),
                            ".ddea",
                        )
                    } else {
                        host.pick_new_control(template)
                    }
                }) {
                    Ok(Some(path)) => {
                        reply["path"] = json!(path);
                        if !template {
                            self.open_project_path(host, config, report, &path)?;
                        }
                    }
                    Ok(None) => reply["cancelled"] = json!(true),
                    Err(error) => reply["error"] = json!(error.to_string()),
                }
                host.send(
                    if template {
                        "control.templateExported.v1"
                    } else {
                        "control.saved.v1"
                    },
                    reply,
                )?;
                return Ok(false);
            }
            "circuit.saveAs.v1" | "circuit.exportTemplate.v1" => {
                let busy = self.job_runner.is_active()
                    || self.devices.is_active()
                    || self.a4_state.batch_coordinator.is_active();
                let mut reply = json!({"requestId":p["requestId"]});
                let template = kind == "circuit.exportTemplate.v1";
                match circuit::save_as(&self.project_ops, p, template, busy, || {
                    if config.smoke {
                        let key = if template {
                            "DDEA_SMOKE_SAVE_TEMPLATE"
                        } else {
                            "DDEA_SMOKE_SAVE_CIRCUIT"
                        };
                        circuit::smoke_target(
                            config.project.as_deref(),
                            std::env::var(key).ok().as_deref(),
                        )
                    } else {
                        host.pick_new_circuit(template)
                    }
                }) {
                    Ok(Some(path)) => {
                        reply["path"] = json!(path);
                        if !template {
                            self.open_project_path(host, config, report, &path)?;
                        }
                    }
                    Ok(None) => reply["cancelled"] = json!(true),
                    Err(error) => reply["error"] = json!(error.to_string()),
                }
                host.send(
                    if template {
                        "circuit.templateExported.v1"
                    } else {
                        "circuit.saved.v1"
                    },
                    reply,
                )?;
                return Ok(false);
            }
            "editorDraft.save.v1" | "editorDraft.open.v1" => {
                let mut reply = serde_json::Map::new();
                reply.insert(
                    "requestId".into(),
                    json!(p["requestId"].as_str().unwrap_or_default()),
                );
                let busy = self.job_runner.is_active()
                    || self.devices.is_active()
                    || self.a4_state.batch_coordinator.is_active();
                let save = kind == "editorDraft.save.v1";
                let result = editor_draft::request(
                    &mut self.project_ops,
                    p,
                    save,
                    config.smoke,
                    busy,
                    || host.pick_editor_draft(save),
                );
                match result {
                    Ok(Some(data)) => {
                        if !save {
                            self.devices.revoke();
                            host.send("trust.status", self.project_ops.trust.to_status_payload())?;
                        }
                        reply.extend(data);
                    }
                    Ok(None) => {
                        reply.insert("cancelled".into(), json!(true));
                    }
                    Err(e) => {
                        reply.insert("error".into(), json!(e.to_string()));
                    }
                }
                host.send("editorDraft.result.v1", Value::Object(reply))?;
                return Ok(false);
            }
            "project.save" => {
                let path = field(p, "path").map(Path::new);
                let view_only = p["viewOnly"].as_bool().unwrap_or(false);
                let Some(doc) = p.get("document").filter(|v| v.is_object()) else {
                    return LoadError::new(false, kind, "field.required", "缺少 document 字段")
                        .send(host, config, report);
                };
                match self.project_ops.save(path, doc, view_only) {
                    Ok((saved, trust_upd)) => {
                        host.send("project.saved", saved)?;
                        if let Some(t) = trust_upd {
                            self.devices.revoke();
                            host.send("trust.status", t)?;
                        }
                    }
                    Err(e) => {
                        return LoadError::new(
                            false,
                            "project.save",
                            "project.save_error",
                            &format!("{e:#}"),
                        )
                        .send(host, config, report);
                    }
                }
                return Ok(false);
            }
            "project.validateTree" => {
                let path = field(p, "path").map(Path::new);
                let Some(doc) = p.get("document").filter(|v| v.is_object()) else {
                    return LoadError::new(false, kind, "field.required", "缺少 document 字段")
                        .send(host, config, report);
                };
                let (mut validated, trust_upd) = if p["controlPreview"] == true {
                    (self.project_ops.control_preview(path, doc), None)
                } else {
                    self.project_ops.validate_tree(path, doc)
                };
                if let Some(id) = p["requestId"].as_str() {
                    validated["requestId"] = id.into();
                }
                host.send("project.treeValidated", validated)?;
                if let Some(t) = trust_upd {
                    self.devices.revoke();
                    host.send("trust.status", t)?;
                }
                return Ok(false);
            }
            "project.checkExternalDiff" => {
                let path = field(p, "path").map(Path::new);
                let doc = p.get("document").filter(|v| v.is_object());
                let (diff, _, trust_upd) = self.project_ops.check_external_diff(path, doc);
                host.send("project.externalDiff", diff)?;
                if let Some(t) = trust_upd {
                    self.devices.revoke();
                    host.send("trust.status", t)?;
                }
                return Ok(false);
            }
            "cblock.generateHeader" => {
                host.send(
                    "cblock.headerGenerated",
                    project_ops::handle_generate_cblock_header(p),
                )?;
                return Ok(false);
            }
            "cblock.importHeader" => {
                let header_text = if let Some(text) = p.get("headerText").and_then(Value::as_str) {
                    text.to_owned()
                } else if config.smoke {
                    host.send(
                        "cblock.headerDiff",
                        json!({
                            "diff": null,
                            "diagnostics": [payload::diag_item(
                                "error",
                                "dialog.suppressed",
                                "冒烟模式下已抑制头文件选择对话框",
                                "",
                            )],
                        }),
                    )?;
                    return Ok(false);
                } else if let Some(path) = host.pick_header_file() {
                    match fs::read_to_string(&path) {
                        Ok(text) => text,
                        Err(e) => {
                            host.send(
                                "cblock.headerDiff",
                                json!({
                                    "diff": null,
                                    "diagnostics": [payload::diag_item(
                                        "error",
                                        "cblock.read_error",
                                        &e.to_string(),
                                        "",
                                    )],
                                }),
                            )?;
                            return Ok(false);
                        }
                    }
                } else {
                    return Ok(false);
                };
                host.send(
                    "cblock.headerDiff",
                    project_ops::handle_import_cblock_header(p, &header_text),
                )?;
                return Ok(false);
            }
            "tuning.analyze" => {
                host.send("tuning.result", project_ops::handle_tuning_analyze(p))?;
                return Ok(false);
            }
            "trust.grant" => {
                let scope = p["scope"].as_str().unwrap_or("native");
                let status = self.project_ops.grant_trust(scope);
                if !self.project_ops.trust.granted {
                    self.devices.revoke();
                }
                host.send("trust.status", status)?;
                return Ok(false);
            }
            "trust.revoke" => {
                self.devices.revoke();
                let status = self.project_ops.revoke_trust();
                host.send("trust.status", status)?;
                return Ok(false);
            }
            "job.run" => {
                let outcome =
                    self.job_runner
                        .start_job(&mut self.project_ops, Some(host.hwnd()), p);
                if outcome.initial_job_status["status"] == "accepted" {
                    let origin = (p["frozenDocument"]["experiment"]["workload"]["kind"]
                        == "circuit-l1")
                        .then(|| {
                            (
                                field(p, "sourcePath").map(PathBuf::from),
                                field(&p["frozenDocument"], "projectId")
                                    .unwrap_or_default()
                                    .to_owned(),
                            )
                        });
                    if self.circuit_origin != origin {
                        self.verified_circuit = None;
                        self.circuit_origin = origin;
                    }
                }
                self.devices
                    .track(&self.project_ops, p, &outcome.initial_job_status);
                if let Some(diff) = outcome.external_diff {
                    host.send("project.externalDiff", diff)?;
                }
                if let Some(trust) = outcome.trust_update {
                    host.send("trust.status", trust)?;
                }
                host.send("job.status", outcome.initial_job_status)?;
                return Ok(false);
            }
            "job.pause" => {
                let run_id = p["runId"].as_str().unwrap_or_default();
                let _ = self.job_runner.pause(run_id);
                return Ok(false);
            }
            "job.resume" => {
                let run_id = p["runId"].as_str().unwrap_or_default();
                let _ = self.job_runner.resume(run_id);
                return Ok(false);
            }
            "job.cancel" => {
                let run_id = p["runId"].as_str().unwrap_or_default();
                let force = p["force"].as_bool().unwrap_or(false);
                let _ = self.job_runner.cancel(run_id, force);
                return Ok(false);
            }
            "editor.openPeer" => {
                let target_path = p["targetPath"].as_str().unwrap_or_default();
                let target_kind = p["targetKind"].as_str().unwrap_or_default();
                self.open_peer(host, config, target_path, target_kind)?;
                return Ok(false);
            }
            "model.previewDiff" => {
                host.send(
                    "model.diffResult",
                    a4_ops::handle_model_preview_diff(&self.project_ops, p),
                )?;
                return Ok(false);
            }
            "l2.solve" => {
                self.on_window_activate(host)?;
                let busy =
                    self.job_runner.is_active() || self.a4_state.batch_coordinator.is_active();
                if let Some(result) = self.devices.start(
                    &self.project_ops,
                    p,
                    busy,
                    self.job_runner.notifier(Some(host.hwnd())),
                ) {
                    host.send("l2.result", result)?;
                }
                return Ok(false);
            }
            "l2.cancel" => {
                if let Some(id) = p["requestId"].as_str() {
                    self.devices.cancel(id);
                }
                return Ok(false);
            }
            "l2.previewShortWindow" => {
                host.send(
                    "l2.shortWindowPreview",
                    a4_ops::handle_l2_preview_short_window(self.dataset.as_ref(), p),
                )?;
                return Ok(false);
            }
            "l2.runShortWindow" => {
                host.send(
                    "l2.result",
                    a4_ops::handle_l2_run_short_window(self.dataset.as_ref(), &self.project_ops, p),
                )?;
                return Ok(false);
            }
            "l2.loadDoublePulse" => {
                host.send(
                    "l2.result",
                    a4_ops::handle_l2_load_double_pulse(&self.project_ops, config, p),
                )?;
                return Ok(false);
            }
            "sweep.importCurve" => {
                let mut payload_owned = p.clone();
                let has_input = field(p, "path").is_some()
                    || p.get("contentText")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                if !has_input {
                    if config.smoke {
                        host.send(
                            "sweep.curveImported",
                            json!({
                                "diagnostics": [payload::diag_item(
                                    "error",
                                    "dialog.suppressed",
                                    "冒烟模式下已抑制扫频文件选择对话框",
                                    "",
                                )],
                            }),
                        )?;
                        return Ok(false);
                    }
                    let Some(picked) = host.pick_sweep_file() else {
                        return Ok(false);
                    };
                    payload_owned["path"] = json!(picked);
                }
                host.send(
                    "sweep.curveImported",
                    a4_ops::handle_sweep_import_curve(&self.project_ops, &payload_owned),
                )?;
                return Ok(false);
            }
            "sweep.analyzeOverlay" => {
                host.send(
                    "sweep.overlayResult",
                    a4_ops::handle_sweep_analyze_overlay(&mut self.a4_state, p),
                )?;
                return Ok(false);
            }
            "batch.load" => {
                let path = if let Some(raw) = field(p, "path") {
                    let cand = Path::new(raw);
                    if cand.is_absolute() {
                        cand.to_path_buf()
                    } else if let Some(dir) = a4_ops::project_dir_from_ops(&self.project_ops, None)
                        && dir.join(cand).is_file()
                    {
                        dir.join(cand)
                    } else {
                        cand.to_path_buf()
                    }
                } else if config.smoke {
                    host.send(
                        "batch.updated",
                        json!({
                            "totalCases": 0,
                            "completedCount": 0,
                            "failedCount": 0,
                            "cancelledCount": 0,
                            "notExecutedCount": 0,
                            "allPassed": false,
                            "medianElapsedMs": 0,
                            "p95ElapsedMs": 0,
                            "maxPeakMemoryBytes": 0,
                            "totalOutputBytes": 0,
                            "running": false,
                            "cases": [],
                            "diagnostics": [payload::diag_item(
                                "error",
                                "dialog.suppressed",
                                "冒烟模式下已抑制批量文件选择对话框",
                                "",
                            )],
                        }),
                    )?;
                    return Ok(false);
                } else if let Some(picked) = host.pick_batch_file() {
                    picked
                } else {
                    return Ok(false);
                };
                let res = a4_ops::handle_batch_load(&mut self.a4_state, &path);
                host.send("batch.updated", res)?;
                return Ok(false);
            }
            "batch.run" => {
                let spec_val = if p.get("spec").is_some() {
                    &p["spec"]
                } else {
                    p
                };
                let suite: BatchSuiteSpec = match serde_json::from_value(spec_val.clone()) {
                    Ok(s) => s,
                    Err(e) => {
                        host.send(
                            "batch.updated",
                            json!({
                                "totalCases": 0,
                                "completedCount": 0,
                                "failedCount": 0,
                                "cancelledCount": 0,
                                "notExecutedCount": 0,
                                "allPassed": false,
                                "medianElapsedMs": 0,
                                "p95ElapsedMs": 0,
                                "maxPeakMemoryBytes": 0,
                                "totalOutputBytes": 0,
                                "running": false,
                                "cases": [],
                                "diagnostics": [payload::diag_item(
                                    "error",
                                    "batch.invalid_spec",
                                    &e.to_string(),
                                    "/spec",
                                )],
                            }),
                        )?;
                        return Ok(false);
                    }
                };
                let base_dir = a4_ops::project_dir_from_ops(&self.project_ops, None)
                    .unwrap_or_else(|| {
                        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                    });
                match self.a4_state.batch_coordinator.start_batch(
                    base_dir,
                    suite,
                    Some(host.hwnd()),
                ) {
                    Ok(initial) => host.send("batch.updated", initial)?,
                    Err(err_val) => host.send("batch.updated", err_val)?,
                }
                return Ok(false);
            }
            "batch.cancel" => {
                let batch_id = p["batchId"].as_str().unwrap_or_default();
                let _ = self.a4_state.batch_coordinator.cancel_batch(batch_id);
                return Ok(false);
            }
            "report.exportComparison" => {
                let fmt = p["format"].as_str().unwrap_or("json");
                let out_path = if let Some(raw) = field(p, "outputPath") {
                    PathBuf::from(raw)
                } else if config.smoke {
                    host.send(
                        "report.error",
                        json!({
                            "code": "report.modal_suppressed",
                            "message": "冒烟模式下必须显式提供 outputPath",
                        }),
                    )?;
                    return Ok(false);
                } else {
                    let dialog_fmt = match fmt {
                        "markdown" | "md" => "markdown",
                        "html" => "html",
                        _ => "report_json",
                    };
                    let Some(picked) = host.pick_file(Some(dialog_fmt)) else {
                        host.send(
                            "report.error",
                            json!({
                                "code": "report.cancelled",
                                "message": "已取消报告导出",
                            }),
                        )?;
                        return Ok(false);
                    };
                    picked
                };
                match a4_ops::handle_report_export(&self.a4_state, p, &out_path) {
                    Ok(exported) => host.send("report.exported", exported)?,
                    Err(err_val) => host.send("report.error", err_val)?,
                }
                return Ok(false);
            }
            "cblock.compile" => {
                let (build_res, trust_upd) =
                    a4_ops::handle_cblock_compile(&mut self.project_ops, p);
                if let Some(t) = trust_upd {
                    host.send("trust.status", t)?;
                }
                host.send("cblock.buildResult", build_res)?;
                return Ok(false);
            }
            "cblock.debugRun" => {
                let component_id = p["componentId"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("CBlock")
                    .to_owned();
                let cfg: CBlockBuildConfig = match serde_json::from_value(p["config"].clone()) {
                    Ok(c) => c,
                    Err(e) => {
                        let diags = vec![payload::diag_item(
                            "error",
                            "cblock.invalid_config",
                            &e.to_string(),
                            "/config",
                        )];
                        host.send(
                            "cblock.buildResult",
                            payload::cblock_build_result(
                                false, "debug", "auto", None, None, None, false, None, &diags,
                            ),
                        )?;
                        return Ok(false);
                    }
                };
                let source_path = field(p, "sourcePath").map(PathBuf::from);
                let doc = p
                    .get("document")
                    .filter(|v| v.is_object())
                    .cloned()
                    .or_else(|| self.project_ops.root_document.clone())
                    .or_else(|| self.project_ops.current_document.clone())
                    .unwrap_or(Value::Null);
                let samples: Vec<f64> = p["samples"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(Value::as_f64).collect())
                    .unwrap_or_default();
                let breakpoints = parse_breakpoints(&p["breakpoints"]);
                let pause_for_debugger = p["pauseForDebugger"].as_bool().unwrap_or(false);
                let frozen_revision = p["frozenRevision"].clone();

                let outcome = self.job_runner.start_cblock_job(
                    &mut self.project_ops,
                    Some(host.hwnd()),
                    CBlockJobRequest {
                        source_path,
                        document: doc,
                        component_id,
                        config: cfg,
                        samples,
                        vectors: p.get("vectors").cloned(),
                        breakpoints,
                        pause_for_debugger,
                        frozen_revision,
                    },
                );
                if let Some(t) = outcome.trust_update {
                    host.send("trust.status", t)?;
                }
                host.send("cblock.buildResult", outcome.build_result)?;
                host.send("job.status", outcome.initial_job_status)?;
                return Ok(false);
            }
            "a3.rendered" => {
                if !config.smoke || Input::target(config).is_some() {
                    return Ok(false);
                }
                report.stage = "a3.rendered";
                report.details = payload::a3_render_details(p);
                report.finish(0, "冒烟验证通过");
                return Ok(true);
            }
            "fixture.loadBuiltin" => {
                let Some(id) = field(p, "fixtureId") else {
                    return LoadError::new(false, kind, "field.required", "缺少 fixtureId 字段")
                        .send(host, config, report);
                };
                let Some(path) = config.builtin(id) else {
                    return LoadError::new(false, id, "fixture.not_found", "未找到指定的内置夹具")
                        .send(host, config, report);
                };
                Input::Fixture(path)
            }
            "fixture.openDialog" | "run.openDir" => {
                let run = kind == "run.openDir";
                if config.smoke {
                    return LoadError::new(
                        run,
                        kind,
                        "dialog.suppressed",
                        "冒烟模式下已抑制弹窗对话框",
                    )
                    .send(host, config, report);
                }
                let Some(path) = (if run {
                    host.pick_folder()
                } else {
                    host.pick_file(None)
                }) else {
                    return Ok(false);
                };
                if run {
                    Input::Run(path)
                } else {
                    Input::Fixture(path)
                }
            }
            "run.loadPath" => {
                let Some(path) = field(p, "path") else {
                    return LoadError::new(true, kind, "field.required", "缺少 path 字段")
                        .send(host, config, report);
                };
                Input::Run(path.into())
            }
            "shm.attach" => {
                let Some(name) = field(p, "mappingName") else {
                    return LoadError::new(true, kind, "field.required", "缺少 mappingName 字段")
                        .send(host, config, report);
                };
                let ms = p["pollIntervalMs"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| n > 0)
                    .unwrap_or(50);
                Input::Shm(name.into(), ms)
            }
            "shm.detach" => {
                if self.consumer.is_attached() {
                    self.detach(host)?;
                    host.send(
                        "shm.status",
                        payload::shm(&ShmStatusSnapshot::default(), &[]),
                    )?;
                }
                return Ok(false);
            }
            "scope.requestEnvelope" => {
                if p["runId"]
                    .as_str()
                    .is_some_and(|id| Some(id) != self.run_id.as_deref())
                {
                    return Ok(false);
                }
                let view = payload::view(p, self.cache.time_bounds());
                // 单台示波器的视图只作用于本次请求，不覆盖全局或另一台的时间窗。
                if !p["scopeId"].is_string() {
                    self.last_view = Some(view);
                }
                self.send_envelope(host, report, view, p)?;
                return Ok(false);
            }
            "export.raw" => {
                self.export(host, config, p)?;
                return Ok(false);
            }
            "scope.rendered" => {
                // Ignore startup or stale render notifications. Only the canvas
                // acknowledgement for the selected dataset completes a smoke.
                let Some(ds) = &self.dataset else {
                    return Ok(false);
                };
                let expected = self.run_id.as_ref().unwrap_or(&ds.fixture_id);
                let needs_frame =
                    self.run_id.is_some() && host.supports_shared() && !ds.signals.is_empty();
                if !config.smoke
                    || !payload::matches_render(p, expected, needs_frame, report.buffer_bytes)
                {
                    return Ok(false);
                }
                report.stage = "scope.rendered";
                report.details = payload::render_details(p);
                report.finish(0, "冒烟验证通过");
                return Ok(true);
            }
            _ => return Ok(false),
        };
        self.open(host, config, report, input, p.get("study"))
    }

    fn open(
        &mut self,
        host: &mut Host,
        config: &Launch,
        report: &mut Report,
        input: Input,
        expected_study: Option<&Value>,
    ) -> Result<bool> {
        self.detach(host)?;
        self.last_view = None;
        report.buffer_bytes = 0;
        match input {
            Input::Fixture(path) if !path.is_dir() => {
                report.stage = "loading_fixture";
                let ds = match load_fixture_or_project(&path) {
                    Ok(ds) => ds,
                    Err(e) => {
                        return LoadError {
                            run: false,
                            source: path.to_string_lossy().into_owned(),
                            diagnostics: json!(e.into_list()),
                        }
                        .send(host, config, report);
                    }
                };
                self.cache.clear();
                self.run_id = None;
                self.status = json!({"verifiedPrefixD":0,"isComplete":true});
                host.send("fixture.loaded", payload::fixture(&path, &ds))?;
                self.dataset = Some(ds);
            }
            Input::Run(path) | Input::Fixture(path) => {
                report.stage = "loading_run_dir";
                match study::open(&path, expected_study) {
                    Ok(Some((data, dataset))) => {
                        self.cache.ingest_dataset(&dataset);
                        self.dataset = Some(dataset);
                        self.run_id = data["runId"].as_str().map(str::to_owned);
                        self.set_status(&data);
                        self.send_run(host, data)?;
                        report.stage = "waiting_scope_rendered";
                        return Ok(false);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        return LoadError::new(
                            true,
                            &path.to_string_lossy(),
                            "study.record_invalid",
                            &format!("无法验证专项运行记录，拒绝加载。{error:#}"),
                        )
                        .send(host, config, report);
                    }
                }
                match job_runner::open_native(&path) {
                    Ok(Some((manifest, ds))) => {
                        self.apply_cblock_dataset(
                            host,
                            report,
                            &path,
                            manifest["runId"].as_str().context("缺少原生运行标识")?,
                            manifest["status"].as_str().context("缺少原生运行状态")?,
                            manifest["S"].as_u64().context("缺少原生提交位置")?,
                            manifest["D"].as_u64().context("缺少原生记录位置")?,
                            manifest["recordComplete"] == true,
                            ds,
                        )?;
                        report.stage = "waiting_scope_rendered";
                        return Ok(false);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        return LoadError::new(
                            true,
                            &path.to_string_lossy(),
                            "cblock.record_invalid",
                            &format!("无法验证运行记录，拒绝加载。{error:#}"),
                        )
                        .send(host, config, report);
                    }
                }
                let result = load_run_directory(&path);
                if !result.ok {
                    return LoadError {
                        run: true,
                        source: path.to_string_lossy().into_owned(),
                        diagnostics: json!(result.diagnostics),
                    }
                    .send(host, config, report);
                }
                let data = payload::run(&path, &result);
                self.cache.ingest_dataset(&result.dataset);
                self.dataset = Some(result.dataset);
                self.run_id = Some(result.manifest.run_id);
                self.set_status(&data);
                self.send_run(host, data)?;
            }
            Input::Shm(name, ms) => {
                report.stage = "attaching_shm";
                if let Err(e) = self.consumer.attach_named(&name) {
                    host.send("shm.status",json!({"connected":false,"mappingName":name,"status":"failed","diagnostics":[e]}))?;
                    return LoadError {
                        run: true,
                        source: name,
                        diagnostics: json!([e]),
                    }
                    .send(host, config, report);
                }
                self.cache
                    .configure(self.consumer.timescale(), self.consumer.signals());
                self.dataset = Some(WaveformDataset {
                    fixture_id: name.clone(),
                    timescale: self.consumer.timescale().clone(),
                    signals: self
                        .consumer
                        .signals()
                        .iter()
                        .map(|d| SignalSeries {
                            descriptor: d.clone(),
                            samples: vec![],
                        })
                        .collect(),
                    ..Default::default()
                });
                self.run_id = Some(name);
                self.read_preview(host, report, true)?;
                host.poll_interval(Some(ms))?;
            }
        }
        report.stage = "waiting_scope_rendered";
        Ok(false)
    }

    fn set_status(&mut self, data: &Value) {
        self.cache.set_run_status(
            data["verifiedPrefixD"].as_u64().unwrap_or(0),
            data["lastCommitS"].as_u64().unwrap_or(0),
            data["isComplete"] == true,
            data["hasGap"] == true,
            data["hasPartialTail"] == true,
        );
        self.status = json!({"status":data["status"],"isComplete":data["isComplete"],"verifiedPrefixD":data["verifiedPrefixD"],
            "lastCommitS":data["lastCommitS"],"hasGap":data["hasGap"],"hasPartialTail":data["hasPartialTail"],
            "previewSkippedFrames":data["previewSkippedFrames"].as_u64().unwrap_or(0)});
    }
    fn send_run(&self, host: &mut Host, mut data: Value) -> Result<()> {
        let ds = self.dataset.as_ref().context("尚未加载运行记录")?;
        let offset = data["eventOffset"].as_u64().unwrap_or(0) as usize;
        data["timescale"] = json!(ds.timescale);
        data["signals"] = Value::Array(payload::signals(ds, host.supports_shared()));
        data["envelopeMode"] = json!(if host.supports_shared() {
            "shared_buffer"
        } else {
            "inline"
        });
        payload::add_bounds(&mut data, &self.cache);
        host.send_serialized(
            "run.loaded",
            payload::RunLoaded {
                data,
                events: &ds.events[offset..],
            },
        )
    }
    fn envelope(&mut self, host: &Host, report: &mut Report) -> Result<()> {
        let view = self
            .last_view
            .unwrap_or_else(|| payload::view(&Value::Null, self.cache.time_bounds()));
        self.send_envelope(host, report, view, &Value::Null)
    }

    fn send_envelope(
        &mut self,
        host: &Host,
        report: &mut Report,
        view: (f64, f64, usize),
        request: &Value,
    ) -> Result<()> {
        if !host.supports_shared() || self.run_id.is_none() {
            return Ok(());
        }
        let bytes = serialize_envelope_buffer(&self.build_envelope(view, request));
        self.generation += 1;
        let mut data = self.status.clone();
        if let Some(scope) = request["scopeId"].as_str() {
            data["scopeId"] = json!(scope);
        }
        if let Some(seq) = request["requestSeq"].as_u64() {
            data["requestSeq"] = json!(seq);
        }
        data["runId"] = json!(self.run_id);
        data["protocolVersion"] = json!("1.0");
        data["type"] = json!("scope.envelopeBuffer");
        data["bufferName"] = json!("envelope");
        data["generation"] = json!(self.generation);
        data["byteLength"] = json!(bytes.len());
        host.post_buffer(&bytes, data)?;
        report.buffer_bytes = bytes.len();
        Ok(())
    }
    fn build_envelope(&self, (a, b, width): (f64, f64, usize), request: &Value) -> EnvelopeFrame {
        if request["scopeId"].is_string()
            && let Some(ids) = request["signalIds"].as_array()
        {
            let ids: std::collections::HashSet<_> = ids.iter().filter_map(Value::as_str).collect();
            self.cache
                .build_screen_envelope_for(a, b, width, |id| ids.contains(id))
        } else {
            self.cache.build_screen_envelope(a, b, width)
        }
    }
    fn detach(&mut self, host: &Host) -> Result<()> {
        if self.consumer.is_attached() {
            self.consumer.detach();
            host.poll_interval(None)?;
        }
        Ok(())
    }
    pub fn poll(&mut self, host: &mut Host, report: &mut Report) -> Result<()> {
        if self.consumer.is_attached() {
            self.read_preview(host, report, false)?;
        }
        Ok(())
    }
    fn read_preview(&mut self, host: &mut Host, report: &mut Report, initial: bool) -> Result<()> {
        let poll = self.consumer.poll();
        let ds = self.dataset.as_mut().context("缺少共享内存波形数据")?;
        let got_blocks = !poll.blocks.is_empty();
        for block in poll.blocks {
            for p in block.samples {
                let i = p.signal_index as usize;
                if let Some(series) = ds.signals.get_mut(i) {
                    let side = match p.side {
                        1 => SampleSide::Left,
                        2 => SampleSide::Right,
                        _ => SampleSide::Continuous,
                    };
                    let sample = WaveformSample {
                        time: p.time_s,
                        value: p.value,
                        side,
                    };
                    series.samples.push(sample);
                    self.cache.append_sample(i, sample);
                }
            }
        }
        let mut status = payload::shm(&poll.status, &poll.diagnostics);
        let previous = self.status.clone();
        self.set_status(&status);
        if initial {
            let mut data = status.clone();
            data["format"] = json!("ddea.shm/1");
            data["runId"] = json!(self.run_id);
            data["sourcePath"] = json!(self.run_id);
            data["simulated"] = json!(true);
            data["inferredCrash"] = json!(false);
            data["hasWaveforms"] = json!(self.cache.signal_count() > 0);
            data["diagnostics"] = json!(poll.diagnostics);
            self.send_run(host, data)?;
        }
        if initial || got_blocks || previous != self.status || !poll.diagnostics.is_empty() {
            payload::add_bounds(&mut status, &self.cache);
            host.send("shm.status", status)?;
        }
        if got_blocks && !initial {
            self.envelope(host, report)?;
        }
        Ok(())
    }

    fn export(&self, host: &mut Host, config: &Launch, p: &Value) -> Result<()> {
        let error = |host: &mut Host, code: &str, message: &str| {
            host.send("export.error", json!({"code":code,"message":message}))
        };
        let Some(ds) = self.dataset.as_ref() else {
            return error(host, "export.no_dataset", "当前未加载可导出的数据集");
        };
        let channels = if p.get("scopeId").is_some() || p.get("channels").is_some() {
            if self.run_id.is_none() || self.run_id.as_deref() != p["runId"].as_str() {
                return error(
                    host,
                    "export.run_changed",
                    "运行记录已切换，请等待新波形后再导出。",
                );
            }
            match serde_json::from_value::<Vec<RawExportChannel>>(p["channels"].clone()) {
                Ok(channels)
                    if field(p, "scopeId").is_some() && (1..=256).contains(&channels.len()) =>
                {
                    Some(channels)
                }
                _ => return error(host, "export.channel", "缺少有效的示波器导出通道。"),
            }
        } else {
            None
        };
        let instruments = if let Some(data) = p.get("instruments") {
            if channels.is_none() || data.as_array().is_none_or(|items| items.len() > 256) {
                return error(host, "export.local_measurement", "本地仪器通道数量无效。");
            }
            match serde_json::from_value(data.clone()) {
                Ok(signals) => signals,
                Err(_) => {
                    return error(
                        host,
                        "export.local_measurement",
                        "无法读取本地仪器原始采样。",
                    );
                }
            }
        } else {
            vec![]
        };
        let label = p["format"].as_str().unwrap_or("json");
        let format = match label {
            "json" => RawExportFormat::Json,
            "csv" => RawExportFormat::Csv,
            _ => return error(host, "export.invalid_format", "导出格式仅支持 json 或 csv"),
        };
        let output = if let Some(path) = field(p, "outputPath") {
            PathBuf::from(path)
        } else if config.smoke {
            return error(
                host,
                "export.modal_suppressed",
                "冒烟模式下必须显式提供 outputPath",
            );
        } else if let Some(path) = host.pick_file(Some(label)) {
            path
        } else {
            return error(host, "export.cancelled", "已取消导出");
        };
        let win = &p["window"];
        let statistical_window =
            win["startTime"]
                .as_f64()
                .zip(win["endTime"].as_f64())
                .map(|(start_time, end_time)| StatisticalWindow {
                    start_time,
                    end_time,
                    integration_method: "variable_timestep_trapezoidal".into(),
                });
        let options = RawExportOptions {
            format,
            statistical_window,
        };
        match export_with_instruments(ds, &output, &options, channels.as_deref(), instruments) {
            Ok(result) => host.send(
                "export.completed",
                json!({
                    "format": label,
                    "outputPath": result.primary_path,
                    "sampleCount": result.total_raw_samples,
                    "verifiedPrefixD": self.status["verifiedPrefixD"],
                    "isComplete": self.status["isComplete"],
                    "message": format!("已导出原始未压缩波形至 {}（共 {} 个原始样本）",
                        result.primary_path.display(), result.total_raw_samples),
                }),
            ),
            Err(e) => host.send(
                "export.error",
                json!({
                    "code": e.code, "message": e.message, "diagnostics": [e],
                }),
            ),
        }
    }
}

fn field<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p[key].as_str().filter(|s| !s.is_empty())
}
fn load_fixture_or_project(path: &Path) -> Result<WaveformDataset, Diagnostic> {
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "ddec" | "ddea") {
        return load_waveform_fixture(path);
    }
    let summary = load_project_summary(path)?;
    let tick_seconds = summary
        .clocks
        .first()
        .map(|c| c.period)
        .filter(|&v| v > 0.0)
        .unwrap_or(1e-8);
    Ok(WaveformDataset {
        fixture_id: summary.project_id,
        timescale: Timescale {
            tick_seconds,
            ..Default::default()
        },
        ..Default::default()
    })
}
