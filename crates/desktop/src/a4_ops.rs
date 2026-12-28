use crate::{bridge::project_ops::ProjectOps, config::Launch, payload};
use ddea_app::cblock_build::{CBlockBuildConfig, compile_cblock_dll};
use ddea_app::{
    BatchCaseResult, BatchSuiteSpec, BatchSummary, DoublePulseEvalConfig, FrequencyUnit,
    OPEN_LOOP_REPLAY_LABEL, ParasiticPolicy, ReportFormat, ShortWindowSpec, SweepCurveInput,
    SweepImportRequest, SweepOverlayResult, WaveformDataset, analyze_sweep_overlay,
    build_comparison_report, compute_double_pulse_metrics, export_comparison_report,
    finalize_batch_summary, import_sweep_curves, load_batch_summary, load_waveform_fixture,
    preview_model_diff, preview_short_window, run_batch_suite, run_short_window_l2,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf, absolute},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

#[derive(Debug, Clone)]
pub enum BatchEvent {
    Progress(Value),
    Terminal { batch_id: String, summary: Value },
}

struct ActiveBatch {
    batch_id: String,
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

pub struct BatchCoordinator {
    active: Option<ActiveBatch>,
    event_tx: Sender<BatchEvent>,
    event_rx: Receiver<BatchEvent>,
    shutting_down: Arc<AtomicBool>,
}

impl Default for BatchCoordinator {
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

impl Drop for BatchCoordinator {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl BatchCoordinator {
    pub fn is_active(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|b| !b.finished.load(Ordering::SeqCst))
    }

    pub fn try_recv_event(&mut self) -> Option<BatchEvent> {
        let ev = self.event_rx.try_recv().ok()?;
        if let BatchEvent::Terminal { ref batch_id, .. } = ev
            && self
                .active
                .as_ref()
                .is_some_and(|job| &job.batch_id == batch_id)
            && let Some(mut job) = self.active.take()
            && let Some(handle) = job.join.take()
        {
            let _ = handle.join();
        }
        Some(ev)
    }

    pub fn start_batch(
        &mut self,
        base_dir: PathBuf,
        suite: BatchSuiteSpec,
        hwnd: Option<HWND>,
    ) -> Result<Value, Value> {
        if self.is_active() {
            return Err(json!({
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
                "running": true,
                "cases": [],
                "diagnostics": [payload::diag_item(
                    "error",
                    "batch.already_running",
                    "当前已有正在执行的批量运行任务",
                    "",
                )],
            }));
        }

        if let Some(mut old) = self.active.take()
            && let Some(join) = old.join.take()
        {
            let _ = join.join();
        }

        let batch_id = suite
            .batch_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "batch-run".into());
        let title = suite
            .title
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| batch_id.clone());

        let initial_cases: Vec<BatchCaseResult> = suite
            .cases
            .iter()
            .map(|c| BatchCaseResult {
                case_id: c.case_id.clone(),
                status: "not_executed".into(),
                depends_on_case_id: c.depends_on_case_id.clone(),
                seed: c.seed,
                ..Default::default()
            })
            .collect();
        let initial_summary =
            finalize_batch_summary(batch_id.clone(), title, initial_cases, Vec::new());
        let mut initial_val = json!(initial_summary);
        initial_val["running"] = json!(true);

        let cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let cancel_thread = cancel.clone();
        let finished_thread = finished.clone();
        let tx = self.event_tx.clone();
        let shutting_down = self.shutting_down.clone();
        let raw_hwnd = hwnd.map(|h| h.0 as isize);

        let post_event = move |ev: BatchEvent| {
            if shutting_down.load(Ordering::SeqCst) {
                return;
            }
            if tx.send(ev).is_ok()
                && let Some(raw) = raw_hwnd
                && !shutting_down.load(Ordering::SeqCst)
            {
                unsafe {
                    let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_APP, WPARAM(0), LPARAM(0));
                }
            }
        };

        let batch_id_thread = batch_id.clone();
        let join = thread::spawn(move || {
            let on_update = |summary: &BatchSummary| {
                let mut val = json!(summary);
                val["running"] = json!(true);
                post_event(BatchEvent::Progress(val));
            };
            let final_summary =
                run_batch_suite(&base_dir, &suite, Some(&cancel_thread), Some(&on_update));
            let mut val = json!(final_summary);
            val["running"] = json!(false);
            post_event(BatchEvent::Terminal {
                batch_id: batch_id_thread,
                summary: val,
            });
            finished_thread.store(true, Ordering::SeqCst);
        });

        self.active = Some(ActiveBatch {
            batch_id,
            cancel,
            finished,
            join: Some(join),
        });

        Ok(initial_val)
    }

    pub fn cancel_batch(&self, batch_id: &str) -> bool {
        let Some(job) = &self.active else {
            return false;
        };
        if !batch_id.is_empty() && job.batch_id != batch_id {
            return false;
        }
        job.cancel.store(true, Ordering::SeqCst);
        true
    }

    pub fn shutdown(&mut self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let Some(mut job) = self.active.take() else {
            return;
        };
        job.cancel.store(true, Ordering::SeqCst);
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

#[derive(Default)]
pub struct A4State {
    pub last_sweep_overlay: Option<SweepOverlayResult>,
    pub last_batch_summary: Option<BatchSummary>,
    pub batch_coordinator: BatchCoordinator,
}

impl A4State {
    pub fn shutdown(&mut self) {
        self.batch_coordinator.shutdown();
    }
}

pub fn project_dir_from_ops(ops: &ProjectOps, explicit_path: Option<&str>) -> Option<PathBuf> {
    if let Some(raw) = explicit_path.filter(|s| !s.trim().is_empty()) {
        let p = absolute(Path::new(raw)).unwrap_or_else(|_| PathBuf::from(raw));
        if p.is_dir() {
            return Some(p);
        }
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            return Some(parent.to_path_buf());
        }
    }
    ops.root_path
        .as_ref()
        .or(ops.entry_path.as_ref())
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

fn parse_parasitic_policy(raw: Option<&str>) -> ParasiticPolicy {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        Some("open") => ParasiticPolicy::Open,
        Some("short") => ParasiticPolicy::Short,
        _ => ParasiticPolicy::Keep,
    }
}

pub fn handle_model_preview_diff(project_ops: &ProjectOps, payload_val: &Value) -> Value {
    let doc = payload_val
        .get("document")
        .filter(|v| v.is_object())
        .or(project_ops.root_document.as_ref())
        .or(project_ops.current_document.as_ref());
    let Some(doc) = doc else {
        return json!({
            "ok": false,
            "projectRoot": null,
            "items": [],
            "netlistPreview": "",
            "diagnostics": [payload::diag_item(
                "error",
                "field.required",
                "缺少用于模型差异预览的原理图文档",
                "/document",
            )],
        });
    };
    let project_dir = project_dir_from_ops(project_ops, payload_val["path"].as_str());
    json!(preview_model_diff(project_dir.as_deref(), doc))
}

fn pick_gate_signal_id(ds: &WaveformDataset, requested: Option<&str>) -> String {
    if let Some(req) = requested.filter(|s| !s.trim().is_empty()) {
        return req.to_owned();
    }
    for cand in ["gate", "duty", "pwm", "vgs"] {
        if ds.find_signal(cand).is_some() {
            return cand.to_owned();
        }
    }
    if let Some(sig) = ds
        .signals
        .iter()
        .find(|s| s.descriptor.kind != "analog")
        .or_else(|| ds.signals.first())
    {
        return sig.descriptor.id.clone();
    }
    "gate".into()
}

fn build_short_window_spec(ds: Option<&WaveformDataset>, payload_val: &Value) -> ShortWindowSpec {
    let gate_signal_id = ds
        .map(|d| pick_gate_signal_id(d, payload_val["gateSignalId"].as_str()))
        .unwrap_or_else(|| {
            payload_val["gateSignalId"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("gate")
                .to_owned()
        });
    ShortWindowSpec {
        start_time: payload_val["startTime"].as_f64().unwrap_or(0.0),
        end_time: payload_val["endTime"].as_f64().unwrap_or(0.0),
        gate_signal_id,
        bus_voltage_signal_id: payload_val["busVoltageSignalId"]
            .as_str()
            .map(str::to_owned),
        inductor_current_signal_id: payload_val["inductorCurrentSignalId"]
            .as_str()
            .map(str::to_owned),
        pre_run_s: payload_val["preRunS"].as_f64().unwrap_or(200e-9),
        temp_c: payload_val["tempC"].as_f64().unwrap_or(25.0),
        parasitic_policy: parse_parasitic_policy(payload_val["parasiticPolicy"].as_str()),
        model_id: payload_val["componentId"]
            .as_str()
            .or_else(|| payload_val["modelId"].as_str())
            .map(str::to_owned),
    }
}

pub fn handle_l2_preview_short_window(
    dataset: Option<&WaveformDataset>,
    payload_val: &Value,
) -> Value {
    let spec = build_short_window_spec(dataset, payload_val);
    let Some(ds) = dataset else {
        return json!({
            "startTime": spec.start_time,
            "endTime": spec.end_time,
            "durationS": (spec.end_time - spec.start_time).max(0.0),
            "gateTransitions": [],
            "initialBusVoltageV": 0.0,
            "initialCurrentA": 0.0,
            "initialGateLevel": 0,
            "preRunS": spec.pre_run_s,
            "openLoopReplay": true,
            "diagnostics": [payload::diag_item(
                "error",
                "short_window.no_dataset",
                "预览短窗前请先加载 L1 波形或运行记录",
                "",
            )],
        });
    };
    match preview_short_window(ds, &spec) {
        Ok(preview) => {
            let mut val = json!(preview);
            if let Some(arr) = val["gateTransitions"].as_array_mut() {
                for item in arr {
                    let preserved = item["sidePreserved"].as_bool().unwrap_or(false);
                    if preserved {
                        item["side"] = json!("right");
                    }
                }
            }
            val
        }
        Err(diag) => json!({
            "startTime": spec.start_time,
            "endTime": spec.end_time,
            "durationS": (spec.end_time - spec.start_time).max(0.0),
            "gateTransitions": [],
            "initialBusVoltageV": 0.0,
            "initialCurrentA": 0.0,
            "initialGateLevel": 0,
            "preRunS": spec.pre_run_s,
            "openLoopReplay": true,
            "diagnostics": [diag],
        }),
    }
}

#[path = "a4_ops/l2_record.rs"]
mod l2_record;
#[path = "a4_ops/l2_solver.rs"]
pub(super) mod l2_solver;

pub fn handle_l2_run_short_window(
    dataset: Option<&WaveformDataset>,
    project_ops: &ProjectOps,
    payload_val: &Value,
) -> Value {
    if let Some(result) = l2_record::requested(payload_val, true) {
        return result;
    }
    let spec = build_short_window_spec(dataset, payload_val);
    let Some(ds) = dataset else {
        return json!({
            "runId": "l2-openloop-error",
            "kind": "shortWindow", "source": "approximation", "status": "failed",
            "openLoopReplay": true,
            "openLoopLabel": OPEN_LOOP_REPLAY_LABEL,
            "windowStart": spec.start_time,
            "windowEnd": spec.end_time,
            "preRunS": spec.pre_run_s,
            "convergenceStatus": "failed",
            "modelSource": "none",
            "metrics": null,
            "dataset": { "schemaVersion": "1.0", "fixtureId": "l2-error", "signals": [], "events": [] },
            "diagnostics": [payload::diag_item(
                "error",
                "short_window.no_dataset",
                "启动开环 L2 重放前请先加载 L1 波形或运行记录",
                "",
            )],
        });
    };

    let doc = project_ops
        .root_document
        .as_ref()
        .or(project_ops.current_document.as_ref());
    let project_dir = project_dir_from_ops(project_ops, None);
    match run_short_window_l2(ds, &spec, doc, project_dir.as_deref()) {
        Ok(res) => {
            let mut result = json!(res);
            result["kind"] = json!("shortWindow");
            result["source"] = json!("approximation");
            result["status"] = json!("completed");
            result["convergenceStatus"] = json!("notRun");
            result
        }
        Err(diag) => json!({
            "runId": "l2-openloop-error",
            "kind": "shortWindow", "source": "approximation", "status": "failed",
            "openLoopReplay": true,
            "openLoopLabel": OPEN_LOOP_REPLAY_LABEL,
            "windowStart": spec.start_time,
            "windowEnd": spec.end_time,
            "preRunS": spec.pre_run_s,
            "convergenceStatus": "failed",
            "modelSource": spec.model_id.unwrap_or_else(|| "none".into()),
            "metrics": null,
            "dataset": { "schemaVersion": "1.0", "fixtureId": "l2-error", "signals": [], "events": [] },
            "diagnostics": [diag],
        }),
    }
}

pub fn handle_l2_load_double_pulse(
    project_ops: &ProjectOps,
    config: &Launch,
    payload_val: &Value,
) -> Value {
    if let Some(result) = l2_record::requested(payload_val, false) {
        return result;
    }
    let explicit_path = payload_val["path"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let project_dir = project_dir_from_ops(project_ops, payload_val["path"].as_str());

    // 旧入口的工程路径只用于定位样例；明确指定的文件即使丢失也不得改读内置样例。
    let candidate_path = match explicit_path {
        Some(path)
            if !matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("ddea" | "ddec")
            ) =>
        {
            Some(path)
        }
        _ => project_dir
            .map(|d| d.join("dpt_waveform.json"))
            .filter(|p| p.is_file())
            .or_else(|| config.builtin("v09_dpt")),
    };

    let mut eval_cfg = DoublePulseEvalConfig::default();
    let doc = payload_val
        .get("document")
        .filter(|v| v.is_object())
        .or(project_ops.root_document.as_ref())
        .or(project_ops.current_document.as_ref());
    if let Some(d) = doc
        && let Some(comps) = d["components"].as_array()
    {
        let comp_id = payload_val["componentId"].as_str();
        let target = comps.iter().find(|c| {
            comp_id.is_some_and(|id| c["id"].as_str() == Some(id))
                || c.get("l2Model").is_some()
                || c.get("l2Config").is_some()
        });
        if let Some(c) = target {
            if let Some(m) = c["l2Model"].as_str() {
                eval_cfg.model_source = m.to_owned();
            }
            let l2 = &c["l2Config"];
            if let Some(v) = l2["tempC"].as_f64() {
                eval_cfg.temp_c = v;
            }
            if let Some(v) = l2["rgOnOhm"].as_f64() {
                eval_cfg.rg_on_ohm = v;
            }
            if let Some(v) = l2["rgOffOhm"].as_f64() {
                eval_cfg.rg_off_ohm = v;
            }
            if let Some(v) = l2["vgsOnV"].as_f64() {
                eval_cfg.vgs_on_v = v;
            }
            if let Some(v) = l2["vgsOffV"].as_f64() {
                eval_cfg.vgs_off_v = v;
            }
            if let Some(pol) = l2["parasiticPolicy"].as_str() {
                eval_cfg.parasitic_policy = parse_parasitic_policy(Some(pol));
            }
        }
    }

    let Some(dpt_path) = candidate_path else {
        return json!({
            "runId": "dpt_error",
            "kind": "dpt", "source": "sample", "status": "failed",
            "openLoopReplay": true,
            "openLoopLabel": OPEN_LOOP_REPLAY_LABEL,
            "windowStart": 0.0,
            "windowEnd": 0.0,
            "preRunS": 0.0,
            "convergenceStatus": "failed",
            "modelSource": eval_cfg.model_source,
            "metrics": null,
            "dataset": { "schemaVersion": "1.0", "fixtureId": "dpt_error", "signals": [], "events": [] },
            "diagnostics": [payload::diag_item(
                "error",
                "dpt.not_found",
                "未找到双脉冲测试 (DPT) 波形夹具",
                "",
            )],
        });
    };

    match load_waveform_fixture(&dpt_path).and_then(|ds| {
        let metrics = compute_double_pulse_metrics(&ds, &eval_cfg)?;
        Ok((ds, metrics))
    }) {
        Ok((ds, metrics)) => {
            let t_start = ds
                .signals
                .first()
                .and_then(|s| s.samples.first())
                .map_or(0.0, |s| s.time);
            let t_end = ds
                .signals
                .first()
                .and_then(|s| s.samples.last())
                .map_or(0.0, |s| s.time);
            json!({
                "runId": format!("dpt_{}", ds.fixture_id),
                "kind": "dpt", "source": "sample", "status": "completed",
                "openLoopReplay": true,
                "openLoopLabel": OPEN_LOOP_REPLAY_LABEL,
                "windowStart": t_start,
                "windowEnd": t_end,
                "preRunS": 0.0,
                "convergenceStatus": "notRun",
                "modelSource": metrics.model_source,
                "metrics": metrics,
                "dataset": ds,
                "diagnostics": [],
            })
        }
        Err(diag) => json!({
            "runId": "dpt_error",
            "kind": "dpt", "source": "sample", "status": "failed",
            "openLoopReplay": true,
            "openLoopLabel": OPEN_LOOP_REPLAY_LABEL,
            "windowStart": 0.0,
            "windowEnd": 0.0,
            "preRunS": 0.0,
            "convergenceStatus": "failed",
            "modelSource": eval_cfg.model_source,
            "metrics": null,
            "dataset": { "schemaVersion": "1.0", "fixtureId": "dpt_error", "signals": [], "events": [] },
            "diagnostics": [diag],
        }),
    }
}

pub fn handle_sweep_import_curve(project_ops: &ProjectOps, payload_val: &Value) -> Value {
    let mut req: SweepImportRequest = match serde_json::from_value(payload_val.clone()) {
        Ok(r) => r,
        Err(e) => {
            return json!({
                "diagnostics": [payload::diag_item(
                    "error",
                    "sweep.invalid_request",
                    &e.to_string(),
                    "",
                )],
            });
        }
    };
    if let Some(ref raw_path) = req.path
        && !Path::new(raw_path).is_absolute()
        && let Some(dir) = project_dir_from_ops(project_ops, None)
    {
        let joined = dir.join(raw_path);
        if joined.is_file() {
            req.path = Some(joined.to_string_lossy().into_owned());
        }
    }
    match import_sweep_curves(&req) {
        // 旧版只读取首条；新版在一次叠图分析中提交整组曲线。
        Ok(curves) => json!({ "curve": curves.first(), "curves": curves, "diagnostics": [] }),
        Err(diag) => json!({ "diagnostics": [diag] }),
    }
}

fn adapt_sweep_overlay_for_ui(result: &SweepOverlayResult) -> Value {
    let mut val = json!(result);
    if let Some(curves) = val["curves"].as_array_mut() {
        for c in curves {
            if let Some(valid_pts) = c["validPoints"].as_array_mut() {
                for pt in valid_pts.iter_mut() {
                    if let Some(r) = pt.get("reason").cloned()
                        && pt.get("invalidReason").is_none()
                    {
                        pt["invalidReason"] = r;
                    }
                }
                c["points"] = Value::Array(valid_pts.clone());
            }
            if let Some(invalid_pts) = c["invalidPoints"].as_array_mut() {
                for pt in invalid_pts.iter_mut() {
                    if let Some(r) = pt.get("reason").cloned()
                        && pt.get("invalidReason").is_none()
                    {
                        pt["invalidReason"] = r;
                    }
                }
            }
        }
    }
    val
}

fn normalize_sweep_overlay_from_ui(mut val: Value) -> Result<SweepOverlayResult, String> {
    if let Some(curves) = val.get_mut("curves").and_then(Value::as_array_mut) {
        for c in curves {
            if let Some(obj) = c.as_object_mut() {
                if !obj.contains_key("validPoints")
                    && let Some(pts) = obj.get("points").cloned()
                {
                    obj.insert("validPoints".into(), pts);
                }
                if !obj.contains_key("validBands") {
                    obj.insert("validBands".into(), json!([]));
                }
                if !obj.contains_key("invalidPoints") {
                    obj.insert("invalidPoints".into(), json!([]));
                }
                if !obj.contains_key("loopSign") {
                    obj.insert("loopSign".into(), json!(1));
                }
                for key in ["validPoints", "invalidPoints"] {
                    if let Some(arr) = obj.get_mut(key).and_then(Value::as_array_mut) {
                        for pt in arr {
                            if let Some(pobj) = pt.as_object_mut() {
                                if !pobj.contains_key("normalizedPhaseDeg")
                                    && let Some(ph) = pobj.get("phaseDeg").cloned()
                                {
                                    pobj.insert("normalizedPhaseDeg".into(), ph);
                                }
                                if !pobj.contains_key("bandIndex") {
                                    pobj.insert("bandIndex".into(), json!(0));
                                }
                                if !pobj.contains_key("reason")
                                    && let Some(r) = pobj.get("invalidReason").cloned()
                                {
                                    pobj.insert("reason".into(), r);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    serde_json::from_value(val).map_err(|e| e.to_string())
}

pub fn handle_sweep_analyze_overlay(a4_state: &mut A4State, payload_val: &Value) -> Value {
    let curves: Vec<SweepCurveInput> = match serde_json::from_value(payload_val["curves"].clone()) {
        Ok(c) => c,
        Err(e) => {
            return json!({
                "ok": false,
                "displayFreqUnit": "Hz",
                "curves": [],
                "diagnostics": [payload::diag_item(
                    "error",
                    "sweep.invalid_request",
                    &e.to_string(),
                    "/curves",
                )],
            });
        }
    };
    let display_unit = match payload_val["displayFreqUnit"].as_str() {
        Some("rad/s") => FrequencyUnit::RadS,
        _ => FrequencyUnit::Hz,
    };
    let result = analyze_sweep_overlay(&curves, display_unit);
    a4_state.last_sweep_overlay = Some(result.clone());
    adapt_sweep_overlay_for_ui(&result)
}

pub fn handle_batch_load(a4_state: &mut A4State, path: &Path) -> Value {
    match load_batch_summary(path) {
        Ok(summary) => {
            a4_state.last_batch_summary = Some(summary.clone());
            let mut val = json!(summary);
            val["running"] = json!(false);
            val
        }
        Err(diag) => json!({
            "batchId": "error",
            "title": "批量结果加载失败",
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
            "diagnostics": [diag],
        }),
    }
}

pub fn handle_report_export(
    a4_state: &A4State,
    payload_val: &Value,
    output_path: &Path,
) -> Result<Value, Value> {
    let format_str = payload_val["format"]
        .as_str()
        .unwrap_or("json")
        .to_ascii_lowercase();
    let (format, canonical_fmt) = match format_str.as_str() {
        "json" => (ReportFormat::Json, "json"),
        "markdown" | "md" => (ReportFormat::Markdown, "markdown"),
        "html" => (ReportFormat::Html, "html"),
        other => {
            return Err(json!({
                "code": "report.invalid_format",
                "message": format!("不支持的报告格式 '{other}'，仅支持 json、markdown 或 html"),
            }));
        }
    };

    let title = payload_val["title"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("DDEAsim 扫频与批量对比报告");

    let sweep_overlay = if let Some(v) = payload_val.get("sweepOverlay").filter(|v| v.is_object()) {
        match normalize_sweep_overlay_from_ui(v.clone()) {
            Ok(s)
                if s.curves
                    .iter()
                    .any(|c| c.operating_condition.evidence.is_some())
                    || !s.comparisons.is_empty() =>
            {
                // 调用方传回的交越和差值只是显示缓存，专项报告仅使用宿主已校验的同组分析。
                let verified = a4_state.last_sweep_overlay.as_ref().filter(|r| {
                    r.display_freq_unit == s.display_freq_unit
                        && r.curves.len() == s.curves.len()
                        && r.curves.iter().zip(&s.curves).all(|(a, b)| {
                            a.curve_id == b.curve_id
                                && a.source_kind == b.source_kind
                                && a.operating_condition == b.operating_condition
                        })
                });
                Some(
                    verified
                        .ok_or_else(|| {
                            json!({"code":"report.invalid_sweep",
                    "message":"待导出的曲线与宿主已核对的记录不符，请重新分析。"})
                        })?
                        .clone(),
                )
            }
            Ok(s) => Some(s),
            Err(e) => {
                return Err(json!({
                    "code": "report.invalid_sweep",
                    "message": format!("无效的 sweepOverlay 载荷：{e}"),
                }));
            }
        }
    } else {
        a4_state.last_sweep_overlay.clone()
    };

    let batch_summary = if let Some(v) = payload_val.get("batchSummary").filter(|v| v.is_object()) {
        match serde_json::from_value::<BatchSummary>(v.clone()) {
            Ok(b) => Some(b),
            Err(e) => {
                return Err(json!({
                    "code": "report.invalid_batch",
                    "message": format!("无效的 batchSummary 载荷：{e}"),
                }));
            }
        }
    } else {
        a4_state.last_batch_summary.clone()
    };

    let report = build_comparison_report(title, sweep_overlay, batch_summary);
    match export_comparison_report(&report, format, output_path) {
        Ok(res) => Ok(json!({
            "format": canonical_fmt,
            "outputPath": res.output_path,
            "message": res.message,
        })),
        Err(diag) => Err(json!({
            "code": diag.code,
            "message": diag.message,
            "diagnostics": [diag],
        })),
    }
}

pub fn handle_cblock_compile(
    project_ops: &mut ProjectOps,
    payload_val: &Value,
) -> (Value, Option<Value>) {
    #[cfg(test)]
    {
        project_ops.native_requests[0] += 1;
    }
    let component_id = payload_val["componentId"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("CBlock")
        .to_owned();
    let cfg: CBlockBuildConfig = match serde_json::from_value(payload_val["config"].clone()) {
        Ok(c) => c,
        Err(e) => {
            return (
                payload::cblock_build_result(
                    false,
                    "debug",
                    "auto",
                    None,
                    None,
                    None,
                    false,
                    None,
                    &[payload::diag_item(
                        "error",
                        "cblock.invalid_config",
                        &e.to_string(),
                        "/config",
                    )],
                ),
                None,
            );
        }
    };
    let profile_str = cfg.profile.as_str().to_owned();
    let toolchain_str = cfg.toolchain.as_str().to_owned();
    let source_path = payload_val["sourcePath"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let doc = payload_val
        .get("document")
        .filter(|v| v.is_object())
        .cloned()
        .or_else(|| project_ops.root_document.clone())
        .or_else(|| project_ops.current_document.clone())
        .unwrap_or(Value::Null);

    let (project_root, comp_gi) =
        match project_ops.verify_cblock_trust(source_path.as_deref(), &doc, &component_id, &cfg) {
            Ok(pair) => pair,
            Err((trust_upd, diag)) => {
                return (
                    payload::cblock_build_result(
                        false,
                        &profile_str,
                        &toolchain_str,
                        None,
                        None,
                        None,
                        false,
                        None,
                        &[diag],
                    ),
                    trust_upd,
                );
            }
        };

    let out_dir = project_root.join(".ddea_build").join(&component_id);
    match compile_cblock_dll(
        &project_root,
        &cfg,
        comp_gi.as_deref(),
        &out_dir,
        &component_id,
    ) {
        Ok(res) => {
            let diags: Vec<Value> = res.diagnostics.iter().map(|d| json!(d)).collect();
            (
                payload::cblock_build_result(
                    res.ok,
                    res.profile.as_str(),
                    &res.toolchain,
                    Some(&res.cache_key),
                    res.dll_path.as_deref(),
                    res.symbol_path.as_deref(),
                    res.has_debug_symbols,
                    None,
                    &diags,
                ),
                None,
            )
        }
        Err(diag) => (
            payload::cblock_build_result(
                false,
                &profile_str,
                &toolchain_str,
                None,
                None,
                None,
                false,
                None,
                &[json!(diag)],
            ),
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ddea_app::cblock_build::{CBlockBuildProfile, CBlockToolchain};
    use ddea_project::read_json;
    use std::fs;
    use tempfile::tempdir;

    fn a4_fixture(rel: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/app/fixtures/a4")
            .join(rel)
    }

    #[test]
    fn model_preview_diff_and_double_pulse_handlers_work() {
        let v09 = a4_fixture("v09_model_diff");
        let valid_doc = read_json(v09.join("buck_l2_valid.ddec")).unwrap();
        let ops = ProjectOps::default();

        let diff = handle_model_preview_diff(
            &ops,
            &json!({
                "path": v09.join("buck_l2_valid.ddec"),
                "document": valid_doc,
            }),
        );
        assert_eq!(diff["ok"], true);
        assert_eq!(diff["items"].as_array().unwrap().len(), 2);

        let cfg = Launch::parse(
            ["--dev-url", "http://127.0.0.1:5173/", "--smoke"]
                .into_iter()
                .map(str::to_owned),
        )
        .unwrap();
        let dpt = handle_l2_load_double_pulse(
            &ops,
            &cfg,
            &json!({
                "path": v09.join("dpt_waveform.json"),
                "componentId": "Q1",
                "document": valid_doc,
            }),
        );
        assert!(dpt["runId"].as_str().unwrap().starts_with("dpt_"));
        assert_eq!(dpt["source"], "sample");
        assert_eq!(dpt["convergenceStatus"], "notRun");
        assert_eq!(dpt["openLoopReplay"], true);
        assert_eq!(dpt["openLoopLabel"], OPEN_LOOP_REPLAY_LABEL);
        assert!((dpt["metrics"]["vdsPeakV"].as_f64().unwrap() - 485.0).abs() < 1e-6);
    }

    #[test]
    fn sweep_uc28_imports_manifest_and_reports_only_verified_state() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/sweep");
        let ops = ProjectOps::default();
        let mut a4 = A4State::default();
        let imported = ["l1-result.json", "external-synthetic.json"].map(|name| {
            let response = handle_sweep_import_curve(
                &ops,
                &json!({
                    "path":dir.join(name),"sourceKind":"prototype_measured","loopSign":-1
                }),
            );
            assert_eq!(response["diagnostics"], json!([]), "{response}");
            response["curve"].clone()
        });
        let mut overlay = handle_sweep_analyze_overlay(
            &mut a4,
            &json!({"curves":imported,"displayFreqUnit":"rad/s"}),
        );
        assert_eq!(overlay["ok"], true);
        assert_eq!(overlay["comparisons"][0]["status"], "synthetic");
        assert_eq!(overlay["curves"][0]["sourceKind"], "L1_injection");
        assert_eq!(overlay["curves"][1]["sourceKind"], "software");
        assert_eq!(
            overlay["curves"][0]["invalidPoints"][0]["invalidReason"],
            "未达到稳态"
        );
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("report.json");
        overlay["comparisons"][0]["message"] = "伪造的缓存".into();
        overlay["curves"][0]["crossovers"] = json!([]);
        handle_report_export(&a4, &json!({"format":"json","sweepOverlay":overlay}), &path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("伪造的缓存"));
        assert!(text.contains("合成外部夹具"));
        let report: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            report["sweepOverlay"]["curves"][0]["crossovers"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        overlay["curves"][0]["curveId"] = "其他记录".into();
        assert!(
            handle_report_export(&a4, &json!({"format":"json","sweepOverlay":overlay}), &path)
                .is_err()
        );
    }

    #[test]
    fn sweep_overlay_adapts_ui_points_and_exports_comparison_report() {
        let v11 = a4_fixture("v11_sweep");
        let v10 = a4_fixture("v10_pfc_batch");
        let ops = ProjectOps::default();
        let mut a4 = A4State::default();

        let imported = handle_sweep_import_curve(
            &ops,
            &json!({
                "path": v11.join("prototype_measured.csv"),
                "sourceKind": "prototype_measured",
            }),
        );
        assert!(imported["diagnostics"].as_array().unwrap().is_empty());
        assert_eq!(imported["curve"]["loopSign"], -1);

        let overlay = handle_sweep_analyze_overlay(
            &mut a4,
            &json!({
                "curves": [imported["curve"]],
                "displayFreqUnit": "Hz",
            }),
        );
        assert_eq!(overlay["ok"], true);
        assert!(
            !overlay["curves"][0]["points"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            !overlay["curves"][0]["validPoints"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let batch = handle_batch_load(&mut a4, &v10.join("pfc_batch_summary.json"));
        assert_eq!(batch["allPassed"], false);
        assert_eq!(batch["running"], false);
        let ids: Vec<&str> = batch["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["caseId"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            vec![
                "case_01_pfc_nominal",
                "case_02_pfc_lowline",
                "case_03_fault",
                "case_04_follow_on"
            ]
        );

        let tmp = tempdir().unwrap();
        for (fmt, ext) in [("json", "json"), ("markdown", "md"), ("html", "html")] {
            let out = tmp.path().join(format!("rep.{ext}"));
            let res = handle_report_export(
                &a4,
                &json!({
                    "format": fmt,
                    "title": "A4 Desktop Report",
                    "sweepOverlay": overlay,
                    "batchSummary": batch,
                }),
                &out,
            )
            .unwrap();
            assert_eq!(res["format"], fmt);
            let text = fs::read_to_string(&out).unwrap();
            assert!(text.contains("prototype_measured"));
            assert!(text.contains("case_01_pfc_nominal"));
        }
    }

    #[test]
    fn async_batch_coordinator_runs_and_cancels_cleanly() {
        let v10 = a4_fixture("v10_pfc_batch");
        let suite_val = read_json(v10.join("pfc_batch_suite.json")).unwrap();
        let suite: BatchSuiteSpec = serde_json::from_value(suite_val).unwrap();

        let mut coord = BatchCoordinator::default();
        let initial = coord.start_batch(v10.clone(), suite, None).unwrap();
        assert_eq!(initial["running"], true);
        assert_eq!(initial["allPassed"], false);

        let deadline = Instant::now() + Duration::from_secs(15);
        let mut final_val = None;
        while Instant::now() < deadline {
            if let Some(BatchEvent::Terminal { summary, .. }) = coord.try_recv_event() {
                final_val = Some(summary);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let final_val = final_val.expect("expected BatchEvent::Terminal");
        assert_eq!(final_val["running"], false);
        assert_eq!(final_val["allPassed"], false);
        assert_eq!(final_val["completedCount"], 1);
        assert_eq!(final_val["failedCount"], 1);
        assert_eq!(final_val["notExecutedCount"], 2);
        let projected = &final_val["cases"][1];
        assert_eq!(projected["caseId"], "case_02_buck_l2_projected");
        assert_eq!(projected["status"], "not_executed");
        assert!(projected["solverStats"].is_null());

        // Cancel test
        let suite_val2 = read_json(v10.join("pfc_batch_suite.json")).unwrap();
        let suite2: BatchSuiteSpec = serde_json::from_value(suite_val2).unwrap();
        let init2 = coord.start_batch(v10, suite2, None).unwrap();
        let bid = init2["batchId"].as_str().unwrap();
        assert!(coord.cancel_batch(bid));
        coord.shutdown();
    }

    #[test]
    fn cblock_compile_handler_blocks_untrusted_and_compiles_trusted() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        fs::write(
            dir.join("cb.c"),
            "void ddea_step(double t, double dt, const void *u, void *y, void *s, const void *p) { (void)t;(void)dt;(void)u;(void)y;(void)s;(void)p; }\n",
        )
        .unwrap();
        let doc = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "cb-compile-test",
            "kind": "control",
            "clocks": [{"clockId": "sample", "period": 0.001}],
            "ports": [],
            "components": [{
                "id": "CB1",
                "type": "CBlock",
                "cblock": { "blockName": "cb", "sources": ["cb.c"] }
            }]
        });
        let p = dir.join("cb.ddea");
        fs::write(&p, serde_json::to_string_pretty(&doc).unwrap()).unwrap();

        let cfg = CBlockBuildConfig {
            sources: vec!["cb.c".into()],
            include_dirs: Vec::new(),
            defines: Vec::new(),
            extra_options: Vec::new(),
            toolchain: CBlockToolchain::Auto,
            profile: CBlockBuildProfile::Debug,
        };
        let mut ops = ProjectOps::default();
        ops.open_path(&p);

        let (denied, trust_upd) = handle_cblock_compile(
            &mut ops,
            &json!({ "sourcePath": p, "document": doc, "componentId": "CB1", "config": cfg }),
        );
        assert_eq!(denied["ok"], false);
        assert_eq!(denied["diagnostics"][0]["code"], "trust.denied");
        assert_eq!(trust_upd.unwrap()["trustGranted"], false);

        assert_eq!(ops.grant_trust("native")["trustGranted"], true);
        let (compiled, trust_upd2) = handle_cblock_compile(
            &mut ops,
            &json!({ "sourcePath": p, "document": doc, "componentId": "CB1", "config": cfg }),
        );
        assert!(trust_upd2.is_none());
        assert!(compiled["ok"] == true, "{compiled}");
        assert_eq!(compiled["hasDebugSymbols"], true);
        assert!(Path::new(compiled["dllPath"].as_str().unwrap()).is_file());
    }

    #[test]
    fn short_window_preview_and_run_handlers_preserve_open_loop_tags() {
        use ddea_app::{
            SampleSide, SignalDescriptor, SignalQuantity, SignalSeries, Timescale, WaveformSample,
        };
        let ds = WaveformDataset {
            schema_version: "1.0".into(),
            fixture_id: "l1_buck".into(),
            timescale: Timescale {
                time_unit: "s".into(),
                tick_seconds: 1e-8,
                epoch_seconds: 0.0,
            },
            signals: vec![
                SignalSeries {
                    descriptor: SignalDescriptor {
                        id: "vbus".into(),
                        name: "Vbus".into(),
                        quantity: SignalQuantity::Voltage,
                        unit: "V".into(),
                        kind: "analog".into(),
                    },
                    samples: vec![
                        WaveformSample {
                            time: 0.0,
                            side: SampleSide::Continuous,
                            value: 400.0,
                        },
                        WaveformSample {
                            time: 10e-6,
                            side: SampleSide::Continuous,
                            value: 400.0,
                        },
                    ],
                },
                SignalSeries {
                    descriptor: SignalDescriptor {
                        id: "iL".into(),
                        name: "iL".into(),
                        quantity: SignalQuantity::Current,
                        unit: "A".into(),
                        kind: "analog".into(),
                    },
                    samples: vec![
                        WaveformSample {
                            time: 0.0,
                            side: SampleSide::Continuous,
                            value: 15.0,
                        },
                        WaveformSample {
                            time: 10e-6,
                            side: SampleSide::Continuous,
                            value: 15.0,
                        },
                    ],
                },
                SignalSeries {
                    descriptor: SignalDescriptor {
                        id: "gate".into(),
                        name: "Gate".into(),
                        quantity: SignalQuantity::Logic,
                        unit: "1".into(),
                        kind: "discrete".into(),
                    },
                    samples: vec![
                        WaveformSample {
                            time: 0.0,
                            side: SampleSide::Continuous,
                            value: 0.0,
                        },
                        WaveformSample {
                            time: 1e-6,
                            side: SampleSide::Left,
                            value: 0.0,
                        },
                        WaveformSample {
                            time: 1e-6,
                            side: SampleSide::Right,
                            value: 1.0,
                        },
                        WaveformSample {
                            time: 4e-6,
                            side: SampleSide::Left,
                            value: 1.0,
                        },
                        WaveformSample {
                            time: 4e-6,
                            side: SampleSide::Right,
                            value: 0.0,
                        },
                        WaveformSample {
                            time: 10e-6,
                            side: SampleSide::Continuous,
                            value: 0.0,
                        },
                    ],
                },
            ],
            events: Vec::new(),
            analytical_reference: None,
        };

        let preview = handle_l2_preview_short_window(
            Some(&ds),
            &json!({ "startTime": 0.5e-6, "endTime": 5.0e-6, "gateSignalId": "gate" }),
        );
        assert_eq!(preview["openLoopReplay"], true);
        assert_eq!(preview["gateTransitions"].as_array().unwrap().len(), 2);
        assert_eq!(preview["gateTransitions"][0]["side"], "right");

        let ops = ProjectOps::default();
        let l2 = handle_l2_run_short_window(
            Some(&ds),
            &ops,
            &json!({ "startTime": 0.5e-6, "endTime": 5.0e-6, "gateSignalId": "gate", "tempC": 125.0 }),
        );
        assert_eq!(l2["openLoopReplay"], true);
        assert_eq!(l2["openLoopLabel"], OPEN_LOOP_REPLAY_LABEL);
        assert_eq!(l2["source"], "approximation");
        assert_eq!(l2["convergenceStatus"], "notRun");
        assert!(l2["metrics"]["vdsPeakV"].as_f64().unwrap() > 400.0);
        assert!(l2["metrics"]["eOnJ"].as_f64().unwrap() > 0.0);
    }

    #[test]
    fn double_pulse_error_omits_eval_config_from_metrics() {
        let tmp = tempdir().unwrap();
        let bad_dpt = tmp.path().join("bad_dpt.json");
        fs::write(&bad_dpt, "{not valid json").unwrap();
        let ops = ProjectOps::default();
        let cfg = Launch::parse(
            ["--dev-url", "http://127.0.0.1:5173/", "--smoke"]
                .into_iter()
                .map(str::to_owned),
        )
        .unwrap();
        let res = handle_l2_load_double_pulse(&ops, &cfg, &json!({ "path": bad_dpt }));
        assert_eq!(res["runId"], "dpt_error");
        assert!(
            res["metrics"].is_null(),
            "metrics should be null on error: {res}"
        );
        assert!(!res["diagnostics"].as_array().unwrap().is_empty());
    }
}
