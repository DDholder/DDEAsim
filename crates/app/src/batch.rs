//! Headless batch suite specification, dependency-aware execution, deterministic
//! `caseId` sorting, resource statistics (median/P95/peak memory/output bytes),
//! and incomplete/failed guard (A4d-2, V10).

use crate::{
    Diagnostic, EnergyBreakdown, EnergyConfig, Result, RunDiagnosticEntry, StatisticalWindow,
    ThdConfig, ThdResult, WaveformDataset, compute_energy_breakdown, compute_signal_metrics,
    compute_thd, default_statistical_window, load_run_directory, load_waveform_fixture,
    lower_composite_run,
};
use ddea_project::read_project;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

mod p4;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BatchCaseSpec {
    pub case_id: String,
    pub project_path: String,
    pub overrides: BTreeMap<String, f64>,
    pub seed: Option<i128>,
    pub depends_on_case_id: Option<String>,
    pub thd_signal_id: Option<String>,
    pub fundamental_hz: Option<f64>,
    pub waveform_path: Option<String>,
    pub energy_config: Option<EnergyConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BatchSuiteSpec {
    pub batch_id: Option<String>,
    pub title: Option<String>,
    pub max_concurrency: Option<usize>,
    pub cases: Vec<BatchCaseSpec>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BatchSolverStats {
    pub accepted_steps: u64,
    pub rejected_steps: u64,
    pub root_events: u64,
    pub lu_factorizations: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BatchCaseMetrics {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vout_mean: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vout_rms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thd_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub efficiency: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vds_peak_v: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_energy_j: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_energy_j: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explicit_loss_energy_j: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta_stored_energy_j: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance_residual_j: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fundamental_amplitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resample_rate_hz: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harmonic_count: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BatchCaseResult {
    pub case_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_executed_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depends_on_case_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    pub parameters: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i128>,
    // 调度尝试与求解记录的 ID、目录不同。runDir 仅供既有运行记录下钻。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub study: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_loop: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub simulated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waveform_path: Option<PathBuf>,
    pub elapsed_ms: f64,
    pub peak_memory_bytes: u64,
    pub output_bytes: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub output_unavailable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub solver_stats: Option<BatchSolverStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics: Option<BatchCaseMetrics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thd_result: Option<ThdResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy_breakdown: Option<EnergyBreakdown>,
    pub diagnostics: Vec<RunDiagnosticEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BatchSummary {
    pub schema_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<f64>,
    pub batch_id: String,
    pub title: String,
    pub total_cases: usize,
    pub completed_count: usize,
    pub failed_count: usize,
    pub cancelled_count: usize,
    pub not_executed_count: usize,
    pub all_passed: bool,
    pub median_elapsed_ms: f64,
    pub p95_elapsed_ms: f64,
    pub max_peak_memory_bytes: u64,
    pub total_output_bytes: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub output_unavailable: bool,
    pub cases: Vec<BatchCaseResult>,
    pub diagnostics: Vec<RunDiagnosticEntry>,
}

fn current_process_memory_bytes() -> u64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct ProcessMemoryCounters {
            cb: u32,
            page_fault_count: u32,
            peak_working_set_size: usize,
            working_set_size: usize,
            quota_peak_paged_pool_usage: usize,
            quota_paged_pool_usage: usize,
            quota_peak_non_paged_pool_usage: usize,
            quota_non_paged_pool_usage: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut core::ffi::c_void;
        }
        #[link(name = "psapi")]
        unsafe extern "system" {
            fn GetProcessMemoryInfo(
                process: *mut core::ffi::c_void,
                ppsmem_counters: *mut ProcessMemoryCounters,
                cb: u32,
            ) -> i32;
        }
        unsafe {
            let handle = GetCurrentProcess();
            let mut counters = core::mem::zeroed::<ProcessMemoryCounters>();
            counters.cb = core::mem::size_of::<ProcessMemoryCounters>() as u32;
            if GetProcessMemoryInfo(handle, &mut counters, counters.cb) != 0 {
                return counters
                    .peak_working_set_size
                    .max(counters.working_set_size) as u64;
            }
        }
    }
    0 // 未采集，不能用固定估计值冒充工作集。
}

/// Recompute deterministic `caseId`-sorted summary statistics and `allPassed` guard.
pub fn finalize_batch_summary(
    batch_id: impl Into<String>,
    title: impl Into<String>,
    mut cases: Vec<BatchCaseResult>,
    diagnostics: Vec<RunDiagnosticEntry>,
) -> BatchSummary {
    cases.sort_by(|a, b| a.case_id.cmp(&b.case_id));

    let total_cases = cases.len();
    let mut completed_count = 0usize;
    let mut failed_count = 0usize;
    let mut cancelled_count = 0usize;
    let mut not_executed_count = 0usize;
    let mut max_peak_memory_bytes = 0u64;
    let mut total_output_bytes = Some(0u64);
    let mut executed_elapsed = Vec::new();

    for c in &cases {
        match c.status.as_str() {
            "completed" => {
                completed_count += 1;
                executed_elapsed.push(c.elapsed_ms);
            }
            "failed" => {
                failed_count += 1;
                executed_elapsed.push(c.elapsed_ms);
            }
            "cancelled" => cancelled_count += 1,
            "not_executed" => not_executed_count += 1,
            _ => failed_count += 1,
        }
        max_peak_memory_bytes = max_peak_memory_bytes.max(c.peak_memory_bytes);
        total_output_bytes = total_output_bytes
            .filter(|_| !c.output_unavailable)
            .and_then(|n| n.checked_add(c.output_bytes));
    }

    executed_elapsed.sort_unstable_by(f64::total_cmp);
    let median_elapsed_ms = if executed_elapsed.is_empty() {
        0.0
    } else if executed_elapsed.len().is_multiple_of(2) {
        let m = executed_elapsed.len() / 2;
        executed_elapsed[m - 1].midpoint(executed_elapsed[m])
    } else {
        executed_elapsed[executed_elapsed.len() / 2]
    };
    // 与平台验收脚本一致，取第 ceil(0.95 * n) 个观测值。
    let n = executed_elapsed.len();
    let p95_elapsed_ms = if n == 0 {
        0.0
    } else {
        executed_elapsed[n - n / 20 - 1]
    };

    let all_passed =
        completed_count > 0 && failed_count == 0 && cancelled_count == 0 && not_executed_count == 0;

    BatchSummary {
        schema_version: "1.0".into(),
        batch_id: batch_id.into(),
        title: title.into(),
        total_cases,
        completed_count,
        failed_count,
        cancelled_count,
        not_executed_count,
        all_passed,
        median_elapsed_ms,
        p95_elapsed_ms,
        max_peak_memory_bytes,
        total_output_bytes: total_output_bytes.unwrap_or_default(),
        output_unavailable: total_output_bytes.is_none(),
        cases,
        diagnostics,
        ..Default::default()
    }
}

impl BatchSummary {
    pub(crate) fn recomputed(self) -> Self {
        Self {
            source_format: self.source_format,
            elapsed_ms: self.elapsed_ms,
            ..finalize_batch_summary(self.batch_id, self.title, self.cases, self.diagnostics)
        }
    }
}

fn dir_byte_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut sum = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            sum = sum.saturating_add(dir_byte_size(&p));
        } else if let Ok(meta) = entry.metadata() {
            sum = sum.saturating_add(meta.len());
        }
    }
    sum
}

fn resolve_case_path(base_dir: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_dir.join(p)
    }
}

fn populate_waveform_metrics(
    ds: &WaveformDataset,
    spec: &BatchCaseSpec,
    out: &mut BatchCaseResult,
) {
    let mut metrics = out.metrics.take().unwrap_or_default();
    if let Some(win) = default_statistical_window(ds) {
        if let Some(vout_sig) = ds
            .find_signal("vout")
            .or_else(|| ds.find_signal("v_out"))
            .or_else(|| ds.find_signal("v_ac"))
            .or_else(|| ds.signals.first())
            && let Ok(sm) = compute_signal_metrics(vout_sig, &win)
        {
            metrics.vout_mean = Some(sm.mean);
            metrics.vout_rms = Some(sm.rms);
        }
        if let Some(vds_sig) = ds.find_signal("vds").or_else(|| ds.find_signal("v_ds"))
            && let Ok(sm) = compute_signal_metrics(vds_sig, &win)
        {
            metrics.vds_peak_v = Some(sm.max);
        }
    }

    if let Some(ref thd_sig_id) = spec.thd_signal_id
        && let Some(sig) = ds.find_signal(thd_sig_id)
    {
        let f0 = spec.fundamental_hz.unwrap_or(50.0);
        let t_start = sig.samples.first().map_or(0.0, |s| s.time);
        let t_end = sig.samples.last().map_or(0.0, |s| s.time);
        let max_cycles = (((t_end - t_start) * f0).floor() as usize).max(1);
        let cycle_count = 10usize.min(max_cycles);
        let steady_start_time = (t_end - (cycle_count as f64) / f0).max(t_start);
        let cfg = ThdConfig {
            fundamental_hz: f0,
            steady_start_time,
            cycle_count,
            min_harmonic: 2,
            max_harmonic: 40,
            resample_rate_hz: 0.0,
            antialias_strategy: "cell_average_boxcar".into(),
        };
        match compute_thd(sig, &cfg) {
            Ok(thd) => {
                metrics.thd_percent = Some(thd.thd_percent);
                metrics.fundamental_amplitude = Some(thd.fundamental_amplitude);
                metrics.resample_rate_hz = Some(thd.resample_rate_hz);
                metrics.harmonic_count = Some(thd.harmonic_rms.len());
                out.thd_result = Some(thd);
            }
            Err(d) => {
                out.diagnostics.push(RunDiagnosticEntry::from(d));
            }
        }
    }

    if let Some(ref ecfg) = spec.energy_config {
        match compute_energy_breakdown(ds, ecfg) {
            Ok(eb) => {
                metrics.efficiency = Some(eb.efficiency);
                metrics.input_energy_j = Some(eb.input_energy_j);
                metrics.output_energy_j = Some(eb.output_energy_j);
                metrics.explicit_loss_energy_j = Some(eb.explicit_loss_energy_j);
                metrics.delta_stored_energy_j = Some(eb.delta_stored_energy_j);
                metrics.balance_residual_j = Some(eb.balance_residual_j);
                out.energy_breakdown = Some(eb);
            }
            Err(d) => {
                out.diagnostics.push(RunDiagnosticEntry::from(d));
            }
        }
    } else if let Some(win) = default_statistical_window(ds) {
        // Auto-detect standard pin/pout or (vin, iin) / (vout, iout) channels if present
        let has_p = ds.find_signal("pin").is_some() && ds.find_signal("pout").is_some();
        let has_vi = ds.find_signal("vin").is_some()
            && ds.find_signal("iin").is_some()
            && ds.find_signal("vout").is_some()
            && ds.find_signal("iout").is_some();
        if has_p || has_vi {
            let mut auto_cfg = EnergyConfig {
                window: StatisticalWindow::new(win.start_time, win.end_time),
                ..Default::default()
            };
            if has_p {
                auto_cfg.inputs.push(crate::PowerChannelSpec {
                    power_signal_id: "pin".into(),
                    ..Default::default()
                });
                auto_cfg.outputs.push(crate::PowerChannelSpec {
                    power_signal_id: "pout".into(),
                    ..Default::default()
                });
                if ds.find_signal("ploss").is_some() {
                    auto_cfg.losses.push(crate::PowerChannelSpec {
                        power_signal_id: "ploss".into(),
                        ..Default::default()
                    });
                }
            } else {
                auto_cfg.inputs.push(crate::PowerChannelSpec {
                    voltage_signal_id: "vin".into(),
                    current_signal_id: "iin".into(),
                    ..Default::default()
                });
                auto_cfg.outputs.push(crate::PowerChannelSpec {
                    voltage_signal_id: "vout".into(),
                    current_signal_id: "iout".into(),
                    ..Default::default()
                });
            }
            if let Ok(eb) = compute_energy_breakdown(ds, &auto_cfg) {
                metrics.efficiency = Some(eb.efficiency);
                metrics.input_energy_j = Some(eb.input_energy_j);
                metrics.output_energy_j = Some(eb.output_energy_j);
                metrics.explicit_loss_energy_j = Some(eb.explicit_loss_energy_j);
                metrics.delta_stored_energy_j = Some(eb.delta_stored_energy_j);
                metrics.balance_residual_j = Some(eb.balance_residual_j);
                out.energy_breakdown = Some(eb);
            }
        }
    }

    out.metrics = Some(metrics);
}

/// Execute a single batch case headlessly (P2 run dir, waveform fixture with
/// THD/energy analysis, or `.ddec`/`.ddea` lowering check).
pub fn run_batch_case(base_dir: &Path, spec: &BatchCaseSpec) -> BatchCaseResult {
    let t0 = Instant::now();
    let mut parameters: BTreeMap<String, Value> = spec
        .overrides
        .iter()
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect();
    if let Some(f0) = spec.fundamental_hz {
        parameters
            .entry("fundamentalHz".into())
            .or_insert(json!(f0));
    }

    let mut result = BatchCaseResult {
        case_id: spec.case_id.clone(),
        status: "failed".into(),
        depends_on_case_id: spec.depends_on_case_id.clone(),
        parameters,
        seed: spec.seed,
        ..Default::default()
    };

    let target_path = resolve_case_path(base_dir, &spec.project_path);

    if target_path.is_dir() && target_path.join("manifest.json").is_file() {
        let run = load_run_directory(&target_path);
        result.run_dir = Some(target_path.clone());
        result.output_bytes = dir_byte_size(&target_path);
        result.diagnostics = run.diagnostics.clone();
        if run.ok && run.is_complete {
            result.status = "completed".into();
            populate_waveform_metrics(&run.dataset, spec, &mut result);
        } else {
            result.status = if run.manifest.status == "cancelled" {
                "cancelled".into()
            } else {
                "failed".into()
            };
            if result.diagnostics.is_empty() {
                result.diagnostics.push(RunDiagnosticEntry::new(
                    "error",
                    "batch.run_incomplete",
                    format!("运行记录目录不完整：{}", target_path.display()),
                ));
            }
        }
    } else if target_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
    {
        match load_waveform_fixture(&target_path) {
            Ok(ds) => {
                result.waveform_path = Some(target_path.clone());
                result.output_bytes = fs::metadata(&target_path).map(|m| m.len()).unwrap_or(0);
                result.status = "completed".into();
                result.diagnostics.push(RunDiagnosticEntry::new(
                    "info",
                    "batch.waveform_analysis",
                    "仅分析已有波形，未重新求解。",
                ));
                populate_waveform_metrics(&ds, spec, &mut result);
            }
            Err(d) => {
                result.diagnostics.push(RunDiagnosticEntry::from(d));
                result.status = "failed".into();
            }
        }
    } else {
        // Project file (.ddec / .ddea)
        match read_project(&target_path) {
            Ok(mut proj) => {
                if !spec.overrides.is_empty()
                    && let Some(insts) = proj.document["instances"].as_array_mut()
                    && let Some(first) = insts.first_mut()
                {
                    for (k, v) in &spec.overrides {
                        first["overrides"][k] = json!(v);
                    }
                }
                match lower_composite_run(&proj) {
                    Ok(_) => {
                        result.status = "not_executed".into();
                        result.not_executed_reason =
                            Some("仅完成工程转换，未执行求解。请加载平台批量结果。".into());
                        if let Some(ref wp) = spec.waveform_path {
                            let wpath = resolve_case_path(base_dir, wp);
                            if let Ok(ds) = load_waveform_fixture(&wpath) {
                                result.waveform_path = Some(wpath);
                                populate_waveform_metrics(&ds, spec, &mut result);
                            }
                        }
                    }
                    Err(d) => {
                        result.diagnostics.push(RunDiagnosticEntry::from(d));
                        result.status = "failed".into();
                    }
                }
            }
            Err(e) => {
                result.diagnostics.push(RunDiagnosticEntry::new(
                    "error",
                    "batch.project_read",
                    format!("读取工程失败：{}：{e}", target_path.display()),
                ));
                result.status = "failed".into();
            }
        }
    }

    result.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    result.peak_memory_bytes = current_process_memory_bytes();
    result
}

/// Run an entire batch suite with bounded concurrency (`maxConcurrency` clamped 1..4),
/// upstream dependency tracking (`not_executed` on failed/cancelled parent),
/// cancellation support, and strict `caseId` ordering.
pub fn run_batch_suite(
    base_dir: &Path,
    suite: &BatchSuiteSpec,
    cancel: Option<&AtomicBool>,
    on_update: Option<&(dyn Fn(&BatchSummary) + Sync)>,
) -> BatchSummary {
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
    let max_workers = suite.max_concurrency.unwrap_or(2).clamp(1, 4);

    let known_ids: BTreeSet<String> = suite.cases.iter().map(|c| c.case_id.clone()).collect();
    let results_map: Mutex<BTreeMap<String, BatchCaseResult>> = Mutex::new(BTreeMap::new());
    let mut pending: Vec<BatchCaseSpec> = suite.cases.clone();
    pending.sort_by(|a, b| a.case_id.cmp(&b.case_id));

    let emit_progress = || {
        if let Some(cb) = on_update {
            let guard = results_map.lock().unwrap();
            let list: Vec<BatchCaseResult> = guard.values().cloned().collect();
            let summary = finalize_batch_summary(batch_id.clone(), title.clone(), list, Vec::new());
            cb(&summary);
        }
    };

    while !pending.is_empty() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            let mut guard = results_map.lock().unwrap();
            let mut remaining = std::mem::take(&mut pending);
            while !remaining.is_empty() {
                let mut deferred = Vec::new();
                let mut progressed = false;
                for spec in remaining {
                    let (resolved, status, reason) = match spec.depends_on_case_id.as_deref() {
                        None => (
                            true,
                            "cancelled".to_owned(),
                            Some("用户已取消批量任务。".to_owned()),
                        ),
                        Some(dep) if !known_ids.contains(dep) => (
                            true,
                            "not_executed".to_owned(),
                            Some(format!("找不到前置工况 {dep}。")),
                        ),
                        Some(dep) => match guard.get(dep) {
                            Some(parent) if parent.status != "completed" => (
                                true,
                                "not_executed".to_owned(),
                                Some(format!("前置工况 {dep} 未完成，终态为 {}。", parent.status)),
                            ),
                            Some(_) => (
                                true,
                                "cancelled".to_owned(),
                                Some("用户已取消批量任务。".to_owned()),
                            ),
                            None => (false, String::new(), None),
                        },
                    };
                    if resolved {
                        progressed = true;
                        guard.insert(
                            spec.case_id.clone(),
                            BatchCaseResult {
                                case_id: spec.case_id,
                                status,
                                not_executed_reason: reason,
                                depends_on_case_id: spec.depends_on_case_id,
                                seed: spec.seed,
                                ..Default::default()
                            },
                        );
                    } else {
                        deferred.push(spec);
                    }
                }
                if !progressed {
                    for spec in deferred {
                        guard.insert(
                            spec.case_id.clone(),
                            BatchCaseResult {
                                case_id: spec.case_id,
                                status: "not_executed".into(),
                                not_executed_reason: Some("工况之间存在循环依赖。".into()),
                                depends_on_case_id: spec.depends_on_case_id,
                                seed: spec.seed,
                                ..Default::default()
                            },
                        );
                    }
                    break;
                }
                remaining = deferred;
            }
            drop(guard);
            emit_progress();
            break;
        }

        let mut ready: Vec<BatchCaseSpec> = Vec::new();
        let mut next_pending: Vec<BatchCaseSpec> = Vec::new();
        let mut blocked_now: Vec<BatchCaseResult> = Vec::new();

        {
            let guard = results_map.lock().unwrap();
            for spec in pending {
                match spec.depends_on_case_id {
                    None => ready.push(spec),
                    Some(ref dep) => {
                        if !known_ids.contains(dep) {
                            blocked_now.push(BatchCaseResult {
                                case_id: spec.case_id,
                                status: "not_executed".into(),
                                not_executed_reason: Some(format!("找不到前置工况 {dep}。")),
                                depends_on_case_id: spec.depends_on_case_id,
                                seed: spec.seed,
                                ..Default::default()
                            });
                        } else if let Some(parent_res) = guard.get(dep) {
                            if parent_res.status == "completed" {
                                ready.push(spec);
                            } else {
                                blocked_now.push(BatchCaseResult {
                                    case_id: spec.case_id,
                                    status: "not_executed".into(),
                                    not_executed_reason: Some(format!(
                                        "前置工况 {dep} 未完成，终态为 {}。",
                                        parent_res.status
                                    )),
                                    depends_on_case_id: spec.depends_on_case_id,
                                    seed: spec.seed,
                                    ..Default::default()
                                });
                            }
                        } else {
                            next_pending.push(spec);
                        }
                    }
                }
            }
        }

        if !blocked_now.is_empty() {
            let mut guard = results_map.lock().unwrap();
            for r in blocked_now {
                guard.insert(r.case_id.clone(), r);
            }
            drop(guard);
            emit_progress();
        }

        if ready.is_empty() {
            // Remaining pending cases form a dependency cycle -> mark not_executed.
            if !next_pending.is_empty() {
                let mut guard = results_map.lock().unwrap();
                for spec in next_pending {
                    guard.insert(
                        spec.case_id.clone(),
                        BatchCaseResult {
                            case_id: spec.case_id,
                            status: "not_executed".into(),
                            not_executed_reason: Some("工况之间存在循环依赖。".into()),
                            depends_on_case_id: spec.depends_on_case_id,
                            seed: spec.seed,
                            ..Default::default()
                        },
                    );
                }
                drop(guard);
                emit_progress();
            }
            break;
        }

        for chunk in ready.chunks(max_workers) {
            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(chunk.len());
                for spec in chunk {
                    handles.push(scope.spawn(move || {
                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                            BatchCaseResult {
                                case_id: spec.case_id.clone(),
                                status: "cancelled".into(),
                                not_executed_reason: Some("用户已取消批量任务。".into()),
                                depends_on_case_id: spec.depends_on_case_id.clone(),
                                seed: spec.seed,
                                ..Default::default()
                            }
                        } else {
                            run_batch_case(base_dir, spec)
                        }
                    }));
                }
                let mut guard = results_map.lock().unwrap();
                for h in handles {
                    let res = h.join().unwrap();
                    guard.insert(res.case_id.clone(), res);
                }
            });
            emit_progress();
        }

        pending = next_pending;
    }

    let final_cases: Vec<BatchCaseResult> =
        results_map.into_inner().unwrap().into_values().collect();
    finalize_batch_summary(batch_id, title, final_cases, Vec::new())
}

/// 导入 P4 终态报告、A4 预录摘要，或运行旧版 A4 离线分析套件。
pub fn load_batch_summary(path: &Path) -> Result<BatchSummary> {
    if !path.is_file() {
        return Err(Diagnostic::new(
            "batch.file_not_found",
            format!("找不到批量文件：{}", path.display()),
        ));
    }
    let text = fs::read_to_string(path)
        .map_err(|e| Diagnostic::new("batch.io_error", format!("读取批量文件失败：{e}")))?;
    let val: Value = ddea_project::parse_json(text.as_bytes())
        .map_err(|e| Diagnostic::new("batch.json_invalid", format!("批量 JSON 无效：{e}")))?;
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    if val.get("format").is_some()
        || val.get("maxParallel").is_some()
        || val.get("success").is_some()
    {
        return p4::import(val, base_dir);
    }

    let is_summary = val
        .get("cases")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.first()
                .is_some_and(|c| c.get("status").and_then(Value::as_str).is_some())
        });

    if is_summary {
        let mut parsed: BatchSummary = serde_json::from_value(val).map_err(|e| {
            Diagnostic::new("batch.schema_invalid", format!("批量摘要格式无效：{e}"))
        })?;
        for c in &mut parsed.cases {
            if let Some(ref mut rd) = c.run_dir
                && rd.is_relative()
            {
                *rd = base_dir.join(&*rd);
            }
            if let Some(ref mut wp) = c.waveform_path
                && wp.is_relative()
            {
                *wp = base_dir.join(&*wp);
            }
        }
        if parsed.batch_id.is_empty() {
            parsed.batch_id = "batch-summary".into();
        }
        if parsed.title.is_empty() {
            parsed.title = "批量摘要".into();
        }
        return Ok(parsed.recomputed());
    }

    let suite: BatchSuiteSpec = serde_json::from_value(val)
        .map_err(|e| Diagnostic::new("batch.schema_invalid", format!("批量套件格式无效：{e}")))?;
    Ok(run_batch_suite(base_dir, &suite, None, None))
}
