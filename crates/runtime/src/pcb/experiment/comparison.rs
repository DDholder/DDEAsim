//! 多物理对比。只开放同一次试验定义中的已知单变量，其余参数逐字段核对。
use super::*;
use std::{fmt::Write, io::Write as _};
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Evidence {
    #[serde(default)]
    levels: Vec<Value>,
    #[serde(default)]
    cases: Vec<Case>,
    #[serde(default)]
    readings: Vec<emi::Reading>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    variant: String,
    level_metrics: Vec<Value>,
}
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub a: String,
    pub b: String,
    pub comparable: bool,
    pub reasons: Vec<String>,
    pub rows: Vec<Row>,
    pub bands: Vec<Band>,
}
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub key: String,
    pub title: String,
    pub unit: String,
    pub a: f64,
    pub b: f64,
    pub delta: f64,
    pub uncertainty: Option<f64>,
    pub verdict: String,
}
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Band {
    pub channel: String,
    pub from_hz: f64,
    pub to_hz: f64,
    pub peak_a: Option<f64>,
    pub peak_b: Option<f64>,
    pub hz_a: Option<f64>,
    pub hz_b: Option<f64>,
    pub new_peaks: Vec<f64>,
    pub at_old_peak_db: Option<f64>,
}
fn compatible(a: &Experiment, b: &Experiment) -> Result<bool> {
    // 仅剔除展示用的缓存选择及列在这里的可控变量。禁止忽略端口或观测定义。
    let normalized = |exp: &Experiment| {
        let mut x = json!(exp);
        let settings = &mut x["settings"];
        let paths: &[&str] = match exp {
            Experiment::Emi(_) => &["/filter"],
            Experiment::Parasitics(_) => {
                &["/c103OffsetM", "/frozenModel", "/parameters/boardSha256"]
            }
            Experiment::Dpt(_) => &[
                "/extraction/c103OffsetM",
                "/extraction/frozenModel",
                "/extraction/parameters/boardSha256",
            ],
            Experiment::Output(_) => &["/includeC106", "/frozenModel", "/temperature"],
            Experiment::Buck(_) => &["/groundOffsetV"],
            Experiment::Thermal(_) => &["/continuation", "/transient/feedback"],
            _ => &[],
        };
        for path in paths {
            let (base, field) = path.rsplit_once('/').unwrap();
            if let Some(parent) = settings.pointer_mut(base).and_then(Value::as_object_mut) {
                parent.remove(field);
            }
        }
        x
    };
    if let (Experiment::Output(m), Experiment::Output(n)) = (a, b)
        && m.include_c106 != n.include_c106
        && hash(&m.temperature)? != hash(&n.temperature)?
    {
        return Ok(false);
    }
    let mut x = normalized(a);
    let y = normalized(b);
    // 对流系数可以单独改变；若同时改变反馈模式则禁用排序。
    if let (Experiment::Thermal(t), Experiment::Thermal(u)) = (a, b)
        && t.transient.as_ref().map(|s| s.feedback) == u.transient.as_ref().map(|s| s.feedback)
    {
        let mut changed = 0;
        for key in ["topHWpm2k", "bottomHWpm2k", "sideHWpm2k"] {
            if x["settings"][key] != y["settings"][key] {
                changed += 1;
                x["settings"][key] = y["settings"][key].clone();
            }
        }
        if changed > 1 {
            return Ok(false);
        }
    }
    Ok(x == y)
}
fn resolution(e: &Evidence, key: &str) -> Option<f64> {
    let value = |v: &Value| match key {
        "maxC" | "meanC" | "minC" | "inputW" => v[key].as_f64(),
        "loopH" => v["loopInductanceH"].as_f64(),
        "seriesOhm" => Some(
            v["resistanceOhm"]
                .as_array()?
                .iter()
                .flat_map(|v| v.as_array().into_iter().flatten())
                .filter_map(Value::as_f64)
                .sum(),
        ),
        _ => None,
    };
    if let [.., a, b] = e.levels.as_slice() {
        return Some((value(a)? - value(b)?).abs());
    }
    for case in &e.cases {
        if let Some(suffix) = key.strip_prefix(&case.variant)
            && let [.., a, b] = case.level_metrics.as_slice()
        {
            let id = match suffix {
                "Peak" => "vdsPeakV",
                "Gate" => "vgsDisturbanceV",
                "Eon" => "eonJ",
                "Eoff" => "eoffJ",
                "Ringing" => "ringingHz",
                _ => return None,
            };
            return Some((a[id].as_f64()? - b[id].as_f64()?).abs());
        }
    }
    None
}
fn band_results(
    a: &[emi::Reading],
    b: &[emi::Reading],
    receiver: &emi::Receiver,
) -> Result<Vec<Band>> {
    use emi::Channel::*;
    if a.len() != b.len()
        || a.iter()
            .zip(b)
            .any(|(x, y)| x.channel != y.channel || x.frequency_hz != y.frequency_hz)
    {
        return Err(problem("receiver", "接收机通道或频点不一致"));
    }
    let mut result = vec![];
    for channel in [Plus, Minus, Common, Differential] {
        for (lower, upper) in [(0., 500e3), (500e3, 5e6), (5e6, f64::INFINITY)] {
            let points: Vec<_> = a
                .iter()
                .zip(b)
                .filter(|(v, _)| {
                    v.channel == channel && v.frequency_hz >= lower && v.frequency_hz < upper
                })
                .collect();
            if points.is_empty() {
                continue;
            }
            let peak = |second: bool| {
                points
                    .iter()
                    .enumerate()
                    .filter_map(|(i, (x, y))| {
                        let v = if second { y } else { x };
                        (!v.below_floor).then_some((i, v.dbuv?, v.frequency_hz))
                    })
                    .max_by(|a, b| a.1.total_cmp(&b.1))
            };
            let pa = peak(false);
            let pb = peak(true);
            let local = |second: bool| {
                points
                    .windows(3)
                    .filter_map(|w| {
                        let v = if second {
                            [w[0].1, w[1].1, w[2].1]
                        } else {
                            [w[0].0, w[1].0, w[2].0]
                        };
                        (!v[1].below_floor && v[1].rms_v > v[0].rms_v && v[1].rms_v >= v[2].rms_v)
                            .then_some(v[1].frequency_hz)
                    })
                    .collect::<Vec<_>>()
            };
            let before = local(false);
            let new_peaks = local(true)
                .into_iter()
                .filter(|hz| before.iter().all(|old| (old - hz).abs() > receiver.rbw_hz))
                .collect();
            let at_old_peak_db = pa.and_then(|(i, level, _)| {
                let y = points[i].1;
                (!y.below_floor).then_some(level - y.dbuv?)
            });
            result.push(Band {
                channel: channel.title().into(),
                from_hz: points[0].0.frequency_hz,
                to_hz: points[points.len() - 1].0.frequency_hz,
                peak_a: pa.map(|p| p.1),
                peak_b: pb.map(|p| p.1),
                hz_a: pa.map(|p| p.2),
                hz_b: pb.map(|p| p.2),
                new_peaks,
                at_old_peak_db,
            });
        }
    }
    Ok(result)
}
pub fn compare(a: &Path, b: &Path, out: Option<&Path>) -> Result<Comparison> {
    let load = |path: &Path| -> Result<_> {
        let record = verify(path)?;
        let spec = archive::read::<Experiment>(path, "experiment.json")?;
        let evidence = if matches!(
            record.kind.as_str(),
            "parasitics" | "emi" | "dpt" | "thermal" | "feedback" | "transient"
        ) {
            archive::read::<Evidence>(path, "result.json")?
        } else {
            Evidence::default()
        };
        Ok((record, spec, evidence))
    };
    let (left, x, first) = load(a)?;
    let (right, y, second) = load(b)?;
    let mut reasons = vec![];
    if !left.converged || !right.converged {
        reasons.push("至少一侧未收敛、未完成或未通过相应数值条件".into());
    }
    if left.board_sha256 != right.board_sha256
        || left.study_digest != right.study_digest
        || left.parent.as_ref().map(|p| &p.input_digest)
            != right.parent.as_ref().map(|p| &p.input_digest)
    {
        reasons.push("源板、基础配置或铜损来源不一致".into());
    }
    if !compatible(&x, &y)? {
        reasons.push(
            "分析类型、端口、参考面、激励、材料、测量窗口、检波器或 RBW 不一致，或改变了多项条件"
                .into(),
        );
    }
    let comparable = reasons.is_empty();
    let bands = match &x {
        Experiment::Emi(s) if comparable => {
            band_results(&first.readings, &second.readings, &s.receiver)?
        }
        _ => vec![],
    };
    let mut rows = vec![];
    for m in &left.metrics {
        if let Some(n) = right
            .metrics
            .iter()
            .find(|n| m.key == n.key && m.unit == n.unit)
        {
            let delta = n.value - m.value;
            let uncertainty = resolution(&first, &m.key)
                .zip(resolution(&second, &m.key))
                .map(|(x, y)| x + y);
            let verdict = if !comparable {
                "不可比，禁止排序"
            } else if delta.abs() <= uncertainty.unwrap_or(0.) {
                "当前分辨率下差异未分辨"
            } else if uncertainty.is_none() {
                "仅列差值，未核定两版末档变化"
            } else if delta > 0. {
                "增大"
            } else {
                "减小"
            };
            rows.push(Row {
                key: m.key.clone(),
                title: m.title.clone(),
                unit: m.unit.clone(),
                a: m.value,
                b: n.value,
                delta,
                uncertainty,
                verdict: verdict.into(),
            });
        }
    }
    let result = Comparison {
        a: left.run_id,
        b: right.run_id,
        comparable,
        reasons,
        rows,
        bands,
    };
    if let Some(path) = out {
        export(&result, path)?;
    }
    Ok(result)
}
fn export(c: &Comparison, path: &Path) -> Result<()> {
    let mut md = format!(
        "# PCB 多物理对照\n\n运行 A 为 `{}`，运行 B 为 `{}`。未经同板实测校准。\n\n",
        c.a, c.b
    );
    for reason in &c.reasons {
        writeln!(md, "- {reason}。禁止排序。").unwrap();
    }
    md.push_str(
        "\n|指标|单位|A|B|B−A|两版末档绝对变化之和|判定|\n|---|---|---:|---:|---:|---:|---|\n",
    );
    let num = |v: Option<f64>| v.map_or_else(|| "—".into(), |x| format!("{x:.7e}"));
    for v in &c.rows {
        writeln!(
            md,
            "|{}|{}|{:.7e}|{:.7e}|{:.7e}|{}|{}|",
            v.title.replace('|', "\\|"),
            v.unit,
            v.a,
            v.b,
            v.delta,
            num(v.uncertainty),
            v.verdict
        )
        .unwrap();
    }
    if !c.bands.is_empty() {
        md.push_str("\n## 接收机分段对照\n\n仅作设计评估。未核定输入阻抗与环路稳定性时不能据此推荐滤波器。只在 A 原峰频计算同频衰减 A−B。低于底噪或缺失时显示横线。B 中距离 A 各局部峰超过一个 RBW 的峰记为新增。\n\n|通道|频段 Hz|A 峰 dBµV|A 峰频 Hz|B 峰 dBµV|B 峰频 Hz|同频衰减 dB|新增峰 Hz|\n|---|---|---:|---:|---:|---:|---:|---|\n");
        for b in &c.bands {
            writeln!(
                md,
                "|{}|{}～{}|{}|{}|{}|{}|{}|{}|",
                b.channel,
                b.from_hz,
                b.to_hz,
                num(b.peak_a),
                num(b.hz_a),
                num(b.peak_b),
                num(b.hz_b),
                num(b.at_old_peak_db),
                b.new_peaks
                    .iter()
                    .map(f64::to_string)
                    .collect::<Vec<_>>()
                    .join("、")
            )
            .unwrap();
        }
    }
    let err = || {
        Diagnostic::new(
            "pcb.report.write",
            "report",
            "无法导出多物理对照报告",
            "请使用未占用的本机路径",
        )
    };
    let mut file = fs::File::create_new(local(path)?).map_err(|_| err())?;
    file.write_all(md.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|_| err())?;
    Ok(())
}
