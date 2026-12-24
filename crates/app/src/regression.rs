use super::*;
use std::fmt::Write;

#[derive(Debug, Clone)]
pub struct RunTarget {
    pub source_path: PathBuf,
    pub is_run_directory: bool,
    pub run_result: RunDirectoryResult,
}
impl std::ops::Deref for RunTarget {
    type Target = RunDirectoryResult;
    fn deref(&self) -> &Self::Target {
        &self.run_result
    }
}
impl RunTarget {
    pub fn from_dataset(dataset: WaveformDataset, path: PathBuf) -> Self {
        let manifest = RunManifestInfo {
            format: "ddea.fixture/1".into(),
            status: "completed".into(),
            run_id: dataset.fixture_id.clone(),
            ..Default::default()
        };
        let run_result = RunDirectoryResult {
            has_waveforms: !dataset.signals.is_empty(),
            is_complete: true,
            simulated: true,
            dataset,
            manifest,
            ok: true,
            ..Default::default()
        };
        Self {
            source_path: path,
            is_run_directory: false,
            run_result,
        }
    }
    pub fn from_run_directory(run_result: RunDirectoryResult) -> Self {
        Self {
            source_path: run_result.run_dir.clone(),
            is_run_directory: true,
            run_result,
        }
    }
    fn online(&self) -> Option<&RecordedMetrics> {
        self.recorded_metrics.as_ref()
    }
    fn recorded_window(&self) -> Option<StatisticalWindow> {
        self.online()?.statistical_window.clone()
    }
    fn path(&self, category: &str) -> PathBuf {
        if !self.is_run_directory {
            return self.source_path.clone();
        }
        match category {
            "run.incomplete" if self.wave_gap_detected => self.waves_dir.as_ref(),
            "run.incomplete" => self.diagnostics_path.as_ref(),
            "event.divergence" => self.events_path.as_ref(),
            s if s.starts_with("waveform.") => self.waves_dir.as_ref(),
            s if s.starts_with("metric.") => self.metrics_path.as_ref().or(self.waves_dir.as_ref()),
            _ => None,
        }
        .cloned()
        .unwrap_or_else(|| self.source_path.join("manifest.json"))
    }
    fn evidence(&self) -> Value {
        let mut e = json!({
            "sourcePath": self.source_path, "isRunDirectory": self.is_run_directory,
            "format": self.manifest.format, "runId": self.manifest.run_id,
            "digest": self.manifest.digest, "status": self.manifest.status,
            "hasWaveforms": self.has_waveforms, "isComplete": self.is_complete,
            "verifiedPrefixD": self.verified_prefix_d, "waveGapDetected": self.wave_gap_detected,
            "lastCommitS": self.last_commit_s, "diagnosticsPath": self.diagnostics_path,
            "wavesDir": self.waves_dir, "eventsPath": self.events_path, "metricsPath": self.metrics_path
        });
        if self.is_run_directory {
            e["simulated"] = json!(self.simulated);
        }
        if !self.manifest.workload.is_empty() {
            e["workload"] = json!(self.manifest.workload);
        }
        if !self.manifest.termination_reason.is_empty() {
            e["terminationReason"] = json!(self.manifest.termination_reason);
        }
        if let Some(n) = self.first_gap_block_seq {
            e["firstGapBlockSeq"] = json!(n);
        }
        e
    }
    fn issue(
        &self,
        category: &str,
        id: &str,
        metric: &str,
        msg: impl Into<String>,
        values: Option<(f64, f64, f64)>,
    ) -> RegressionExceedance {
        RegressionExceedance {
            category: category.into(),
            signal_id: id.into(),
            metric: metric.into(),
            message: msg.into(),
            expected: values.map(|v| v.0),
            actual: values.map(|v| v.1),
            tolerance: values.map(|v| v.2),
            evidence_path: self.path(category),
        }
    }
    fn incomplete(&self) -> RegressionExceedance {
        self.issue(
            "run.incomplete",
            "",
            "isComplete",
            format!(
                "Run directory incomplete (status={}, D={})",
                self.manifest.status, self.verified_prefix_d
            ),
            Some((1., 0., 0.)),
        )
    }
    fn thd(&self, id: &str, c: &ThdConfig) -> Result<ThdResult> {
        let series = self.dataset.find_signal(id).ok_or_else(|| {
            Diagnostic::new("thd.signal_missing", "Signal missing for THD").signal(id)
        })?;
        compute_thd(series, c)
    }
    fn online_checks(
        &self,
        fallback: &StatisticalWindow,
        tol: f64,
        issues: &mut Vec<RegressionExceedance>,
    ) -> Vec<OnlineCheck> {
        let mut checks = vec![];
        let Some(rm) = self.online() else {
            return checks;
        };
        let window = rm.statistical_window.as_ref().unwrap_or(fallback);
        for (id, online) in &rm.signals {
            let recalc = self
                .dataset
                .find_signal(id)
                .ok_or_else(|| Diagnostic::new("samples.empty", "Missing signal"))
                .and_then(|s| compute_signal_metrics(s, window));
            let actual = match recalc {
                Ok(m) => m.rms,
                Err(d) => {
                    issues.push(self.issue(
                        "metric.computation_failed",
                        id,
                        "rms_online_recalc",
                        d.message,
                        None,
                    ));
                    continue;
                }
            };
            let rel = relative_diff(online.rms, actual);
            checks.push(OnlineCheck {
                signal_id: id.clone(),
                online_rms: online.rms,
                recalc_rms: actual,
                rel_diff: rel,
                rtol: tol,
                within_tolerance: rel <= tol,
            });
            if rel > tol {
                issues.push(self.issue(
                    "metric.online_rms_recalc_exceeded",
                    id,
                    "rms_online_recalc",
                    format!("Online RMS mismatch for '{id}'"),
                    Some((online.rms, actual, tol * online.rms.abs().max(1e-30))),
                ));
            }
        }
        checks
    }
}
pub fn load_run_target(path: &Path) -> Result<RunTarget> {
    if path.is_dir() {
        let run = load_run_directory(path);
        if !run.ok {
            let issue = run
                .diagnostics
                .iter()
                .rev()
                .find(|d| matches!(d.severity.as_str(), "error" | "fatal"));
            return Err(issue.map_or_else(
                || Diagnostic::new("run.load_error", "Could not load run"),
                |d| Diagnostic::new(&d.code, &d.message).at(&d.pointer),
            ));
        }
        Ok(RunTarget::from_run_directory(run))
    } else {
        Ok(RunTarget::from_dataset(
            load_waveform_fixture(path)?,
            path.into(),
        ))
    }
}

#[derive(Debug, Clone)]
pub struct RegressionOptions {
    pub diff: DiffOptions,
    pub metric_rtol: f64,
    pub rms_recalc_rtol: f64,
    pub thd_rtol: f64,
    pub energy_atol: f64,
    pub energy_rtol: f64,
    pub steady_window: Option<StatisticalWindow>,
    pub thd_configs: BTreeMap<String, ThdConfig>,
    pub energy_config: Option<EnergyConfig>,
    pub check_online_metrics: bool,
    pub require_complete_runs: bool,
}
impl Default for RegressionOptions {
    fn default() -> Self {
        Self {
            diff: Default::default(),
            metric_rtol: 5e-3,
            rms_recalc_rtol: 1e-4,
            thd_rtol: 1e-4,
            energy_atol: 1e-6,
            energy_rtol: 5e-3,
            steady_window: None,
            thd_configs: BTreeMap::new(),
            energy_config: None,
            check_online_metrics: true,
            require_complete_runs: true,
        }
    }
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegressionExceedance {
    pub category: String,
    pub signal_id: String,
    pub metric: String,
    pub expected: Option<f64>,
    pub actual: Option<f64>,
    pub tolerance: Option<f64>,
    pub message: String,
    pub evidence_path: PathBuf,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct OnlineCheck {
    signal_id: String,
    online_rms: f64,
    recalc_rms: f64,
    rel_diff: f64,
    rtol: f64,
    within_tolerance: bool,
}
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricsComparisonSummary {
    pub computed: bool,
    pub window: Option<StatisticalWindow>,
    pub signals: Vec<Value>,
    pub thd: Vec<Value>,
    pub energy: Option<Value>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegressionReport {
    pub schema_version: String,
    pub report_type: String,
    pub passed: bool,
    #[serde(flatten)]
    pub diff: DiffReport,
    pub baseline: Value,
    pub candidate: Value,
    pub metrics_comparison: MetricsComparisonSummary,
    pub exceedances: Vec<RegressionExceedance>,
}

fn relative_diff(x: f64, y: f64) -> f64 {
    let diff = (x - y).abs();
    if x.abs() > 1e-15 {
        diff / x.abs()
    } else if diff <= 1e-15 {
        0.
    } else {
        diff / 1e-30
    }
}
fn comparison_window(
    a: &RunTarget,
    b: &RunTarget,
    o: &RegressionOptions,
) -> Option<StatisticalWindow> {
    o.steady_window
        .clone()
        .or_else(|| b.recorded_window())
        .or_else(|| a.recorded_window())
        .or_else(|| {
            let left = default_statistical_window(&a.dataset);
            let right = default_statistical_window(&b.dataset);
            if let (Some(l), Some(r)) = (&left, &right) {
                let start = l.start_time.max(r.start_time);
                let end = l.end_time.min(r.end_time);
                if end > start {
                    return Some(StatisticalWindow::new(start, end));
                }
            }
            left.or(right)
        })
}

/// Recompute offline metrics from raw samples, never from a decimated preview.
pub fn metrics_report(t: &RunTarget, o: &RegressionOptions) -> Result<Value> {
    if t.is_run_directory && !t.has_waveforms {
        return Err(Diagnostic::new(
            "run.no_waveforms",
            "Run directory contains no verified waveforms",
        ));
    }
    if t.dataset.signals.is_empty() {
        return Err(Diagnostic::new("samples.empty", "No signals"));
    }
    let w = o
        .steady_window
        .clone()
        .or_else(|| t.recorded_window())
        .or_else(|| default_statistical_window(&t.dataset))
        .ok_or_else(|| {
            Diagnostic::new("window.invalid", "Cannot determine statistical window")
                .at("/statisticalWindow")
        })?;
    let signals = compute_dataset_metrics(&t.dataset, &w)?;
    let mut thd = BTreeMap::new();
    for (id, c) in &o.thd_configs {
        thd.insert(id, t.thd(id, c)?);
    }
    let mut energy = None;
    let mut issues = vec![];
    let mut checks = vec![];
    if t.is_run_directory
        && !t.is_complete
        && (o.check_online_metrics || t.manifest.format == "ddea.p2/1")
    {
        let mut issue = t.incomplete();
        issue.evidence_path = t.source_path.clone();
        issues.push(issue);
    }
    if let Some(rm) = t.online() {
        for (id, res) in &rm.thd {
            if !thd.contains_key(id)
                && let Ok(value) = t.thd(id, &res.into())
            {
                thd.insert(id, value);
            }
        }
        if let Some(c) = rm.energy.as_ref().and_then(|e| e.config.as_ref()) {
            energy = compute_energy_breakdown(&t.dataset, c).ok();
        }
        if o.check_online_metrics {
            checks = t.online_checks(&w, o.rms_recalc_rtol, &mut issues);
        }
    } else if o.check_online_metrics {
        issues.push(t.issue(
            "metric.online_missing",
            "",
            "metrics.json",
            "No verified online signal metrics",
            None,
        ));
    }
    let mut result = json!({
        "ok": true, "passed": issues.is_empty(), "source": t.source_path,
        "isRunDirectory": t.is_run_directory, "isComplete": t.is_complete,
        "statisticalWindow": w, "signals": signals, "thd": thd, "energy": energy,
        "onlineChecks": checks, "exceedances": issues
    });
    if t.is_run_directory {
        result["format"] = json!(t.manifest.format);
        result["simulated"] = json!(t.simulated);
        result["verifiedPrefixD"] = json!(t.verified_prefix_d);
        result["lastCommitS"] = json!(t.last_commit_s);
        result["eventCount"] = json!(t.dataset.events.len());
        if !t.manifest.workload.is_empty() {
            result["workload"] = json!(t.manifest.workload);
        }
    }
    Ok(result)
}

fn signal_comparisons(
    a: &RunTarget,
    b: &RunTarget,
    o: &RegressionOptions,
    summary: &mut MetricsComparisonSummary,
    issues: &mut Vec<RegressionExceedance>,
) {
    let Some(w) = &summary.window else { return };
    summary.computed = true;
    for s in &a.dataset.signals {
        let id = &s.descriptor.id;
        let Some(y) = b.dataset.find_signal(id) else {
            continue;
        };
        let (x, y) = match (compute_signal_metrics(s, w), compute_signal_metrics(y, w)) {
            (Ok(x), Ok(y)) => (x, y),
            (Err(e), _) => {
                issues.push(a.issue("metric.computation_failed", id, "metrics", e.message, None));
                continue;
            }
            (_, Err(e)) => {
                issues.push(b.issue("metric.computation_failed", id, "metrics", e.message, None));
                continue;
            }
        };
        let peak = |m: &SignalMetrics| m.min.abs().max(m.max.abs());
        let (px, py) = (peak(&x), peak(&y));
        let atol = match s.descriptor.quantity {
            SignalQuantity::Voltage => o.diff.voltage_atol,
            SignalQuantity::Current => o.diff.current_atol,
            _ => o.diff.default_atol,
        };
        let mut ok = true;
        for (name, u, v) in [
            ("mean", x.mean, y.mean),
            ("rms", x.rms, y.rms),
            ("peak", px, py),
        ] {
            let tol = atol + o.metric_rtol * u.abs();
            if (v - u).abs() > tol {
                ok = false;
                issues.push(b.issue(
                    &format!("metric.{name}_exceeded"),
                    id,
                    name,
                    format!("{id}: {name} exceeded tolerance"),
                    Some((u, v, tol)),
                ));
            }
        }
        summary.signals.push(json!({
            "signalId": id, "unit": s.descriptor.unit, "baseline": x, "candidate": y,
            "baselinePeak": px, "candidatePeak": py,
            "meanRelDiff": relative_diff(x.mean,y.mean), "rmsRelDiff": relative_diff(x.rms,y.rms),
            "peakRelDiff": relative_diff(px,py), "withinTolerance": ok, "onlineRmsWithinTolerance": true
        }));
    }
    if o.check_online_metrics {
        for (target, field, rel) in [
            (a, "baselineOnline", "baselineOnlineRmsRelDiff"),
            (b, "candidateOnline", "onlineRmsRelDiff"),
        ] {
            for check in target.online_checks(w, o.rms_recalc_rtol, issues) {
                if let Some(row) = summary
                    .signals
                    .iter_mut()
                    .find(|r| r["signalId"] == check.signal_id)
                {
                    row[field] = json!(target.online().unwrap().signals[&check.signal_id]);
                    row[rel] = json!(check.rel_diff);
                    if field == "candidateOnline" {
                        row["onlineRmsWithinTolerance"] = json!(check.within_tolerance);
                    }
                }
            }
        }
    }
}
fn thd_comparisons(
    a: &RunTarget,
    b: &RunTarget,
    o: &RegressionOptions,
    summary: &mut MetricsComparisonSummary,
    issues: &mut Vec<RegressionExceedance>,
) {
    let mut configs = o.thd_configs.clone();
    let recorded = b.online().filter(|_| o.check_online_metrics);
    if let Some(rm) = recorded {
        for (id, res) in &rm.thd {
            configs.entry(id.clone()).or_insert_with(|| res.into());
        }
    }
    for (id, c) in configs {
        let (x, y) = match (a.thd(&id, &c), b.thd(&id, &c)) {
            (Ok(x), Ok(y)) => (x, y),
            (_, Err(e)) => {
                issues.push(b.issue("metric.computation_failed", &id, "thd", e.message, None));
                continue;
            }
            (Err(e), _) => {
                issues.push(a.issue("metric.computation_failed", &id, "thd", e.message, None));
                continue;
            }
        };
        let mut check = |u: f64, v: f64, category: &str| {
            let tol = 1e-12 + o.thd_rtol * u.abs();
            let ok = (v - u).abs() <= tol;
            if !ok {
                issues.push(b.issue(
                    category,
                    &id,
                    "thdRatio",
                    "THD exceeded tolerance",
                    Some((u, v, tol)),
                ));
            }
            ok
        };
        let ok = check(x.thd_ratio, y.thd_ratio, "metric.thd_exceeded");
        let mut row = json!({
            "signalId": id, "baseline": x, "candidate": y,
            "thdRelDiff": relative_diff(x.thd_ratio,y.thd_ratio),
            "withinTolerance": ok, "onlineThdWithinTolerance": true
        });
        if let Some(online) = recorded.and_then(|r| r.thd.get(&id))
            && let Ok(recalc) = b.thd(&id, &online.into())
        {
            row["candidateOnline"] = json!(online);
            row["onlineThdRelDiff"] = json!(relative_diff(online.thd_ratio, recalc.thd_ratio));
            row["onlineThdWithinTolerance"] = json!(check(
                online.thd_ratio,
                recalc.thd_ratio,
                "metric.online_thd_recalc_exceeded"
            ));
        }
        summary.thd.push(row);
        summary.computed = true;
    }
}
fn energy_comparison(
    a: &RunTarget,
    b: &RunTarget,
    o: &RegressionOptions,
    summary: &mut MetricsComparisonSummary,
    issues: &mut Vec<RegressionExceedance>,
) {
    let recorded = b
        .online()
        .filter(|_| o.check_online_metrics)
        .and_then(|r| r.energy.as_ref());
    let Some(config) = o
        .energy_config
        .as_ref()
        .or_else(|| recorded?.config.as_ref())
    else {
        return;
    };
    let (x, y) = match (
        compute_energy_breakdown(&a.dataset, config),
        compute_energy_breakdown(&b.dataset, config),
    ) {
        (Ok(x), Ok(y)) => (x, y),
        (_, Err(e)) => {
            issues.push(b.issue("metric.computation_failed", "", "energy", e.message, None));
            return;
        }
        (Err(e), _) => {
            issues.push(a.issue("metric.computation_failed", "", "energy", e.message, None));
            return;
        }
    };
    let mut check = |l: &EnergyBreakdown, r: &EnergyBreakdown, category: &str| {
        let mut ok = true;
        for (name, u, v) in [
            ("inputEnergyJ", l.input_energy_j, r.input_energy_j),
            ("outputEnergyJ", l.output_energy_j, r.output_energy_j),
            (
                "balanceResidualJ",
                l.balance_residual_j,
                r.balance_residual_j,
            ),
        ] {
            let tol = o.energy_atol + o.energy_rtol * u.abs();
            if (v - u).abs() > tol {
                ok = false;
                issues.push(b.issue(
                    category,
                    "",
                    name,
                    "Energy exceeded tolerance",
                    Some((u, v, tol)),
                ));
            }
        }
        ok
    };
    let mut row = json!({
        "baseline": x, "candidate": y,
        "inputDiff": (y.input_energy_j-x.input_energy_j).abs(),
        "outputDiff": (y.output_energy_j-x.output_energy_j).abs(),
        "residualDiff": (y.balance_residual_j-x.balance_residual_j).abs(),
        "withinTolerance": check(&x,&y,"metric.energy_exceeded"), "onlineEnergyWithinTolerance": true
    });
    if let Some(e) = recorded
        && let Some(c) = &e.config
        && let Ok(v) = compute_energy_breakdown(&b.dataset, c)
    {
        row["candidateOnline"] = json!(e.breakdown);
        row["onlineEnergyWithinTolerance"] = json!(check(
            &e.breakdown,
            &v,
            "metric.online_energy_recalc_exceeded"
        ));
    }
    summary.energy = Some(row);
    summary.computed = true;
}
pub fn run_regression(a: &RunTarget, b: &RunTarget, o: &RegressionOptions) -> RegressionReport {
    let mut issues = vec![];
    for t in [a, b] {
        if t.is_run_directory && !t.has_waveforms {
            issues.push(t.issue(
                "run.no_waveforms",
                "",
                "hasWaveforms",
                "Run has no verified waveforms",
                Some((1., 0., 0.)),
            ));
        }
    }
    if o.require_complete_runs {
        for t in [a, b] {
            if t.is_run_directory && !t.is_complete {
                issues.push(t.incomplete());
            }
        }
    }
    let diff = compare_runs(&a.dataset, &b.dataset, &o.diff);
    let div = &diff.first_divergence;
    if div.found {
        let target = if div.category == "event.missing" && a.events_path.is_some() {
            a
        } else {
            b
        };
        issues.push(target.issue("event.divergence", "", &div.category, &div.message, None));
    }
    for row in &diff.waveform_summary {
        if row.within_tolerance {
            continue;
        }
        let category = match row.status.as_str() {
            "exceeded" => "waveform.tolerance",
            "missing_in_candidate" | "missing_in_baseline" => "waveform.missing",
            _ => "waveform.mismatch",
        };
        let target = if row.status == "missing_in_candidate" && a.is_run_directory {
            a
        } else {
            b
        };
        issues.push(target.issue(
            category,
            &row.signal_id,
            "waveform",
            format!(
                "Waveform '{}' status={} maxAbsError={} rmsError={}",
                row.signal_id, row.status, row.max_abs_error, row.rms_error
            ),
            Some((0., row.max_abs_error, o.diff.rtol)),
        ));
    }
    let mut summary = MetricsComparisonSummary::default();
    if !a.dataset.signals.is_empty() && !b.dataset.signals.is_empty() {
        summary.window = comparison_window(a, b, o);
        signal_comparisons(a, b, o, &mut summary, &mut issues);
    }
    thd_comparisons(a, b, o, &mut summary, &mut issues);
    energy_comparison(a, b, o, &mut summary, &mut issues);
    RegressionReport {
        schema_version: "1.0".into(),
        report_type: "ddea.regression/1".into(),
        passed: diff.equivalent && issues.is_empty(),
        diff,
        baseline: a.evidence(),
        candidate: b.evidence(),
        metrics_comparison: summary,
        exceedances: issues,
    }
}
pub fn format_regression_report_text(r: &RegressionReport) -> String {
    let mut s = format_diff_report_text(&r.diff);
    s.push_str("METRICS COMPARISON\n");
    for row in &r.metrics_comparison.signals {
        let _ = writeln!(
            s,
            "  {}: meanRelDiff={} rmsRelDiff={} peakRelDiff={}",
            row["signalId"], row["meanRelDiff"], row["rmsRelDiff"], row["peakRelDiff"]
        );
    }
    s.push_str("EXCEEDANCES\n");
    for e in &r.exceedances {
        let _ = writeln!(
            s,
            "  [{}] {} ({})",
            e.category,
            e.message,
            e.evidence_path.display()
        );
    }
    let _ = writeln!(s, "PASSED: {}", r.passed);
    s
}
