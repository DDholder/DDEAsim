use super::*;
use std::fmt::Write;

pub(super) fn metric(key: &str, title: &str, unit: &str, value: f64) -> Metric {
    Metric {
        key: key.into(),
        title: title.into(),
        unit: unit.into(),
        value,
    }
}

pub(super) fn thermal(mut t: thermal::ThermalResult, has_copper: bool) -> Result<Outcome> {
    let last = t
        .levels
        .last()
        .ok_or_else(|| problem("levels", "缺少热分析结果"))?;
    if !has_copper {
        t.diagnostics
            .push(problem("copper", "本次仅使用给定热源，未计入 PCB 平面及孔段铜损").warning());
    }
    let mut metrics = vec![
        metric("maxC", "最高板温", "℃", last.max_c),
        metric("minC", "最低板温", "℃", last.min_c),
        metric("meanC", "平均板温", "℃", last.mean_c),
        metric("inputW", "热源功率", "W", last.input_w),
        metric("residualW", "热平衡残差", "W", last.residual_w),
    ];
    if let Some(v) = last.max_change_k {
        metrics.push(metric("maxChangeK", "末档最大温差", "K", v));
    }
    let mut files = BTreeMap::new();
    let mut rows = String::from(
        "层序,中心横坐标_m,中心纵坐标_m,单元面积_m2,铜面积_m2,温度_C,温升_K,热流横分量_Wpm2,热流纵分量_Wpm2,向下热流_W,发热_W\n",
    );
    for c in &t.cells {
        writeln!(
            rows,
            "{},{},{},{},{},{},{},{},{},{},{}",
            c.layer,
            c.center_m[0],
            c.center_m[1],
            c.area_m2,
            c.copper_area_m2,
            c.temperature_c,
            c.rise_k,
            c.flux_wpm2[0],
            c.flux_wpm2[1],
            c.through_w,
            c.source_w
        )
        .unwrap();
    }
    files.insert("temperatures.csv".into(), rows);
    if let Some(s) = &t.transient {
        metrics.extend([
            metric("peakC", "热循环峰温", "℃", s.peak_c),
            metric("peakS", "峰值时刻", "s", s.peak_s),
            metric("overshootS", "超限时长", "s", s.overshoot_s),
        ]);
        let mut history = String::from(
            "时间_s,负载_A,最高温_C,最低温_C,输入功率_W,输入能量_J,储热_J,散热_J,残差_J,迭代数,拒步数\n",
        );
        for h in &s.history {
            writeln!(
                history,
                "{},{},{},{},{},{},{},{},{},{},{}",
                h.time_s,
                h.load_a,
                h.max_c,
                h.min_c,
                h.source_w,
                h.energy_j,
                h.stored_j,
                h.out_j,
                h.residual_j,
                h.iterations,
                h.rejected
            )
            .unwrap();
        }
        files.insert("history.csv".into(), history);
    }
    Ok(Outcome {
        converged: t.converged && t.transient.as_ref().is_none_or(|s| s.finished),
        diagnostics: t.diagnostics.clone(),
        metrics,
        output: json!(t),
        files,
    })
}

pub(super) fn extraction(r: ParasiticResult) -> Result<Outcome> {
    let mut files = BTreeMap::new();
    files.insert(
        format!("network.s{}p", r.model.port_names.len()),
        r.touchstone.clone(),
    );
    if !r.spice.is_empty() {
        r.check_for_use()?;
        files.insert("network.cir".into(), r.spice.clone());
    }
    let mut metrics = vec![
        metric(
            "loopH",
            "同向串联电感",
            "H",
            r.model
                .loop_inductance(&vec![1.; r.model.port_names.len()])?,
        ),
        metric(
            "seriesOhm",
            "串联直流电阻",
            "Ω",
            r.model.resistance_ohm.iter().flatten().sum(),
        ),
        metric("order", "导出阶次", "阶", r.quality.reduced_order as f64),
        metric(
            "maxMagnitudeError",
            "模型幅值最大偏差",
            "%",
            100. * r.quality.max_magnitude_error,
        ),
        metric(
            "maxPhaseErrorDeg",
            "模型相位最大偏差",
            "°",
            r.quality.max_phase_error_deg,
        ),
    ];
    if let Some(diff) = r.levels.last().and_then(|v| v.change.as_ref()) {
        metrics.push(metric(
            "magnitudeChange",
            "末档阻抗幅值变化",
            "%",
            100. * diff.max_magnitude_change,
        ));
        metrics.push(metric(
            "phaseChange",
            "末档相位变化",
            "°",
            diff.max_phase_change_deg,
        ));
    }
    Ok(Outcome {
        converged: r.converged,
        metrics,
        diagnostics: r.diagnostics.clone(),
        output: json!(r),
        files,
    })
}

pub(super) fn pdn(p: &PdnStudy, r: pi::PdnResult) -> Result<Outcome> {
    let mut files = BTreeMap::new();
    let mut rows = String::from(
        "频率_Hz,响应端序号,注入端序号,实部_Ω,虚部_Ω,幅值_Ω,相位_deg,展开相位_deg,主端口目标_Ω,主端口裕量_dB,条件数\n",
    );
    let mut phase = vec![vec![None::<f64>; r.ports.len()]; r.ports.len()];
    let mut currents = String::from("频率_Hz,支路序号,电流实部_A,电流虚部_A,幅值_A,相位_deg\n");
    for pt in &r.points {
        for (index, i) in pt.currents_a.iter().enumerate() {
            writeln!(
                currents,
                "{},{index},{},{},{},{}",
                pt.frequency_hz,
                i.re,
                i.im,
                i.norm(),
                i.arg().to_degrees()
            )
            .unwrap();
        }
        for (i, row) in pt.z_ohm.iter().enumerate() {
            for (j, z) in row.iter().enumerate() {
                let raw = z.arg().to_degrees();
                let unwrapped =
                    phase[i][j].map_or(raw, |old| raw + 360. * ((old - raw) / 360.).round());
                phase[i][j] = (z.norm() > 1e-15).then_some(unwrapped);
                writeln!(
                    rows,
                    "{},{i},{j},{},{},{},{},{unwrapped},{},{},{}",
                    pt.frequency_hz,
                    z.re,
                    z.im,
                    z.norm(),
                    z.arg().to_degrees(),
                    pt.target_ohm,
                    pt.margin_db,
                    pt.condition
                )
                .unwrap();
            }
        }
    }
    files.insert("impedance.csv".into(), rows);
    files.insert("branches.csv".into(), currents);
    let worst = r
        .candidates
        .first()
        .ok_or_else(|| problem("targets", "缺少电源基线"))?;
    let mut metrics = vec![
        metric("worstMarginDb", "最差裕量", "dB", worst.worst_margin_db),
        metric("worstHz", "最差频点", "Hz", worst.worst_hz),
        metric(
            "feasible",
            "可行组合",
            "组",
            r.candidates.iter().filter(|c| c.feasible).count() as f64,
        ),
    ];
    let mut converged = r.unbounded_hz.is_empty();
    if let Some(s) = &r.step {
        metrics.extend([
            metric("peakV", "阶跃最大跌落", "V", s.peak_v),
            metric("maxErrorV", "与频域卷积最大偏差", "V", s.max_error_v),
        ]);
        converged &=
            s.settled && s.peak_error <= 0.03 && s.recovery_error.is_some_and(|v| v <= 0.03);
        let mut history = String::from("时间_s,增量负载_A,时域跌落_V,频域卷积跌落_V\n");
        for i in 0..s.time_s.len() {
            writeln!(
                history,
                "{},{},{},{}",
                s.time_s[i], s.load_a[i], s.drop_v[i], s.convolution_v[i]
            )
            .unwrap();
        }
        files.insert("step.csv".into(), history);
    }
    Ok(Outcome {
        converged,
        diagnostics: r.diagnostics.clone(),
        metrics,
        output: json!({"network":p,"response":r}),
        files,
    })
}

pub(super) fn emi(r: ddea_pcb::emi::EmiResult) -> Result<Outcome> {
    let mut files = BTreeMap::new();
    let mut metrics = vec![];
    let mut rows = String::from("频率_Hz,通道,检波电压_V,读数_dBµV,低于底噪\n");
    for v in &r.readings {
        writeln!(
            rows,
            "{},{},{},{},{}",
            v.frequency_hz,
            v.channel.title(),
            v.rms_v,
            v.dbuv.map(|x| x.to_string()).unwrap_or_default(),
            if v.below_floor { "是" } else { "否" }
        )
        .unwrap();
    }
    files.insert("receiver.csv".into(), rows);
    let mut fft = String::from(
        "频率_Hz,正线实部_V,正线虚部_V,负线实部_V,负线虚部_V,共模实部_V,共模虚部_V,差模实部_V,差模虚部_V\n",
    );
    for point in &r.spectrum {
        write!(fft, "{}", point.frequency_hz).unwrap();
        for pair in [
            point.plus_v,
            point.minus_v,
            point.common_v,
            Some(point.differential_v),
        ] {
            if let Some(z) = pair {
                write!(fft, ",{},{}", z.re, z.im).unwrap();
            } else {
                fft.push_str(",,");
            }
        }
        fft.push('\n');
    }
    files.insert("spectrum.csv".into(), fft);
    for (i, p) in r.maxima.iter().enumerate() {
        if !p.below_floor
            && let Some(level) = p.dbuv
        {
            let ch = p.channel.title();
            metrics.push(metric(
                &format!("channel{i}Dbuv"),
                &format!("{ch}带内最高读数"),
                "dBµV",
                level,
            ));
            metrics.push(metric(
                &format!("channel{i}Hz"),
                &format!("{ch}最高读数频点"),
                "Hz",
                p.frequency_hz,
            ));
        }
    }
    metrics.push(metric(
        "frequencyStepHz",
        "FFT 频率间隔",
        "Hz",
        r.frequency_step_hz,
    ));
    if let Some(v) = r.dc_drop_v {
        metrics.push(metric("dcDropV", "滤波器压降", "V", v));
    }
    if let Some(v) = r.max_input_ohm {
        metrics.push(metric("maxInputOhm", "差模源阻抗峰值", "Ω", v));
    }
    Ok(Outcome {
        converged: true,
        diagnostics: r.diagnostics.clone(),
        metrics,
        output: json!(r),
        files,
    })
}

pub(super) fn dpt(
    mut r: parasitics::switching::DptReport,
    network: ParasiticResult,
) -> Result<Outcome> {
    let mut files = BTreeMap::new();
    files.insert(
        format!("network.s{}p", network.model.port_names.len()),
        network.touchstone.clone(),
    );
    files.insert("network.cir".into(), network.spice.clone());
    let mut metrics = vec![];
    for case in &r.cases {
        let label = match case.variant.as_str() {
            "ideal" => "理想连线",
            "manual" => "手填寄生",
            "extracted" => "版图提取",
            _ => return Err(problem("variant", "未知的双脉冲比较组")),
        };
        let m = &case.metrics;
        for (key, name, unit, value) in [
            ("Peak", "Vds 峰值", "V", m.vds_peak_v),
            ("Gate", "Vgs 扰动", "V", m.vgs_disturbance_v),
            ("Eon", "开通能量", "J", m.eon_j),
            ("Eoff", "关断能量", "J", m.eoff_j),
        ] {
            metrics.push(metric(
                &format!("{}{key}", case.variant),
                &format!("{label} {name}"),
                unit,
                value,
            ));
        }
        if let Some(v) = m.ringing_hz {
            metrics.push(metric(
                &format!("{}Ringing", case.variant),
                &format!("{label} 振铃频率"),
                "Hz",
                v,
            ));
        }
        let mut rows = String::from("时间_s,Vds_V,Vgs_V,Ids_A,Vsw_V,负载电流_A,驱动_V,高侧Vgs_V\n");
        for x in &case.waveform {
            writeln!(
                rows,
                "{},{},{},{},{},{},{},{}",
                x.time_s, x.vds_v, x.vgs_v, x.ids_a, x.vsw_v, x.load_a, x.gate_v, x.high_vgs_v
            )
            .unwrap();
        }
        files.insert(format!("{}.csv", case.variant), rows);
        files.insert(format!("{}.cir", case.variant), case.spice.clone());
    }
    let converged = r.cases.len() == 3 && r.cases.iter().all(|v| v.converged);
    r.diagnostics.extend(network.diagnostics.clone());
    let mut output = json!(r);
    output["extraction"] = json!(network);
    Ok(Outcome {
        converged,
        diagnostics: r.diagnostics,
        metrics,
        output,
        files,
    })
}

pub(super) fn markdown(
    r: &ExperimentRecord,
    output: &Value,
    files: &BTreeMap<String, String>,
) -> String {
    let note = if output["transient"]["finished"] == false {
        "已到暂停时刻，保留检查点，当前结果不能代替完整周期"
    } else if r.converged {
        "本次计算满足相应数值判据"
    } else {
        "未通过全部数值判据，禁用优劣排序"
    };
    let mut md = format!(
        "# PCB {}\n\n**{}。{}。**\n\n运行 ID 为 `{}`。板文件摘要为 `{}`。分析输入摘要为 `{}`。\n\n",
        r.title, note, r.measurements, r.run_id, r.board_sha256, r.input_digest
    );
    if let Some(parent) = &r.parent {
        writeln!(
            md,
            "使用直流记录 `{}` 最细档的铜损，上游清单摘要为 `{}`。\n",
            parent.run_id, parent.manifest_hash
        )
        .unwrap();
    }
    if let Some(temp) = output.get("temperature") {
        writeln!(
            md,
            "等效铜温为 {} ℃，来自热记录 `{}`。按铜面积加权，热记录清单摘要为 `{}`。\n",
            temp["meanC"],
            temp["runId"].as_str().unwrap_or_default(),
            temp["manifestHash"].as_str().unwrap_or_default()
        )
        .unwrap();
    }
    md.push_str("## 结果\n\n| 指标 | 数值 | 单位 |\n|---|---:|---|\n");
    for m in &r.metrics {
        writeln!(md, "| {} | {:.9e} | {} |", m.title, m.value, m.unit).unwrap();
    }
    if let Some(rows) = output["levels"].as_array() {
        md.push_str("\n## 分档复算\n\n");
        for (i, row) in rows.iter().enumerate() {
            if let Some(max) = row["maxC"].as_f64() {
                writeln!(
                    md,
                    "- 第 {} 档有 {} 个热节点，最高板温 {:.5} ℃，热平衡残差 {} W。",
                    i + 1,
                    row["nodes"],
                    max,
                    row["residualW"]
                )
                .unwrap();
            } else {
                writeln!(
                    md,
                    "- 第 {} 档的串联回路电感为 {} H，最大功率误差为 {}。",
                    i + 1,
                    row["loopInductanceH"],
                    row["maxPowerError"]
                )
                .unwrap();
            }
        }
    }
    md.push_str("\n## 适用范围与复算\n\n");
    for d in &r.diagnostics {
        writeln!(md, "- `{}` {}。{}", d.code, d.message, d.suggestion).unwrap();
    }
    md.push_str("\n源板和配置已冻结。请在本目录使用 `ddea pcb analyze study.json --settings experiment.json --out <新目录>` 重新计算。");
    if r.parent.is_some() {
        md.push_str("复算时须另加 `--copper <已核验的上游直流运行目录>`，核对上游运行编号和摘要。");
    }
    md.push_str("\n\n");
    for name in files.keys() {
        writeln!(md, "- [数据文件 {name}]({name})").unwrap();
    }
    md
}
