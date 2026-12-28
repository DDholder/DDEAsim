//! C4 与 A4 共用控制层的单位、相位展开、断带和交越定义。只信任原始曲线，
//! 不从报告缓存的裕度、插值点或单档试验窗口恢复已排除的频点。
use super::*;
use ddea_control::measurement::{self as m, Curve, Quantity, Source};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HardwareStatus {
    Pending,
    Imported,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct C4Sweep {
    pub original: Curve,
    pub hardware_status: HardwareStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amplitude: Option<f64>,
}

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "sweep.c4_invalid",
        "C4 扫频记录无效，请核对成功状态、来源、工况、端口、测量定义、单位及严格递增的正频率。",
    )
}

fn original(value: &Value) -> Result<Curve> {
    serde_json::from_value(value.clone()).map_err(|_| invalid())
}

/// 原始外部记录、控制命令输入及两种命令输出均可直接导入。
pub(super) fn import(v: &Value) -> Option<Result<Vec<SweepCurveInput>>> {
    if v["format"] == "ddea.sweep/1" {
        return Some(Err(Diagnostic::new(
            "sweep.c4_request",
            "这是扫频配置，请先运行 ddea sweep，再导入输出的 JSON。",
        )));
    }
    if v["format"] == "ddea.response/1" {
        if v.as_object().is_some_and(|obj| {
            obj.keys()
                .any(|k| !matches!(k.as_str(), "format" | "software" | "hardware"))
        }) {
            return Some(Err(invalid()));
        }
        return Some(response(&v["software"], &v["hardware"]));
    }
    if v.get("source_id").is_some() {
        return Some(original(v).and_then(|curve| {
            let status = match curve.source {
                Source::Hardware => HardwareStatus::Imported,
                Source::Software => HardwareStatus::Pending,
            };
            Ok(vec![convert(curve, Origin::External, status)?])
        }));
    }
    if v.get("hardware_status").is_none()
        && v.get("injected").is_none()
        && v.get("comparison").is_none()
    {
        return None;
    }
    Some(match (v["ok"].as_bool(), v["hardware_status"].as_str()) {
        (Some(true), Some("pending")) if v.get("injected").is_some() => reference(v),
        (Some(true), Some("pending")) if v.get("comparison").is_none() => {
            response(&v["software"]["original"], &Value::Null)
        }
        (Some(true), Some("imported")) if v["comparison"]["hardware"]["original"].is_object() => {
            let pair = &v["comparison"];
            response(&pair["software"]["original"], &pair["hardware"]["original"])
        }
        _ => Err(invalid()),
    })
}

fn response(software: &Value, hardware: &Value) -> Result<Vec<SweepCurveInput>> {
    let software = original(software)?;
    if software.source != Source::Software {
        return Err(invalid());
    }
    if hardware.is_null() {
        return Ok(vec![convert(
            software,
            Origin::External,
            HardwareStatus::Pending,
        )?]);
    }
    let hardware = original(hardware)?;
    m::compare(&software, &hardware).map_err(|_| {
        Diagnostic::new(
            "sweep.c4_incompatible",
            "软件与样机曲线不可比。请核对来源、工况、注入点、返回点、测量定义及重叠的有效频带。",
        )
    })?;
    Ok(vec![
        convert(software, Origin::External, HardwareStatus::Imported)?,
        convert(hardware, Origin::External, HardwareStatus::Imported)?,
    ])
}

fn reference(v: &Value) -> Result<Vec<SweepCurveInput>> {
    let l0 = original(&v["l0"]["original"])?;
    let injected = original(&v["injected"]["original"])?;
    let amplitude = v["config"]["amplitude"]
        .as_f64()
        .filter(|a| *a > 0.)
        .ok_or_else(invalid)?;
    let trials = v["trials"].as_array().ok_or_else(invalid)?;
    if v["scope"] != "first-order-negative-feedback-reference"
        || v["config"]["quantity"] != "NegativeFeedbackReturn"
        || [&l0, &injected].iter().any(|c| {
            c.source != Source::Software
                || c.quantity != Quantity::LoopGain
                || c.frequency_unit != m::FrequencyUnit::RadPerSec
                || c.phase_unit != m::PhaseUnit::Deg
                || c.gain_unit != m::GainUnit::Db
        })
        || l0.operating_point != injected.operating_point
        || l0.injection != injected.injection
        || l0.response != injected.response
        || trials.len() != injected.points.len()
        || trials.len() != l0.points.len()
    {
        return Err(invalid());
    }
    let analytic = convert(l0, Origin::Analytic, HardwareStatus::Pending)?;
    let mut measured = convert(
        injected,
        Origin::Injection(amplitude),
        HardwareStatus::Pending,
    )?;
    // 两档只作复测证据。即使半幅窗口有读数，也不能拿它填补外层拒绝的频点。
    for ((trial, point), reference) in trials
        .iter()
        .zip(&mut measured.points)
        .zip(&analytic.points)
    {
        let reasons = trial["reasons"].as_array().ok_or_else(invalid)?;
        let accepted = trial["response"].is_object();
        if trial["omega_rad_s"].as_f64() != Some(point.freq)
            || trial["quantity"] != "NegativeFeedbackReturn"
            || point.freq != reference.freq
            || trial["full"]["amplitude"].as_f64() != Some(amplitude)
            || trial["half"]["amplitude"].as_f64() != Some(amplitude / 2.)
            || point.valid != Some(accepted)
            || accepted != reasons.is_empty()
        {
            return Err(invalid());
        }
        if accepted {
            let response = &trial["response"];
            let z = ddea_control::injection::Phasor {
                re: response["re"].as_f64().ok_or_else(invalid)?,
                im: response["im"].as_f64().ok_or_else(invalid)?,
            };
            if response != &trial["full"]["window"]["response"]
                || (z.gain_db() - point.mag_db).abs() > 1e-9
                || wrapped_phase_diff_deg(z.phase_deg(), point.phase) > 1e-9
                || ["full", "half"].iter().any(|k| {
                    !trial[k]["window"]["response"].is_object()
                        || trial[k]["reasons"].as_array().is_none_or(|r| !r.is_empty())
                })
            {
                return Err(invalid());
            }
        }
        point.clipped = Some(reasons.iter().any(|r| r == "Limited"));
        point.unlocked = Some(reasons.iter().any(|r| r == "LostLock"));
        point.mode_changed = Some(reasons.iter().any(|r| r == "ModeChanged"));
        point.settled = Some(!reasons.iter().any(|r| r == "Unsettled"));
    }
    Ok(vec![analytic, measured])
}

pub(super) enum Origin {
    External,
    Analytic,
    Injection(f64),
}

pub(super) fn convert(
    curve: Curve,
    origin: Origin,
    hardware_status: HardwareStatus,
) -> Result<SweepCurveInput> {
    let analysis = curve.analyze().map_err(|_| invalid())?;
    let (kind, label, amplitude) = match (curve.source, origin) {
        (Source::Hardware, _) => (SourceKind::PrototypeMeasured, "样机记录（来源待核）", None),
        (Source::Software, Origin::Analytic) => (SourceKind::L0Analytical, "固定对象 L0", None),
        (Source::Software, Origin::Injection(a)) => {
            (SourceKind::Software, "固定对象软件注入（非 L1）", Some(a))
        }
        (Source::Software, Origin::External) => (SourceKind::Software, "软件频响", None),
    };
    let quantity = match curve.quantity {
        Quantity::Plant => "对象频响（不计算裕度）",
        Quantity::ClosedLoop => "闭环频响（不计算裕度）",
        Quantity::LoopGain => "环路增益 L",
        Quantity::NegatedLoopGain => "有符号返回 −L（已还原 L）",
    };
    let gain = match curve.gain_unit {
        m::GainUnit::Linear => "线性幅值比 → dB",
        m::GainUnit::Db => "dB",
    };
    let status = match hardware_status {
        HardwareStatus::Imported => "样机记录已导入，未验收",
        HardwareStatus::Pending => "样机待验",
    };
    let mut note = format!("{}；{quantity}；{gain}；{status}", curve.operating_point);
    if let Some(a) = amplitude {
        note.push_str(&format!("；两档注入峰值 {a} / {}", a / 2.));
    }
    let points = curve
        .points
        .iter()
        .zip(analysis.points)
        .map(|(raw, p)| SweepPointInput {
            freq: raw.frequency,
            mag_db: p.value.map_or(f64::NAN, |v| v.gain_db),
            phase: raw.phase.unwrap_or(f64::NAN),
            amplitude,
            valid: Some(p.value.is_some()),
            invalid_reason: p.gap,
            ..Default::default()
        })
        .collect();
    Ok(SweepCurveInput {
        curve_id: format!("c4:{}:{}", kind.as_str(), curve.source_id),
        label: format!("{label} · {}", curve.source_id),
        source_kind: kind,
        frequency_unit: match curve.frequency_unit {
            m::FrequencyUnit::RadPerSec => FrequencyUnit::RadS,
            m::FrequencyUnit::Hz => FrequencyUnit::Hz,
        },
        phase_unit: match curve.phase_unit {
            m::PhaseUnit::Rad => PhaseUnit::Rad,
            m::PhaseUnit::Deg => PhaseUnit::Deg,
        },
        loop_sign: if curve.quantity == Quantity::NegatedLoopGain {
            -1
        } else {
            1
        },
        operating_condition: OperatingCondition {
            injection_point: Some(curve.injection.clone()),
            return_point: Some(curve.response.clone()),
            note: Some(note),
            c4: Some(Box::new(C4Sweep {
                original: curve,
                amplitude,
                hardware_status,
            })),
            ..Default::default()
        },
        points,
        ..Default::default()
    })
}

impl C4Sweep {
    pub(super) fn analyze(
        &self,
        input: &SweepCurveInput,
    ) -> Result<(AnalyzedSweepCurve, Vec<Diagnostic>)> {
        if input.operating_condition.evidence.is_none()
            && !matches!(
                (self.original.source, input.source_kind),
                (
                    Source::Software,
                    SourceKind::L0Analytical | SourceKind::Software
                ) | (Source::Hardware, SourceKind::PrototypeMeasured)
            )
            || (self.original.quantity == Quantity::NegatedLoopGain) != (input.loop_sign == -1)
            || !matches!(input.loop_sign, -1 | 1)
        {
            return Err(invalid());
        }
        let analysis = self.original.analyze().map_err(|_| invalid())?;
        let mut valid = Vec::new();
        let mut invalid_points = Vec::new();
        let mut gaps = Vec::new();
        let mut i = 0;
        // C4 的网格可以不均匀，只有显式缺测行才能断带，不能按步长猜测。
        while i < analysis.points.len() {
            let start = i;
            if let Some(value) = analysis.points[i].value {
                let p = &analysis.points[i];
                valid.push(NormalizedSweepPoint {
                    omega_rad_s: p.omega_rad_s,
                    freq_hz: p.frequency_hz,
                    mag_db: value.gain_db,
                    phase_deg: value.phase_deg,
                    normalized_phase_deg: normalize_phase_mod_360(value.phase_deg),
                    band_index: analysis.bands.partition_point(|band| band.last < i),
                    valid: true,
                    reason: None,
                });
                i += 1;
                continue;
            }
            let mut reasons = Vec::new();
            while let Some(p) = analysis.points.get(i).filter(|p| p.value.is_none()) {
                let reason = p.gap.as_deref().unwrap_or("invalid");
                if !reasons.contains(&reason) {
                    reasons.push(reason);
                }
                invalid_points.push(NormalizedSweepPoint {
                    omega_rad_s: p.omega_rad_s,
                    freq_hz: p.frequency_hz,
                    mag_db: f64::NAN,
                    phase_deg: f64::NAN,
                    normalized_phase_deg: f64::NAN,
                    band_index: 0,
                    valid: false,
                    reason: p.gap.clone(),
                });
                i += 1;
            }
            let left = &analysis.points[start.saturating_sub(1)];
            let right = &analysis.points[i.min(analysis.points.len() - 1)];
            gaps.push(MissingBand {
                start_rad_s: left.omega_rad_s,
                end_rad_s: right.omega_rad_s,
                start_hz: left.frequency_hz,
                end_hz: right.frequency_hz,
                reason: reasons.join("+"),
            });
        }
        let bands = analysis
            .bands
            .iter()
            .enumerate()
            .map(|(band_index, b)| ValidBand {
                band_index,
                start_rad_s: b.lower_rad_s,
                end_rad_s: b.upper_rad_s,
                start_hz: analysis.points[b.first].frequency_hz,
                end_hz: analysis.points[b.last].frequency_hz,
                point_count: b.last - b.first + 1,
            })
            .collect();
        let mut crossovers = Vec::new();
        if let Some(margins) = analysis.margins {
            let band = |w| analysis.bands.partition_point(|b| b.upper_rad_s < w);
            crossovers.extend(margins.gain_crossings.into_iter().map(|c| CrossoverMargin {
                kind: "gain_0db".into(),
                omega_rad_s: c.omega_rad_s,
                freq_hz: c.frequency_hz,
                mag_db: 0.,
                phase_deg: c.phase_deg,
                phase_margin_deg: Some(c.phase_margin_deg),
                gain_margin_db: None,
                band_index: band(c.omega_rad_s),
            }));
            crossovers.extend(
                margins
                    .phase_crossings
                    .into_iter()
                    .map(|c| CrossoverMargin {
                        kind: "phase_neg180".into(),
                        omega_rad_s: c.omega_rad_s,
                        freq_hz: c.frequency_hz,
                        mag_db: c.gain_db,
                        phase_deg: c.phase_deg,
                        phase_margin_deg: None,
                        gain_margin_db: Some(c.gain_margin_db),
                        band_index: band(c.omega_rad_s),
                    }),
            );
        }
        Ok(finish_curve(
            input,
            input.loop_sign,
            valid,
            invalid_points,
            bands,
            gaps,
            crossovers,
        ))
    }
}
