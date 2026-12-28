//! Multi-source frequency sweep overlay (`L0_analytical`, `L1_injection`,
//! `prototype_measured`), JSON/CSV import, `Hz <-> rad/s` conversion,
//! loop-sign alignment, contiguous-band phase unwrapping (never crossing gaps),
//! dual-amplitude retest validation, and all `-180° mod 360°` margins (A4b, V11).

use crate::{Diagnostic, Result, model_diff::read_safe_project_file};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{f64::consts::TAU, path::Path};

mod c4;
mod evidence;
pub use c4::{C4Sweep, HardwareStatus};
pub use evidence::{SweepComparison, SweepEvidence};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SourceKind {
    #[default]
    #[serde(rename = "L0_analytical")]
    L0Analytical,
    #[serde(rename = "L1_injection")]
    L1Injection,
    #[serde(rename = "prototype_measured")]
    PrototypeMeasured,
    /// 未声明 L1 电路的外部软件曲线，包括 C4 的固定对象软件注入。
    #[serde(rename = "software")]
    Software,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::L0Analytical => "L0_analytical",
            Self::L1Injection => "L1_injection",
            Self::PrototypeMeasured => "prototype_measured",
            Self::Software => "software",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim() {
            "L0_analytical" | "l0_analytical" | "L0" | "l0" => Some(Self::L0Analytical),
            "L1_injection" | "l1_injection" | "L1" | "l1" => Some(Self::L1Injection),
            "prototype_measured" | "measured" | "prototype" => Some(Self::PrototypeMeasured),
            "software" => Some(Self::Software),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FrequencyUnit {
    #[default]
    #[serde(rename = "Hz")]
    Hz,
    #[serde(rename = "rad/s")]
    RadS,
}

impl FrequencyUnit {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hz => "Hz",
            Self::RadS => "rad/s",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PhaseUnit {
    #[default]
    Deg,
    Rad,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OperatingCondition {
    pub vin_v: Option<f64>,
    pub vout_v: Option<f64>,
    pub iout_a: Option<f64>,
    pub load_ohm: Option<f64>,
    pub switching_hz: Option<f64>,
    pub temp_c: Option<f64>,
    pub injection_point: Option<String>,
    pub return_point: Option<String>,
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub c4: Option<Box<C4Sweep>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Box<SweepEvidence>>,
}

// C4 缺测行不能填 0。JSON 的 null 在旧数值接口中仅用作无效点的哨兵，
// serde_json 将其写回 null；原始值及缺口理由始终保留在 c4.original 中。
fn nullable_sample<'de, D: serde::Deserializer<'de>>(de: D) -> std::result::Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(de)?.unwrap_or(f64::NAN))
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SweepPointInput {
    pub freq: f64,
    #[serde(deserialize_with = "nullable_sample")]
    pub mag_db: f64,
    #[serde(deserialize_with = "nullable_sample")]
    pub phase: f64,
    pub amplitude: Option<f64>,
    pub settled: Option<bool>,
    pub clipped: Option<bool>,
    pub unlocked: Option<bool>,
    pub mode_changed: Option<bool>,
    pub valid: Option<bool>,
    pub invalid_reason: Option<String>,
}

fn default_loop_sign() -> i8 {
    1
}
fn default_retest_tol_db() -> f64 {
    0.5
}
fn default_retest_tol_deg() -> f64 {
    5.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SweepCurveInput {
    pub curve_id: String,
    pub label: String,
    #[serde(default)]
    pub source_kind: SourceKind,
    #[serde(default)]
    pub frequency_unit: FrequencyUnit,
    #[serde(default)]
    pub phase_unit: PhaseUnit,
    #[serde(default = "default_loop_sign")]
    pub loop_sign: i8,
    #[serde(default = "default_retest_tol_db")]
    pub amplitude_retest_tol_db: f64,
    #[serde(default = "default_retest_tol_deg")]
    pub amplitude_retest_tol_deg: f64,
    #[serde(default)]
    pub operating_condition: OperatingCondition,
    #[serde(default)]
    pub points: Vec<SweepPointInput>,
    #[serde(default)]
    pub retest_points: Vec<SweepPointInput>,
}

impl Default for SweepCurveInput {
    fn default() -> Self {
        Self {
            curve_id: String::new(),
            label: String::new(),
            source_kind: SourceKind::L0Analytical,
            frequency_unit: FrequencyUnit::Hz,
            phase_unit: PhaseUnit::Deg,
            loop_sign: 1,
            amplitude_retest_tol_db: 0.5,
            amplitude_retest_tol_deg: 5.0,
            operating_condition: OperatingCondition::default(),
            points: Vec::new(),
            retest_points: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SweepImportRequest {
    pub path: Option<String>,
    pub content_text: Option<String>,
    pub format: Option<String>,
    pub source_kind: Option<SourceKind>,
    pub label: Option<String>,
    pub curve_id: Option<String>,
    pub frequency_unit: Option<FrequencyUnit>,
    pub phase_unit: Option<PhaseUnit>,
    pub loop_sign: Option<i8>,
    pub operating_condition: Option<OperatingCondition>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedSweepPoint {
    pub omega_rad_s: f64,
    pub freq_hz: f64,
    #[serde(deserialize_with = "nullable_sample")]
    pub mag_db: f64,
    #[serde(deserialize_with = "nullable_sample")]
    pub phase_deg: f64,
    #[serde(deserialize_with = "nullable_sample")]
    pub normalized_phase_deg: f64,
    pub band_index: usize,
    pub valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidBand {
    pub band_index: usize,
    pub start_rad_s: f64,
    pub end_rad_s: f64,
    pub start_hz: f64,
    pub end_hz: f64,
    pub point_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingBand {
    pub start_rad_s: f64,
    pub end_rad_s: f64,
    pub start_hz: f64,
    pub end_hz: f64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrossoverMargin {
    pub kind: String,
    pub omega_rad_s: f64,
    pub freq_hz: f64,
    pub mag_db: f64,
    pub phase_deg: f64,
    pub phase_margin_deg: Option<f64>,
    pub gain_margin_db: Option<f64>,
    pub band_index: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzedSweepCurve {
    pub curve_id: String,
    pub label: String,
    pub source_kind: SourceKind,
    pub loop_sign: i8,
    pub operating_condition: OperatingCondition,
    pub valid_points: Vec<NormalizedSweepPoint>,
    pub invalid_points: Vec<NormalizedSweepPoint>,
    pub valid_bands: Vec<ValidBand>,
    pub missing_bands: Vec<MissingBand>,
    pub crossovers: Vec<CrossoverMargin>,
    pub primary_gain_crossover_rad_s: Option<f64>,
    pub primary_phase_margin_deg: Option<f64>,
    pub primary_phase_crossover_rad_s: Option<f64>,
    pub primary_gain_margin_db: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SweepOverlayResult {
    pub ok: bool,
    pub display_freq_unit: FrequencyUnit,
    pub curves: Vec<AnalyzedSweepCurve>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comparisons: Vec<SweepComparison>,
    pub diagnostics: Vec<Diagnostic>,
}

fn parse_bool_token(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

fn apply_kv_metadata(meta: &mut SweepCurveInput, key: &str, val: &str) {
    let k = key.trim().to_ascii_lowercase();
    let v = val.trim();
    match k.as_str() {
        "curveid" | "curve_id" => meta.curve_id = v.to_owned(),
        "label" | "name" => meta.label = v.to_owned(),
        "sourcekind" | "source_kind" => {
            if let Some(sk) = SourceKind::parse_str(v) {
                meta.source_kind = sk;
            }
        }
        "frequencyunit" | "frequency_unit" | "frequnit" => {
            if v.eq_ignore_ascii_case("rad/s") || v.eq_ignore_ascii_case("rad_s") {
                meta.frequency_unit = FrequencyUnit::RadS;
            } else if v.eq_ignore_ascii_case("hz") {
                meta.frequency_unit = FrequencyUnit::Hz;
            }
        }
        "phaseunit" | "phase_unit" => {
            if v.eq_ignore_ascii_case("rad") {
                meta.phase_unit = PhaseUnit::Rad;
            } else if v.eq_ignore_ascii_case("deg") {
                meta.phase_unit = PhaseUnit::Deg;
            }
        }
        "loopsign" | "loop_sign" => {
            if let Ok(s) = v.parse::<i8>() {
                meta.loop_sign = if s < 0 { -1 } else { 1 };
            }
        }
        "vinv" | "vin_v" | "vin" => meta.operating_condition.vin_v = v.parse().ok(),
        "voutv" | "vout_v" | "vout" => meta.operating_condition.vout_v = v.parse().ok(),
        "iouta" | "iout_a" | "iout" => meta.operating_condition.iout_a = v.parse().ok(),
        "loadohm" | "load_ohm" | "rload" => meta.operating_condition.load_ohm = v.parse().ok(),
        "switchinghz" | "switching_hz" | "fsw" => {
            meta.operating_condition.switching_hz = v.parse().ok();
        }
        "tempc" | "temp_c" | "temp" => meta.operating_condition.temp_c = v.parse().ok(),
        "injectionpoint" | "injection_point" => {
            meta.operating_condition.injection_point = Some(v.to_owned());
        }
        "returnpoint" | "return_point" => {
            meta.operating_condition.return_point = Some(v.to_owned());
        }
        "note" => meta.operating_condition.note = Some(v.to_owned()),
        _ => {}
    }
}

fn parse_csv_curve(text: &str, stem: &str) -> Result<SweepCurveInput> {
    let mut curve = SweepCurveInput {
        curve_id: if stem.is_empty() {
            "csv_curve".into()
        } else {
            stem.to_owned()
        },
        label: if stem.is_empty() {
            "导入的 CSV 曲线".into()
        } else {
            stem.to_owned()
        },
        ..Default::default()
    };

    let mut freq_unit_from_meta = false;
    let mut phase_unit_from_meta = false;
    let mut header_line: Option<Vec<String>> = None;
    let mut data_lines: Vec<(usize, Vec<String>)> = Vec::new();

    for (line_idx, raw_line) in text.lines().enumerate() {
        let trimmed = raw_line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() {
            continue;
        }
        if let Some(comment) = trimmed.strip_prefix('#') {
            let comment = comment.trim();
            if let Some((k, v)) = comment.split_once('=').or_else(|| comment.split_once(':')) {
                let kl = k.trim().to_ascii_lowercase();
                if matches!(kl.as_str(), "frequencyunit" | "frequency_unit" | "frequnit") {
                    freq_unit_from_meta = true;
                }
                if matches!(kl.as_str(), "phaseunit" | "phase_unit") {
                    phase_unit_from_meta = true;
                }
                apply_kv_metadata(&mut curve, k, v);
            }
            continue;
        }
        let cols: Vec<String> = trimmed
            .split(',')
            .map(|c| c.trim().trim_matches('"').to_owned())
            .collect();
        if header_line.is_none() {
            header_line = Some(cols);
        } else {
            data_lines.push((line_idx + 1, cols));
        }
    }

    let headers =
        header_line.ok_or_else(|| Diagnostic::new("sweep.csv_empty", "CSV 扫频文件缺少表头。"))?;
    let lower_headers: Vec<String> = headers.iter().map(|h| h.to_ascii_lowercase()).collect();

    let find_col = |aliases: &[&str]| -> Option<usize> {
        lower_headers
            .iter()
            .position(|h| aliases.iter().any(|a| h == a))
    };

    let freq_col = find_col(&[
        "freq",
        "freq_hz",
        "frequency_hz",
        "frequency",
        "omega_rad_s",
        "omega",
    ])
    .ok_or_else(|| {
        Diagnostic::new(
            "sweep.csv_missing_column",
            "缺少频率列（freq、freq_hz、omega_rad_s 或 omega）。",
        )
    })?;
    if !freq_unit_from_meta {
        curve.frequency_unit = if lower_headers[freq_col].starts_with("omega") {
            FrequencyUnit::RadS
        } else {
            FrequencyUnit::Hz
        };
    }

    let mag_col = find_col(&["mag_db", "gain_db", "mag", "gain"]).ok_or_else(|| {
        Diagnostic::new(
            "sweep.csv_missing_column",
            "缺少幅值列（mag_db 或 gain_db）。",
        )
    })?;

    let phase_col = find_col(&["phase", "phase_deg", "phase_rad"]).ok_or_else(|| {
        Diagnostic::new(
            "sweep.csv_missing_column",
            "缺少相位列（phase、phase_deg 或 phase_rad）。",
        )
    })?;
    if !phase_unit_from_meta {
        curve.phase_unit = if lower_headers[phase_col] == "phase_rad" {
            PhaseUnit::Rad
        } else {
            PhaseUnit::Deg
        };
    }

    let amp_col = find_col(&["amplitude", "amp"]);
    let retest_mag_col = find_col(&["retest_mag_db", "retest_gain_db"]);
    let retest_phase_col = find_col(&["retest_phase", "retest_phase_deg"]);
    let settled_col = find_col(&["settled"]);
    let clipped_col = find_col(&["clipped"]);
    let unlocked_col = find_col(&["unlocked"]);
    let mode_col = find_col(&["mode_changed", "modechanged"]);
    let valid_col = find_col(&["valid"]);
    let reason_col = find_col(&["invalid_reason", "invalidreason", "reason"]);

    for (line_no, cols) in data_lines {
        let get = |idx: usize| cols.get(idx).map(String::as_str).unwrap_or("").trim();
        let freq: f64 = get(freq_col).parse().map_err(|_| {
            Diagnostic::new(
                "sweep.csv_parse_error",
                format!("CSV 第 {line_no} 行的频率无效。"),
            )
        })?;
        let mag_db: f64 = get(mag_col).parse().map_err(|_| {
            Diagnostic::new(
                "sweep.csv_parse_error",
                format!("CSV 第 {line_no} 行的幅值无效。"),
            )
        })?;
        let phase: f64 = get(phase_col).parse().map_err(|_| {
            Diagnostic::new(
                "sweep.csv_parse_error",
                format!("CSV 第 {line_no} 行的相位无效。"),
            )
        })?;
        let amplitude = amp_col.and_then(|c| get(c).parse::<f64>().ok());
        let settled = settled_col.and_then(|c| parse_bool_token(get(c)));
        let clipped = clipped_col.and_then(|c| parse_bool_token(get(c)));
        let unlocked = unlocked_col.and_then(|c| parse_bool_token(get(c)));
        let mode_changed = mode_col.and_then(|c| parse_bool_token(get(c)));
        let valid = valid_col.and_then(|c| parse_bool_token(get(c)));
        let invalid_reason = reason_col
            .map(get)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        curve.points.push(SweepPointInput {
            freq,
            mag_db,
            phase,
            amplitude,
            settled,
            clipped,
            unlocked,
            mode_changed,
            valid,
            invalid_reason,
        });

        if let (Some(rmc), Some(rpc)) = (retest_mag_col, retest_phase_col) {
            let rm = get(rmc);
            let rp = get(rpc);
            if !rm.is_empty()
                && !rp.is_empty()
                && let (Ok(rmag), Ok(rph)) = (rm.parse::<f64>(), rp.parse::<f64>())
            {
                curve.retest_points.push(SweepPointInput {
                    freq,
                    mag_db: rmag,
                    phase: rph,
                    ..Default::default()
                });
            }
        }
    }

    Ok(curve)
}

/// 原单曲线调用方不得静默丢弃 C4 同文件内的其他曲线。
pub fn import_sweep_curve(req: &SweepImportRequest) -> Result<SweepCurveInput> {
    let mut curves = import_sweep_curves(req)?;
    if curves.len() != 1 {
        return Err(Diagnostic::new(
            "sweep.multiple_curves",
            "此文件包含多条扫频曲线，请使用多曲线导入接口。",
        ));
    }
    Ok(curves.remove(0))
}

/// 同一份 C4 报告的曲线须一起校验并导入，不接受表单默认值改写来源或单位。
pub fn import_sweep_curves(req: &SweepImportRequest) -> Result<Vec<SweepCurveInput>> {
    let text = if let Some(ref content) = req.content_text {
        content.clone()
    } else if let Some(ref path_str) = req.path {
        let p = Path::new(path_str);
        if p.is_absolute() {
            if !p.is_file() {
                return Err(Diagnostic::new(
                    "sweep.file_not_found",
                    format!("找不到扫频文件：{}", p.display()),
                ));
            }
            std::fs::read_to_string(p)
                .map_err(|e| Diagnostic::new("sweep.io_error", e.to_string()))?
        } else {
            read_safe_project_file(Path::new("."), path_str)
                .map_err(|e| Diagnostic::new("sweep.io_error", e))?
        }
    } else {
        return Err(Diagnostic::new(
            "sweep.empty_input",
            "请提供扫频文件路径或文本内容。",
        ));
    };

    let stem = req
        .path
        .as_deref()
        .and_then(|p| Path::new(p).file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("imported_sweep");

    let format = req
        .format
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| {
            if let Some(ref p) = req.path
                && p.to_ascii_lowercase().ends_with(".csv")
            {
                "csv".into()
            } else if text
                .trim_start_matches('\u{feff}')
                .trim_start()
                .starts_with(['{', '['])
            {
                "json".into()
            } else {
                "csv".into()
            }
        });

    let mut curve = match format.as_str() {
        "json" => {
            let val: Value = ddea_project::parse_json(text.as_bytes()).map_err(|e| {
                Diagnostic::new("sweep.json_invalid", format!("扫频 JSON 无效：{e}"))
            })?;
            if let Some(result) = evidence::import(&val) {
                return result.map(|c| vec![c]);
            }
            if let Some(curves) = c4::import(&val) {
                return curves;
            }
            let curve_val = if val.get("curve").is_some() {
                &val["curve"]
            } else {
                &val
            };
            let mut c: SweepCurveInput =
                serde_json::from_value(curve_val.clone()).map_err(|e| {
                    Diagnostic::new("sweep.json_schema", format!("扫频曲线结构无效：{e}"))
                })?;
            if c.curve_id.trim().is_empty() {
                c.curve_id = stem.to_owned();
            }
            if c.label.trim().is_empty() {
                c.label = stem.to_owned();
            }
            c
        }
        "csv" => parse_csv_curve(&text, stem)?,
        other => {
            return Err(Diagnostic::new(
                "sweep.unsupported_format",
                format!("不支持扫频格式“{other}”，请使用 JSON 或 CSV。"),
            ));
        }
    };

    if curve.operating_condition.evidence.is_some() {
        evidence::verify(&curve)?;
        return Ok(vec![curve]);
    }
    if let Some(trace) = &curve.operating_condition.c4 {
        trace.analyze(&curve)?;
        return Ok(vec![curve]);
    }
    // Explicit request overrides take precedence over file/CSV header defaults.
    if let Some(sk) = req.source_kind {
        curve.source_kind = sk;
    }
    if let Some(ref id) = req.curve_id
        && !id.trim().is_empty()
    {
        curve.curve_id = id.clone();
    }
    if let Some(ref label) = req.label
        && !label.trim().is_empty()
    {
        curve.label = label.clone();
    }
    if let Some(fu) = req.frequency_unit {
        curve.frequency_unit = fu;
    }
    if let Some(pu) = req.phase_unit {
        curve.phase_unit = pu;
    }
    if let Some(ls) = req.loop_sign {
        curve.loop_sign = if ls < 0 { -1 } else { 1 };
    }
    if let Some(ref oc) = req.operating_condition {
        if oc.vin_v.is_some() {
            curve.operating_condition.vin_v = oc.vin_v;
        }
        if oc.vout_v.is_some() {
            curve.operating_condition.vout_v = oc.vout_v;
        }
        if oc.iout_a.is_some() {
            curve.operating_condition.iout_a = oc.iout_a;
        }
        if oc.load_ohm.is_some() {
            curve.operating_condition.load_ohm = oc.load_ohm;
        }
        if oc.switching_hz.is_some() {
            curve.operating_condition.switching_hz = oc.switching_hz;
        }
        if oc.temp_c.is_some() {
            curve.operating_condition.temp_c = oc.temp_c;
        }
        if oc.injection_point.is_some() {
            curve.operating_condition.injection_point = oc.injection_point.clone();
        }
        if oc.return_point.is_some() {
            curve.operating_condition.return_point = oc.return_point.clone();
        }
        if oc.note.is_some() {
            curve.operating_condition.note = oc.note.clone();
        }
    }

    Ok(vec![curve])
}

pub fn normalize_phase_mod_360(deg: f64) -> f64 {
    let mut p = deg.rem_euclid(360.0);
    if p >= 0.0 {
        p -= 360.0;
    }
    // Keep exact -360.0 / 0.0 boundary clean in [-360.0, 0.0)
    if (p + 360.0).abs() < 1e-12 {
        0.0 - 360.0
    } else {
        p
    }
}

fn wrapped_phase_diff_deg(a: f64, b: f64) -> f64 {
    let mut d = (a - b).rem_euclid(360.0);
    if d > 180.0 {
        d -= 360.0;
    }
    d.abs()
}

fn analyze_single_curve(curve: &SweepCurveInput) -> (AnalyzedSweepCurve, Vec<Diagnostic>) {
    let loop_sign = if curve.loop_sign < 0 { -1 } else { 1 };
    let to_omega = |f: f64| match curve.frequency_unit {
        FrequencyUnit::Hz => f * TAU,
        FrequencyUnit::RadS => f,
    };
    let to_deg = |ph: f64| {
        let base = match curve.phase_unit {
            PhaseUnit::Deg => ph,
            PhaseUnit::Rad => ph.to_degrees(),
        };
        if loop_sign < 0 { base + 180.0 } else { base }
    };

    #[derive(Clone)]
    struct RawNorm {
        omega: f64,
        freq_hz: f64,
        mag_db: f64,
        phase_deg: f64,
        valid: bool,
        reason: Option<String>,
    }

    let retest_norm: Vec<(f64, f64, f64, Option<String>)> = curve
        .retest_points
        .iter()
        .filter(|r| {
            r.freq.is_finite() && r.freq > 0.0 && r.mag_db.is_finite() && r.phase.is_finite()
        })
        .map(|r| {
            let reason = if r.clipped == Some(true) {
                Some("saturated".into())
            } else if r.unlocked == Some(true) {
                Some("unlocked".into())
            } else if r.mode_changed == Some(true) {
                Some("mode_changed".into())
            } else {
                None
            };
            (to_omega(r.freq), r.mag_db, to_deg(r.phase), reason)
        })
        .collect();

    let mut raw_points: Vec<RawNorm> = Vec::with_capacity(curve.points.len());
    for pt in &curve.points {
        if !pt.freq.is_finite() || pt.freq <= 0.0 {
            raw_points.push(RawNorm {
                omega: 0.0,
                freq_hz: 0.0,
                mag_db: pt.mag_db,
                phase_deg: pt.phase,
                valid: false,
                reason: Some("invalid_frequency".into()),
            });
            continue;
        }
        let omega = to_omega(pt.freq);
        let freq_hz = omega / TAU;
        let phase_deg = to_deg(pt.phase);
        let mut reason = pt.invalid_reason.clone().filter(|s| !s.trim().is_empty());
        let mut valid = pt.valid.unwrap_or(true);

        if !pt.mag_db.is_finite() || !phase_deg.is_finite() {
            valid = false;
            reason.get_or_insert_with(|| "non_finite".into());
        } else if pt.clipped == Some(true) {
            valid = false;
            reason.get_or_insert_with(|| "saturated".into());
        } else if pt.unlocked == Some(true) {
            valid = false;
            reason.get_or_insert_with(|| "unlocked".into());
        } else if pt.mode_changed == Some(true) {
            valid = false;
            reason.get_or_insert_with(|| "mode_changed".into());
        } else if pt.settled == Some(false) {
            valid = false;
            reason.get_or_insert_with(|| "unsettled".into());
        } else if !valid {
            reason.get_or_insert_with(|| "invalid".into());
        }

        // Dual-amplitude retest check
        if valid
            && !retest_norm.is_empty()
            && let Some((_, r_mag, r_ph, r_reason)) = retest_norm
                .iter()
                .find(|(rw, _, _, _)| (*rw - omega).abs() <= 0.005 * omega)
        {
            if let Some(rr) = r_reason {
                valid = false;
                reason = Some(rr.clone());
            } else if (pt.mag_db - *r_mag).abs() > curve.amplitude_retest_tol_db
                || wrapped_phase_diff_deg(phase_deg, *r_ph) > curve.amplitude_retest_tol_deg
            {
                valid = false;
                reason = Some("amplitude_mismatch".into());
            }
        }

        raw_points.push(RawNorm {
            omega,
            freq_hz,
            mag_db: pt.mag_db,
            phase_deg,
            valid,
            reason,
        });
    }

    raw_points.sort_by(|a, b| a.omega.total_cmp(&b.omega));

    // Estimate median step ratio across valid adjacent pairs for missing-band gap detection.
    let mut step_ratios: Vec<f64> = raw_points
        .windows(2)
        .filter(|w| w[0].valid && w[1].valid && w[0].omega > 0.0 && w[1].omega > w[0].omega)
        .map(|w| w[1].omega / w[0].omega)
        .collect();
    step_ratios.sort_by(f64::total_cmp);
    let median_ratio = if step_ratios.is_empty() {
        1.5
    } else {
        step_ratios[step_ratios.len() / 2]
    };

    let mut valid_points: Vec<NormalizedSweepPoint> = Vec::new();
    let mut invalid_points: Vec<NormalizedSweepPoint> = Vec::new();
    let mut valid_bands: Vec<ValidBand> = Vec::new();
    let mut missing_bands: Vec<MissingBand> = Vec::new();
    let mut crossovers: Vec<CrossoverMargin> = Vec::new();

    // Partition raw_points into contiguous valid bands separated by invalid-point gaps or >3x step gaps.
    let mut band_groups: Vec<Vec<RawNorm>> = Vec::new();
    let mut current_band: Vec<RawNorm> = Vec::new();
    let mut pending_gap_reasons: Vec<String> = Vec::new();
    let mut last_valid_omega: Option<f64> = None;

    for pt in raw_points {
        if !pt.valid {
            let r = pt.reason.clone().unwrap_or_else(|| "invalid".into());
            if !current_band.is_empty() {
                last_valid_omega = current_band.last().map(|p| p.omega);
                band_groups.push(std::mem::take(&mut current_band));
            }
            if !pending_gap_reasons.contains(&r) {
                pending_gap_reasons.push(r.clone());
            }
            invalid_points.push(NormalizedSweepPoint {
                omega_rad_s: pt.omega,
                freq_hz: pt.freq_hz,
                mag_db: pt.mag_db,
                phase_deg: pt.phase_deg,
                normalized_phase_deg: normalize_phase_mod_360(pt.phase_deg),
                band_index: 0,
                valid: false,
                reason: Some(r),
            });
            continue;
        }

        if let Some(prev_w) = last_valid_omega.take()
            && pt.omega > prev_w
        {
            let reason = if pending_gap_reasons.is_empty() {
                "missing_interval".into()
            } else {
                pending_gap_reasons.join("+")
            };
            missing_bands.push(MissingBand {
                start_rad_s: prev_w,
                end_rad_s: pt.omega,
                start_hz: prev_w / TAU,
                end_hz: pt.omega / TAU,
                reason,
            });
            pending_gap_reasons.clear();
        } else if let Some(prev) = current_band.last()
            && prev.omega > 0.0
        {
            let ratio = pt.omega / prev.omega;
            let is_step_gap = ratio > 3.0 * median_ratio
                || (median_ratio > 1.01 && ratio > 2.0 && ratio.ln() > 3.5 * median_ratio.ln());
            if is_step_gap {
                let start_w = prev.omega;
                band_groups.push(std::mem::take(&mut current_band));
                missing_bands.push(MissingBand {
                    start_rad_s: start_w,
                    end_rad_s: pt.omega,
                    start_hz: start_w / TAU,
                    end_hz: pt.omega / TAU,
                    reason: "frequency_gap".into(),
                });
            }
        }
        pending_gap_reasons.clear();
        current_band.push(pt);
    }
    if !current_band.is_empty() {
        band_groups.push(current_band);
    }

    // Unwrap phase strictly within each contiguous valid band and compute all crossovers.
    for (band_index, group) in band_groups.into_iter().enumerate() {
        if group.is_empty() {
            continue;
        }
        let mut band_points: Vec<NormalizedSweepPoint> = Vec::with_capacity(group.len());
        let mut prev_unwrapped: Option<f64> = None;

        for pt in group {
            let unwrapped = match prev_unwrapped {
                None => pt.phase_deg,
                Some(prev) => {
                    let mut delta = pt.phase_deg - prev;
                    delta -= 360.0 * (delta / 360.0).round();
                    prev + delta
                }
            };
            prev_unwrapped = Some(unwrapped);
            band_points.push(NormalizedSweepPoint {
                omega_rad_s: pt.omega,
                freq_hz: pt.freq_hz,
                mag_db: pt.mag_db,
                phase_deg: unwrapped,
                normalized_phase_deg: normalize_phase_mod_360(unwrapped),
                band_index,
                valid: true,
                reason: None,
            });
        }

        let first = band_points.first().unwrap();
        let last = band_points.last().unwrap();
        valid_bands.push(ValidBand {
            band_index,
            start_rad_s: first.omega_rad_s,
            end_rad_s: last.omega_rad_s,
            start_hz: first.freq_hz,
            end_hz: last.freq_hz,
            point_count: band_points.len(),
        });

        for pair in band_points.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if a.omega_rad_s <= 0.0 || b.omega_rad_s <= a.omega_rad_s {
                continue;
            }
            let log_span = (b.omega_rad_s / a.omega_rad_s).ln();

            // 0 dB Gain Crossover(s)
            if ((a.mag_db >= 0.0 && b.mag_db < 0.0)
                || (a.mag_db <= 0.0 && b.mag_db > 0.0)
                || (b.mag_db == 0.0 && a.mag_db != 0.0))
                && (b.mag_db - a.mag_db).abs() > 1e-15
            {
                let frac = (0.0 - a.mag_db) / (b.mag_db - a.mag_db);
                if frac == 0.0 && a.omega_rad_s != first.omega_rad_s {
                    continue;
                }
                let w_gc = (a.omega_rad_s.ln() + frac * log_span).exp();
                let ph_gc = a.phase_deg + frac * (b.phase_deg - a.phase_deg);
                let norm_ph = normalize_phase_mod_360(ph_gc);
                crossovers.push(CrossoverMargin {
                    kind: "gain_0db".into(),
                    omega_rad_s: w_gc,
                    freq_hz: w_gc / TAU,
                    mag_db: 0.0,
                    phase_deg: norm_ph,
                    phase_margin_deg: Some(180.0 + norm_ph),
                    gain_margin_db: None,
                    band_index,
                });
            }

            // All -180° (mod 360°) Phase Crossovers inside this contiguous band
            let lo_ph = a.phase_deg.min(b.phase_deg);
            let hi_ph = a.phase_deg.max(b.phase_deg);
            let k_min = ((lo_ph + 180.0) / 360.0).ceil() as i64;
            let k_max = ((hi_ph + 180.0) / 360.0).floor() as i64;
            if (b.phase_deg - a.phase_deg).abs() > 1e-15 {
                for k in k_min..=k_max {
                    let target = -180.0 + 360.0 * (k as f64);
                    let frac = (target - a.phase_deg) / (b.phase_deg - a.phase_deg);
                    if (0.0..=1.0).contains(&frac) {
                        // Avoid duplicate when hitting exact intermediate vertex (skip frac == 0 except first)
                        if frac == 0.0 && a.omega_rad_s != first.omega_rad_s {
                            continue;
                        }
                        let w_pc = (a.omega_rad_s.ln() + frac * log_span).exp();
                        let mag_pc = a.mag_db + frac * (b.mag_db - a.mag_db);
                        crossovers.push(CrossoverMargin {
                            kind: "phase_neg180".into(),
                            omega_rad_s: w_pc,
                            freq_hz: w_pc / TAU,
                            mag_db: mag_pc,
                            phase_deg: -180.0,
                            phase_margin_deg: None,
                            gain_margin_db: Some(-mag_pc),
                            band_index,
                        });
                    }
                }
            }
        }

        valid_points.extend(band_points);
    }

    finish_curve(
        curve,
        loop_sign,
        valid_points,
        invalid_points,
        valid_bands,
        missing_bands,
        crossovers,
    )
}

fn finish_curve(
    curve: &SweepCurveInput,
    loop_sign: i8,
    valid_points: Vec<NormalizedSweepPoint>,
    invalid_points: Vec<NormalizedSweepPoint>,
    valid_bands: Vec<ValidBand>,
    missing_bands: Vec<MissingBand>,
    mut crossovers: Vec<CrossoverMargin>,
) -> (AnalyzedSweepCurve, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    crossovers.sort_by(|a, b| a.omega_rad_s.total_cmp(&b.omega_rad_s));
    if valid_points.is_empty() {
        diags.push(Diagnostic::new(
            "sweep.no_valid_points",
            format!("曲线“{}”没有有效频点。", curve.label),
        ));
    }

    let first_gain = crossovers.iter().find(|c| c.kind == "gain_0db");
    let first_phase = crossovers.iter().find(|c| c.kind == "phase_neg180");

    let analyzed = AnalyzedSweepCurve {
        curve_id: curve.curve_id.clone(),
        label: curve.label.clone(),
        source_kind: curve.source_kind,
        loop_sign,
        operating_condition: curve.operating_condition.clone(),
        valid_points,
        invalid_points,
        valid_bands,
        missing_bands,
        primary_gain_crossover_rad_s: first_gain.map(|c| c.omega_rad_s),
        primary_phase_margin_deg: first_gain.and_then(|c| c.phase_margin_deg),
        primary_phase_crossover_rad_s: first_phase.map(|c| c.omega_rad_s),
        primary_gain_margin_db: first_phase.and_then(|c| c.gain_margin_db),
        crossovers,
    };

    (analyzed, diags)
}

/// Normalize, align, unwrap per contiguous band, exclude invalid/retest-mismatch points,
/// and compute all 0 dB and -180° (mod 360°) stability margins across curves.
pub fn analyze_sweep_overlay(
    curves: &[SweepCurveInput],
    display_freq_unit: FrequencyUnit,
) -> SweepOverlayResult {
    let mut analyzed = Vec::with_capacity(curves.len());
    let mut diagnostics = Vec::new();
    for c in curves {
        if c.operating_condition.evidence.is_some()
            && let Err(diag) = evidence::verify(c)
        {
            diagnostics.push(diag);
            continue;
        }
        let (res, ds) = if let Some(trace) = &c.operating_condition.c4 {
            match trace.analyze(c) {
                Ok(result) => result,
                Err(diag) => {
                    diagnostics.push(diag);
                    continue;
                }
            }
        } else {
            analyze_single_curve(c)
        };
        analyzed.push(res);
        diagnostics.extend(ds);
    }
    let ok = !analyzed.is_empty()
        && diagnostics.is_empty()
        && analyzed.iter().all(|c| !c.valid_points.is_empty());
    SweepOverlayResult {
        ok,
        display_freq_unit,
        comparisons: evidence::compare(&analyzed),
        curves: analyzed,
        diagnostics,
    }
}
