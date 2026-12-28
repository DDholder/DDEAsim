//! 测量语义和原始曲线共用 C4，L1 另核对清单和两档复测。外部元数据不构成样机验收。
use super::*;
use ddea_control::measurement::{self, Curve, Quantity, Source};
use serde_json::json;

const L1: &str = "ddea.l1-sweep/1";
const EXTERNAL: &str = "ddea.external-sweep/1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "format", deny_unknown_fields)]
pub enum SweepEvidence {
    #[serde(rename = "ddea.l1-sweep/1")]
    L1 {
        // 不能让 WebView 把清单中的 1.0 或 -0.0 改写为整数后再验证摘要。
        #[serde(rename = "manifestJson")]
        manifest_json: String,
    },
    #[serde(rename = "ddea.external-sweep/1")]
    External {
        synthetic: bool,
        calibration: Option<Calibration>,
        uncertainty: Option<Uncertainty>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Calibration {
    id: String,
    date: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Uncertainty {
    gain_db: f64,
    phase_deg: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SweepComparison {
    pub run_id: String,
    pub external_id: Option<String>,
    pub status: String,
    pub message: String,
    pub compared: usize,
    pub differences: Vec<Value>,
}

fn invalid(reason: &str) -> Diagnostic {
    Diagnostic::new(
        "sweep.evidence_invalid",
        format!("无法核对扫频数据。{reason}"),
    )
}

pub(super) fn import(v: &Value) -> Option<Result<SweepCurveInput>> {
    match v["format"].as_str() {
        Some(L1) => Some(injected(v)),
        Some(EXTERNAL) => Some(external(v)),
        Some(s) if s.starts_with("ddea.l1-") || s.starts_with("ddea.external-sweep/") => {
            Some(Err(invalid("请导入受支持版本的完整输出清单。")))
        }
        _ if v["engine"] == "circuit-l1/1" || v.get("synthetic").is_some() => {
            Some(Err(invalid("缺少支持的注入或外部记录版本。")))
        }
        _ => None,
    }
}

fn injected(v: &Value) -> Result<SweepCurveInput> {
    let mut payload = v.clone();
    payload
        .as_object_mut()
        .ok_or_else(|| invalid("缺少清单。"))?
        .remove("manifestSha256");
    let valid_digest = |key: &str| {
        v[key]
            .as_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let id = v["runId"].as_str().unwrap_or_default();
    if id.trim().is_empty()
        || v["format"] != L1
        || v["status"] != "completed"
        || v["recordComplete"] != true
        || v["sourceKind"] != "L1_injection"
        || v["engine"] != "circuit-l1/1"
        || v["ok"] != true
        || v["S"] != v["D"]
        || !v["S"]
            .as_u64()
            .is_some_and(|n| (1..=2_000_000).contains(&n))
        || !valid_digest("framesSha256")
        || !valid_digest("snapshotSha256")
        || v["manifestSha256"] != ddea_project::sha256(payload.to_string().as_bytes())
    {
        return Err(invalid("L1 清单、运行终态或摘要无效。请检查完整记录。"));
    }
    let result = ddea_control::l1_injection::reanalyze(&v["spec"], id, &v["trials"])
        .map_err(|reason| invalid(&reason))?;
    for key in ["config", "trials", "injected", "hardware_status"] {
        if v[key] != result[key] {
            return Err(invalid(&format!("L1 的 {key} 与两档复算不一致。")));
        }
    }
    let curve: Curve = serde_json::from_value(result["injected"]["original"].clone())
        .map_err(|_| invalid("注入曲线的测量定义无效。"))?;
    let definition = match curve.quantity {
        Quantity::LoopGain => "返回比 −C/X",
        Quantity::ClosedLoop => "闭环扰动响应 Y/Δ",
        Quantity::Plant => "对象 Y/X",
        Quantity::NegatedLoopGain => return Err(invalid("返回比已经包含负号。")),
    };
    let spec = &v["spec"];
    let amp = spec["amplitude"]
        .as_f64()
        .ok_or_else(|| invalid("注入幅值缺失。"))?;
    let mut input = c4::convert(curve, c4::Origin::Injection(amp), HardwareStatus::Pending)?;
    input.curve_id = format!("l1:{id}");
    input.label = format!("L1 电路注入 · {definition} · {id}");
    input.source_kind = SourceKind::L1Injection;
    let op = &mut input.operating_condition;
    op.note.get_or_insert_default().push_str(&format!(
        "；{definition}；占空比正向叠加；预热 {} 拍，稳定 {} 周期，积分 {} 周期；清单与两档记录已核对，未复播原始帧",
        spec["warmupTicks"],spec["stableCycles"],spec["measureCycles"]));
    op.evidence = Some(Box::new(SweepEvidence::L1 {
        manifest_json: v.to_string(),
    }));
    Ok(input)
}

fn external(v: &Value) -> Result<SweepCurveInput> {
    let mut meta = v.clone();
    let original = meta
        .as_object_mut()
        .and_then(|o| o.remove("curve"))
        .ok_or_else(|| invalid("外部曲线缺失。"))?;
    let evidence: SweepEvidence = serde_json::from_value(meta)
        .map_err(|_| invalid("请声明外部来源和正确的校准、不确定度字段。"))?;
    let SweepEvidence::External {
        synthetic,
        ref calibration,
        ref uncertainty,
    } = evidence
    else {
        return Err(invalid("外部扫频版本不匹配。"));
    };
    let curve: Curve = serde_json::from_value(original)
        .map_err(|_| invalid("外部记录的原始单位、工况、端口或采样无效。"))?;
    if curve.source != Source::Hardware
        || curve.points.len() > 100_000
        || calibration
            .as_ref()
            .is_some_and(|c| c.id.trim().is_empty() || c.date.trim().is_empty())
        || uncertainty.as_ref().is_some_and(|u| {
            u.gain_db < 0. || u.phase_deg < 0. || !u.gain_db.is_finite() || !u.phase_deg.is_finite()
        })
    {
        return Err(invalid(
            "外部记录须保留仪器格式、校准编号和日期，不确定度不得为负数。",
        ));
    }
    let id = curve.source_id.clone();
    let mut input = c4::convert(
        curve,
        c4::Origin::External,
        if synthetic {
            HardwareStatus::Pending
        } else {
            HardwareStatus::Imported
        },
    )?;
    let source = if synthetic {
        "合成外部夹具（仅软件核验）"
    } else {
        "外部样机记录（来源待核）"
    };
    if synthetic {
        input.source_kind = SourceKind::Software;
    }
    input.curve_id = format!(
        "external:{}:{id}",
        if synthetic { "synthetic" } else { "hardware" }
    );
    input.label = format!("{source} · {id}");
    let op = &mut input.operating_condition;
    let note = op.note.get_or_insert_default();
    let phase = match input.phase_unit {
        PhaseUnit::Deg => "°",
        PhaseUnit::Rad => "rad",
    };
    note.push_str(&format!(
        "；{source}；原始单位 {}、{phase}",
        input.frequency_unit.as_str()
    ));
    if let Some(cal) = calibration {
        note.push_str(&format!("；校准 {}（{}）", cal.id, cal.date));
    } else {
        note.push_str("；缺少校准信息");
    }
    if let Some(u) = uncertainty {
        note.push_str(&format!("；不确定度 ±{} dB、±{}°", u.gain_db, u.phase_deg));
    } else {
        note.push_str("；缺少测量不确定度");
    }
    op.evidence = Some(Box::new(evidence));
    Ok(input)
}

/// 不接受外部套用的 L1 标签或被表单改写的工况、单位和符号。可视化缓存从不参与复算。
pub(super) fn verify(input: &SweepCurveInput) -> Result<()> {
    let op = &input.operating_condition;
    let trace = op
        .c4
        .as_ref()
        .ok_or_else(|| invalid("原始测量曲线缺失。"))?;
    let expected = match op.evidence.as_deref() {
        Some(SweepEvidence::L1 { manifest_json }) => {
            let manifest = ddea_project::parse_json(manifest_json.as_bytes())
                .map_err(|_| invalid("原始清单不是有效 JSON。"))?;
            injected(&manifest)?
        }
        Some(data @ SweepEvidence::External { .. }) => {
            let mut payload = json!(data);
            payload["curve"] = json!(trace.original);
            external(&payload)?
        }
        None => return Err(invalid("缺少测量来源。")),
    };
    if input.source_kind != expected.source_kind
        || input.curve_id != expected.curve_id
        || input.label != expected.label
        || input.loop_sign != expected.loop_sign
        || input.frequency_unit != expected.frequency_unit
        || input.phase_unit != expected.phase_unit
        || input.operating_condition != expected.operating_condition
    {
        return Err(invalid("文件与待分析曲线的来源、定义或原始值不符。"));
    }
    Ok(())
}

pub(super) fn compare(curves: &[AnalyzedSweepCurve]) -> Vec<SweepComparison> {
    let mut output = Vec::new();
    let external: Vec<_> = curves
        .iter()
        .filter_map(|c| {
            let op = &c.operating_condition;
            let SweepEvidence::External {
                synthetic,
                calibration,
                uncertainty,
            } = op.evidence.as_deref()?
            else {
                return None;
            };
            Some((
                &op.c4.as_ref()?.original,
                *synthetic,
                calibration.is_some() && uncertainty.is_some(),
            ))
        })
        .collect();
    let mut budget: usize = 100_000;
    for c in curves {
        let op = &c.operating_condition;
        let Some(SweepEvidence::L1 { .. }) = op.evidence.as_deref() else {
            continue;
        };
        let Some(software) = op.c4.as_ref().map(|c| &c.original) else {
            continue;
        };
        let missing = SweepComparison {
            run_id: software.source_id.clone(),
            external_id: None,
            status: "missing".into(),
            message: "未导入带校准声明的外部记录，样机待验。".into(),
            compared: 0,
            differences: Vec::new(),
        };
        if external.is_empty() {
            output.push(missing);
            continue;
        }
        for &(hardware, synthetic, declared) in &external {
            let mut pair = SweepComparison {
                external_id: Some(hardware.source_id.clone()),
                ..missing.clone()
            };
            if hardware.points.len() > budget {
                pair.status = "limit".into();
                pair.message = "比较点数超过上限，请分批导入。".into();
                output.push(pair);
                return output;
            }
            budget -= hardware.points.len();
            match measurement::compare(software, hardware) {
                Ok(result) => {
                    pair.compared = result
                        .differences
                        .iter()
                        .filter(|r| r.delta.is_some())
                        .count();
                    pair.differences=result.differences.into_iter().map(|r|json!({
                        "omegaRadS":r.omega_rad_s,"gainDb":r.delta.as_ref().map(|d|d.gain_db),
                        "phaseDeg":r.delta.as_ref().map(|d|d.phase_deg)
                    })).collect();
                    let (status, message) = if synthetic {
                        ("synthetic", "合成外部夹具，仅核验软件，样机待验。")
                    } else if !declared {
                        (
                            "unverified",
                            "缺少校准或测量不确定度，差值仅供查看，样机待验。",
                        )
                    } else {
                        (
                            "pending",
                            "工况和测量定义相符，校准与不确定度由文件声明，样机待验。",
                        )
                    };
                    pair.status = status.into();
                    pair.message = message.into();
                }
                Err(_) => {
                    pair.status = "incompatible".into();
                    pair.message =
                        "工况、端口、测量定义不匹配，或没有重合有效频点，不计算差值。".into();
                }
            }
            output.push(pair);
        }
    }
    output
}
