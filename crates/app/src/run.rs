//! Offline record reader. No path in a run directory is opened for writing.
use super::*;
use ddea_project::{read_json, verify_snapshot};
mod formal;
pub(crate) mod p2;
pub use p2::LiveWaveformReader;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunDiagnosticEntry {
    pub severity: String,
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub instance_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pointer: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source_location: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub residual: Option<f64>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub components: Value,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub suggestion: String,
}
impl RunDiagnosticEntry {
    pub fn new(severity: &str, code: &str, message: impl Into<String>) -> Self {
        Self {
            severity: severity.into(),
            code: code.into(),
            message: message.into(),
            ..Default::default()
        }
    }
}
impl std::fmt::Display for RunDiagnosticEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for RunDiagnosticEntry {}
impl From<Diagnostic> for RunDiagnosticEntry {
    fn from(d: Diagnostic) -> Self {
        Self {
            severity: "error".into(),
            code: d.code,
            pointer: d.pointer,
            message: d.message,
            ..Default::default()
        }
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecordedEnergyMetrics {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<EnergyConfig>,
    #[serde(flatten)]
    pub breakdown: EnergyBreakdown,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordedMetrics {
    pub schema_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statistical_window: Option<StatisticalWindow>,
    pub signals: BTreeMap<String, SignalMetrics>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub thd: BTreeMap<String, ThdResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy: Option<RecordedEnergyMetrics>,
}
pub type MetricsJsonData = RecordedMetrics;
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunManifestInfo {
    pub format: String,
    pub run_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub workload: String,
    #[serde(skip_serializing)]
    pub engine_version: String,
    #[serde(skip_serializing)]
    pub toolchain: String,
    pub digest: String,
    #[serde(skip_serializing)]
    pub project_root: String,
    #[serde(skip_serializing)]
    pub simulated: bool,
    pub status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub termination_reason: String,
    #[serde(skip_serializing)]
    pub last_commit_seq: Option<u64>,
    #[serde(skip_serializing)]
    pub published_prefix_seq: Option<u64>,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDirectoryResult {
    pub run_dir: PathBuf,
    #[serde(flatten)]
    pub manifest: RunManifestInfo,
    pub ok: bool,
    pub simulated: bool,
    pub has_waveforms: bool,
    pub snapshot_valid: bool,
    pub is_complete: bool,
    pub inferred_crash: bool,
    #[serde(skip)]
    pub s_known: bool,
    pub last_commit_s: Option<u64>,
    pub verified_wave_seq: u64,
    pub verified_event_seq: u64,
    pub indexed_seq: u64,
    pub verified_prefix_d: u64,
    pub verified_block_count: u64,
    pub wave_gap_detected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_gap_block_seq: Option<u64>,
    pub has_partial_tail: bool,
    pub events_truncated_tail: bool,
    pub diagnostics_truncated_tail: bool,
    pub dictionary_invalid: bool,
    pub index_invalid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waves_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics_path: Option<PathBuf>,
    #[serde(skip)]
    pub dataset: WaveformDataset,
    pub diagnostics: Vec<RunDiagnosticEntry>,
    #[serde(rename = "metrics", skip_serializing_if = "Option::is_none")]
    pub recorded_metrics: Option<RecordedMetrics>,
    #[serde(skip)]
    pub snapshot_model: Value,
}
impl RunDirectoryResult {
    fn push(&mut self, severity: &str, code: &str, msg: impl Into<String>) {
        self.diagnostics
            .push(RunDiagnosticEntry::new(severity, code, msg));
    }
    fn clean(&self) -> bool {
        !self
            .diagnostics
            .iter()
            .any(|d| matches!(d.severity.as_str(), "error" | "fatal"))
    }
}
pub fn parse_metrics_json(text: &str) -> Result<RecordedMetrics> {
    let err =
        |p: &str| Diagnostic::new("run.metrics_invalid", format!("Invalid metrics at {p}")).at(p);
    let v = ddea_project::parse_json(text.as_bytes()).map_err(|_| err(""))?;
    if v["schemaVersion"] != "1.0" {
        return Err(err("/schemaVersion"));
    }
    let mut out: RecordedMetrics = serde_json::from_value(v.clone()).map_err(|_| err(""))?;
    for (p, w) in [
        ("/statisticalWindow", v.get("statisticalWindow")),
        ("/energy/config/window", v.pointer("/energy/config/window")),
    ] {
        if let Some(w) = w
            && !matches!((w["startTime"].as_f64(),w["endTime"].as_f64()),(Some(a),Some(b)) if a<b)
        {
            return Err(err(p));
        }
    }
    for id in out.signals.keys() {
        if ["mean", "rms", "min", "max"]
            .iter()
            .any(|k| !v["signals"][id][*k].is_number())
        {
            return Err(err(&format!("/signals/{id}")));
        }
    }
    for (id, t) in &mut out.thd {
        let m = &v["thd"][id];
        if [
            "fundamentalHz",
            "cycleCount",
            "minHarmonic",
            "maxHarmonic",
            "resampleRateHz",
            "fundamentalRms",
            "thdRatio",
        ]
        .iter()
        .any(|k| !m[*k].is_number())
            || t.fundamental_hz <= 0.
        {
            return Err(err(&format!("/thd/{id}")));
        }
        if m.get("windowStart").is_none() {
            t.window_start = t.steady_start_time;
        }
        if m.get("windowEnd").is_none() {
            t.window_end = t.steady_start_time + t.cycle_count as f64 / t.fundamental_hz;
        }
        if m.get("antialiasStrategy").is_none() {
            t.antialias_strategy = "cell_average_boxcar".into();
        }
        if m.get("fundamentalAmplitude").is_none() {
            t.fundamental_amplitude = t.fundamental_rms * std::f64::consts::SQRT_2;
        }
        if m.get("thdPercent").is_none() {
            t.thd_percent = t.thd_ratio * 100.;
        }
    }
    if let Some(e) = v.get("energy") {
        if [
            "windowStart",
            "windowEnd",
            "inputEnergyJ",
            "outputEnergyJ",
            "explicitLossEnergyJ",
            "storedEnergyStartJ",
            "storedEnergyEndJ",
            "deltaStoredEnergyJ",
            "balanceResidualJ",
            "efficiency",
        ]
        .iter()
        .any(|k| !e[*k].is_number())
        {
            return Err(err("/energy"));
        }
        if let Some(cfg) = e.get("config") {
            if cfg.get("window").is_none() {
                return Err(err("/energy/config/window"));
            }
            for item in cfg["storage"].as_array().into_iter().flatten() {
                if !item["kind"].is_string()
                    || !item["signalId"].is_string()
                    || !item["value"].is_number()
                {
                    return Err(err("/energy/config/storage"));
                }
            }
        }
    }
    Ok(out)
}
pub fn load_metrics_json(path: &Path) -> Result<RecordedMetrics> {
    parse_metrics_json(
        &fs::read_to_string(path)
            .map_err(|e| Diagnostic::new("run.metrics_invalid", e.to_string()))?,
    )
}

fn load_snapshot(out: &mut RunDirectoryResult) -> Result<Value> {
    let stored = read_json(out.run_dir.join("snapshot/input.json"))
        .map_err(|e| Diagnostic::new("run.snapshot_invalid", e.to_string()))?;
    out.snapshot_model = stored["model"].clone();
    let digest = &out.manifest.digest;
    if digest.len() != 64
        || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        || !stored["digest"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(digest))
    {
        return Err(Diagnostic::new(
            "run.snapshot_digest_mismatch",
            "Snapshot and manifest digest differ",
        )
        .at("/digest"));
    }
    ddea_project::validate_snapshot(&stored)
        .map_err(|e| Diagnostic::new("run.snapshot_invalid", e.to_string()))?;
    // After the frozen content has been validated, a change to the live project
    // is a warning for offline inspection (unlike replay, which requires a match).
    let root = Path::new(&out.manifest.project_root);
    if ddea_project::local_root(root)
        && root.is_dir()
        && let Err(e) = verify_snapshot(&stored, root)
    {
        if let Some(errors) = e.downcast_ref::<ddea_project::Diagnostics>() {
            for d in &errors.0 {
                let code = match d.code.as_str() {
                    "resource.changed" => "run.resource_changed",
                    "resource.missing" => "run.resource_missing",
                    _ => "run.resource_warning",
                };
                let mut warning = RunDiagnosticEntry::new("warning", code, &d.message);
                warning.pointer = d.pointer.clone();
                out.diagnostics.push(warning);
            }
        } else {
            out.push("warning", "run.resource_warning", e.to_string());
        }
    }
    out.snapshot_valid = true;
    Ok(stored)
}
fn diagnostics(out: &mut RunDirectoryResult) {
    let path = out.run_dir.join("diagnostics.jsonl");
    if !path.is_file() {
        return;
    }
    out.diagnostics_path = Some(path.clone());
    let Ok(bytes) = fs::read(path) else {
        out.push(
            "error",
            "run.diagnostics_corrupt",
            "Cannot read diagnostics",
        );
        return;
    };
    let mut lines = bytes
        .split(|&b| b == b'\n')
        .filter(|s| !s.trim_ascii().is_empty())
        .peekable();
    while let Some(line) = lines.next() {
        let parsed = ddea_project::parse_json(line)
            .ok()
            .filter(Value::is_object)
            .and_then(|v| serde_json::from_value::<RunDiagnosticEntry>(v).ok());
        if let Some(mut d) = parsed {
            if d.severity.is_empty() {
                d.severity = "info".into();
            }
            out.diagnostics.push(d);
        } else {
            if lines.peek().is_none() {
                out.diagnostics_truncated_tail = true;
                out.push(
                    "warning",
                    "run.diagnostics_truncated_tail",
                    "Truncated diagnostics tail",
                );
            } else {
                out.push(
                    "error",
                    "run.diagnostics_corrupt",
                    "Invalid diagnostics line",
                );
            }
            break;
        }
    }
}
fn load(out: &mut RunDirectoryResult) -> Result<()> {
    if !out.run_dir.is_dir() {
        return Err(Diagnostic::new(
            "run.dir_not_found",
            "Missing run directory",
        ));
    }
    let invalid = |s: String| Diagnostic::new("run.manifest_invalid", s);
    let manifest =
        read_json(out.run_dir.join("manifest.json")).map_err(|e| invalid(e.to_string()))?;
    if !matches!(
        manifest["format"].as_str(),
        Some("ddea.p2/1" | "ddea.p1.test/1" | "ddea.run/1")
    ) {
        return Err(
            Diagnostic::new("run.format_unsupported", "Unsupported run format").at("/format"),
        );
    }
    out.manifest = serde_json::from_value(manifest.clone()).map_err(|e| invalid(e.to_string()))?;
    out.simulated = out.manifest.simulated;
    if out.manifest.run_id.trim().is_empty()
        || !manifest["simulated"].is_boolean()
        || out.manifest.format == "ddea.p1.test/1" && out.simulated
    {
        return Err(invalid("Invalid runId or simulated field".into()));
    }
    match out.manifest.status.as_str() {
        "running" if out.manifest.format == "ddea.run/1" => {
            out.inferred_crash = true;
            out.push(
                "warning",
                "run.inferred_crash",
                "Offline run still marked running",
            );
        }
        "running" | "paused" | "completed" | "failed" | "cancelled" => {}
        _ => out.push("error", "run.status_invalid", "Invalid run status"),
    }
    let snapshot = load_snapshot(out);
    diagnostics(out);
    if out.manifest.format == "ddea.p2/1" {
        return p2::load(out, &manifest, &snapshot?);
    }
    if let Err(e) = snapshot {
        out.diagnostics.push(e.into());
    }
    if !out.simulated {
        out.is_complete = out.manifest.status == "completed" && out.snapshot_valid && out.clean();
        return Ok(());
    }
    out.last_commit_s = out.manifest.last_commit_seq;
    out.s_known = out.last_commit_s.is_some();
    formal::load(out);
    Ok(())
}
pub fn load_run_directory(dir: &Path) -> RunDirectoryResult {
    let mut out = RunDirectoryResult {
        run_dir: dir.into(),
        ..Default::default()
    };
    match load(&mut out) {
        Ok(()) => out.ok = true,
        Err(e) => out.diagnostics.push(e.into()),
    }
    out
}

pub fn compute_crc32(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut j = 0;
            while j < 8 {
                c = (c >> 1) ^ if c & 1 != 0 { 0xedb88320 } else { 0 };
                j += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    !bytes.iter().fold(u32::MAX, |crc, &x| {
        (crc >> 8) ^ TABLE[((crc as u8) ^ x) as usize]
    })
}
