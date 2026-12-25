//! 每份导出与桌面读取同一份数值。A/B 只比较同口径的域内压差。
use super::{PathResult, Record, Result, local};
use ddea_pcb::{Diagnostic, Port};
use serde::Serialize;
use std::{collections::BTreeMap, fmt::Write as _, fs::File, io::Write, path::Path};

fn markdown(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('|', "&#124;")
        .replace(['\r', '\n'], " ")
}

fn csv(text: &str) -> String {
    let prefix = if text.trim_start().starts_with(['=', '+', '-', '@']) {
        "'"
    } else {
        ""
    };
    format!("\"{prefix}{}\"", text.replace('"', "\"\""))
}

fn port(p: &Port) -> String {
    format!("{}.{} / {}", p.reference, p.pin, p.layer)
}

fn status(record: &Record) -> &'static str {
    if record.study.mesh.levels == 1 {
        "未验证网格收敛"
    } else if record.converged {
        "三档复算，末两档收敛"
    } else {
        "网格未收敛，不能作为对照基线"
    }
}

pub(super) fn exports(record: &Record) -> [(&'static str, String); 4] {
    let study = &record.study;
    let m = &study.material;
    let mut ports = String::from(
        "路径,档次,端口,位号与引脚,对象ID,网络,设定电流_A,反力电流_A,电位_V,路径压降_V,等效电阻_Ω,铜损_W\r\n",
    );
    let mut vias = String::from("路径,档次,对象ID,上层,下层,电阻_Ω,电流_A,损耗_W\r\n");
    let mut losses = String::from("路径,档次,类型,图层或孔段,对象ID,损耗_W\r\n");
    let mut md = format!(
        "# PCB 直流分析报告\n\n**{}。未经同板实测校准。**\n\n运行 ID 为 {}。板文件摘要为 {}，求解输入摘要为 {}。\n\n",
        status(record),
        record.run_id,
        study.board_sha256,
        record.input_digest
    );
    let _ = writeln!(
        md,
        "工作温度 {} ℃，电阻率 {} Ω·m。材料来源为{}。忽略接触电阻和自热，不用于温升、载流量或开关瞬态判定。孔电流以顶层流向底层为正。\n",
        study.temperature_c,
        m.resistivity_ohm_m,
        markdown(&m.source)
    );
    for layer in &record.layers {
        let thickness = m
            .thickness_m
            .get(&layer.name)
            .copied()
            .or(layer.thickness_m);
        let z = m.z_m.get(&layer.name).copied().or(layer.z_m);
        let format_m = |v: Option<f64>| {
            v.map(|t| format!("{:.6} µm", t * 1e6))
                .unwrap_or_else(|| "未给出".into())
        };
        let source = |overridden| {
            if overridden {
                "配置覆盖"
            } else {
                "板文件"
            }
        };
        let _ = writeln!(
            md,
            "- {} 的铜厚为{}（{}），中心高度为{}（{}）",
            markdown(&layer.name),
            format_m(thickness),
            source(m.thickness_m.contains_key(&layer.name)),
            format_m(z),
            source(m.z_m.contains_key(&layer.name))
        );
    }
    if let Some(t) = m.plating_m {
        let _ = writeln!(
            md,
            "- 单侧孔铜厚度为 {} µm，孔径约定为{}",
            t * 1e6,
            if m.diameter_kind.as_deref() == Some("finished") {
                "成品内径"
            } else {
                "未指定"
            }
        );
    }
    for (id, t) in &m.via_plating_m {
        let _ = writeln!(md, "- 孔 {} 单侧孔铜覆盖为 {} µm", markdown(id), t * 1e6);
    }
    if let Some(variable) = &study.research_variable {
        let _ = writeln!(md, "- 研究变量为 {}", markdown(variable));
    }
    for (index, (path, result)) in study.paths.iter().zip(&record.paths).enumerate() {
        let _ = writeln!(
            md,
            "\n## 路径 {}　{}\n\n{} → {}，{} A。\n",
            index + 1,
            markdown(&path.name),
            markdown(&port(&path.inlet)),
            markdown(&port(&path.outlet)),
            path.current_a
        );
        md.push_str("|档次|三角形|最大边长 mm|最小质量|压降 mV|电阻 mΩ|铜损 W|相对残差|电流误差|功率误差|\n|---|---|---|---|---|---|---|---|---|---|\n");
        let name = csv(&path.name);
        for (j, level) in result.levels.iter().enumerate() {
            let s = &level.solution;
            let n = j + 1;
            let _ = writeln!(
                md,
                "|{n}|{}|{:.6}|{:.6}|{:.9}|{:.9}|{:.9}|{:.3e}|{:.3e}|{:.3e}|",
                level.stats.triangles,
                level.stats.max_edge_m * 1e3,
                level.stats.min_quality,
                s.voltage_drop_v * 1e3,
                s.resistance_ohm * 1e3,
                s.copper_loss_w,
                s.residual,
                s.current_error,
                s.power_error
            );
            for (k, (role, p, amps, reaction, v)) in [
                (
                    "流入",
                    &path.inlet,
                    path.current_a,
                    s.inlet_current_a,
                    s.voltage_drop_v,
                ),
                (
                    "流出",
                    &path.outlet,
                    -path.current_a,
                    s.outlet_current_a,
                    0.0,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let _ = write!(
                    ports,
                    "{name},{n},{role},{},{},{},{amps},{reaction},{v},{},{},{}\r\n",
                    csv(&port(p)),
                    csv(&result.port_ids[k]),
                    csv(&result.port_nets[k]),
                    s.voltage_drop_v,
                    s.resistance_ohm,
                    s.copper_loss_w
                );
            }
            for (&layer, w) in &s.layer_losses_w {
                let _ = write!(
                    losses,
                    "{name},{n},铜层,{},,{w}\r\n",
                    csv(&record.layers[layer].name)
                );
            }
            for via in &s.vias {
                let [a, b] = via.layers.map(|k| &record.layers[k].name);
                let _ = write!(
                    vias,
                    "{name},{n},{},{},{},{},{},{}\r\n",
                    csv(&via.id),
                    csv(a),
                    csv(b),
                    via.resistance_ohm,
                    via.current_a,
                    via.loss_w
                );
                let _ = write!(
                    losses,
                    "{name},{n},孔筒,{},{},{}\r\n",
                    csv(&format!("{a} → {b}")),
                    csv(&via.id),
                    via.loss_w
                );
            }
        }
        md.push('\n');
        for (i, c) in result.changes.iter().enumerate() {
            let _ = writeln!(
                md,
                "- 第 {} 至 {} 档的压降变化 {:.6e} V，铜损变化 {:.6e} W，{}",
                i + 1,
                i + 2,
                c.voltage_change,
                c.loss_change,
                if c.passed {
                    "满足门限"
                } else {
                    "超出门限"
                }
            );
        }
        if let Some(last) = result.levels.last() {
            for (i, voltage) in last.probe_v.iter().enumerate() {
                let _ = writeln!(md, "- 最细档测点 {} 的差分电压为 {} V", i + 1, voltage);
            }
            for (i, mean) in last.section_apm2.iter().enumerate() {
                let _ = writeln!(
                    md,
                    "- 最细档截面 {} 的平均法向电流密度为 {:.6} A/mm²",
                    i + 1,
                    mean * 1e-6
                );
            }
        }
    }
    if let Some(sum) = totals(record) {
        let _ = writeln!(
            md,
            "\n## 选段汇总\n\n最细档压降 {:.9} mV，等效电阻 {:.9} mΩ，铜损 {:.9} W。各参考域独立，仅汇总各段差分量。\n",
            sum[0] * 1e3,
            sum[1] * 1e3,
            sum[2]
        );
    }
    for d in &record.diagnostics {
        let _ = writeln!(md, "- {}", markdown(&d.to_string()));
    }
    md.push_str("\n## 复算与明细\n\n在本目录执行 `ddea pcb run study.json --out <新目录>`，板文件已冻结在 `board.bin`。核对 [端口](ports.csv)、[过孔](vias.csv)、[分层损耗](losses.csv) 和 [逐档检查](checks.json)。\n");
    [
        ("report.md", md),
        ("ports.csv", ports),
        ("vias.csv", vias),
        ("losses.csv", losses),
    ]
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Delta {
    pub a: f64,
    pub b: f64,
    pub change: f64,
    pub relative_change: Option<f64>,
    pub resolved: bool,
}

fn delta(a: f64, b: f64, threshold: f64, valid: bool) -> Delta {
    let change = b - a;
    Delta {
        a,
        b,
        change,
        relative_change: if valid && a != 0.0 {
            Some(change / a)
        } else {
            None
        },
        resolved: valid && change.abs() > threshold,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub comparable: bool,
    pub reasons: Vec<String>,
    pub voltage_drop_v: Delta,
    pub resistance_ohm: Delta,
    pub copper_loss_w: Delta,
    pub via_currents_a: BTreeMap<String, Delta>,
}

fn totals(record: &Record) -> Option<[f64; 5]> {
    let mut sum = [0.; 5];
    for path in &record.paths {
        let s = &path.levels.last()?.solution;
        sum[0] += s.voltage_drop_v;
        sum[1] += s.resistance_ohm;
        sum[2] += s.copper_loss_w;
        if let Some(c) = path.changes.last() {
            sum[3] += c.voltage_change;
            sum[4] += c.loss_change;
        }
    }
    Some(sum)
}

fn via_map(path: &PathResult) -> BTreeMap<(&str, [usize; 2]), (f64, f64)> {
    path.levels
        .last()
        .into_iter()
        .flat_map(|level| level.solution.vias.iter().enumerate())
        .map(|(i, v)| {
            (
                (v.id.as_str(), v.layers),
                (
                    v.current_a,
                    path.changes
                        .last()
                        .and_then(|c| c.via_changes.get(i))
                        .copied()
                        .unwrap_or(0.),
                ),
            )
        })
        .collect()
}

pub fn compare(a: &Record, b: &Record) -> Comparison {
    let (x, y) = (&a.study, &b.study);
    let mut reasons = Vec::new();
    if !a.converged || !b.converged {
        reasons.push("两版均须完成三档复算并通过网格收敛检查".into());
    }
    if a.paths.len() != b.paths.len() {
        reasons.push("激励路径数不同".into());
    }
    for (i, (u, v)) in x.paths.iter().zip(&y.paths).enumerate() {
        if u.current_a != v.current_a {
            reasons.push(format!("路径 {} 激励电流不同", i + 1));
        }
        if u.inlet != v.inlet
            || u.outlet != v.outlet
            || a.paths.get(i).map(|p| &p.port_nets) != b.paths.get(i).map(|p| &p.port_nets)
        {
            reasons.push(format!("路径 {} 的端口、网络或极性不同", i + 1));
        }
        if u.probes != v.probes || u.sections != v.sections {
            reasons.push(format!("路径 {} 的测点或截面不同", i + 1));
        }
    }
    if x.research_variable != y.research_variable {
        reasons.push("研究变量声明不同".into());
    }
    let mut m = x.material.clone();
    let mut n = y.material.clone();
    if let Some(id) = x
        .research_variable
        .as_deref()
        .and_then(|s| s.strip_prefix("material.viaPlatingM."))
    {
        m.via_plating_m.remove(id);
        n.via_plating_m.remove(id);
        if x.board_sha256 != y.board_sha256 {
            reasons.push("单孔镀层试验必须使用同一版图".into());
        }
    }
    if x.temperature_c != y.temperature_c
        || serde_json::to_value(m).ok() != serde_json::to_value(n).ok()
        || serde_json::to_value(&a.layers).ok() != serde_json::to_value(&b.layers).ok()
    {
        reasons.push("温度、材料、层叠或未声明的孔铜参数不同".into());
    }
    if serde_json::to_value(&x.mesh).ok() != serde_json::to_value(&y.mesh).ok() {
        reasons.push("网格或求解设置不同".into());
    }
    let comparable = reasons.is_empty();
    let mut via_currents_a = BTreeMap::new();
    for (i, (u, v)) in a.paths.iter().zip(&b.paths).enumerate() {
        let other = via_map(v);
        for ((id, [top, bottom]), (ia, da)) in via_map(u) {
            if let Some((ib, db)) = other.get(&(id, [top, bottom])) {
                via_currents_a.insert(
                    format!("{i}/{id}/{top}-{bottom}"),
                    delta(ia, *ib, da + db, comparable),
                );
            }
        }
    }
    let [va, ra, wa, dva, dwa] = totals(a).unwrap_or_default();
    let [vb, rb, wb, dvb, dwb] = totals(b).unwrap_or_default();
    let amps = x.paths.first().map_or(1., |p| p.current_a);
    Comparison {
        comparable,
        reasons,
        voltage_drop_v: delta(va, vb, dva + dvb, comparable),
        resistance_ohm: delta(ra, rb, (dva + dvb) / amps, comparable),
        copper_loss_w: delta(wa, wb, dwa + dwb, comparable),
        via_currents_a,
    }
}

pub fn export_comparison(a: &Record, b: &Record, out: &Path) -> Result<Comparison> {
    let result = compare(a, b);
    let mut md = format!(
        "# PCB 布局对照\n\nA 的运行 ID 为 {}，B 的运行 ID 为 {}。未经同板实测校准。\n\n",
        a.run_id, b.run_id
    );
    if !result.comparable {
        let _ = writeln!(
            md,
            "两版不可比较，禁止排序。{}。\n",
            result.reasons.join("、")
        );
    }
    md.push_str("|指标|A|B|B−A|相对变化|判定|\n|---|---|---|---|---|---|\n");
    let mut row = |label: &str, d: &Delta| {
        let percent = d
            .relative_change
            .map_or("—".into(), |r| format!("{:.6}%", 100. * r));
        let verdict = if !result.comparable {
            "不可比"
        } else if !d.resolved {
            "当前网格下差异未分辨"
        } else if d.change > 0. {
            "增大"
        } else {
            "减小"
        };
        let _ = writeln!(
            md,
            "|{}|{}|{}|{}|{percent}|{verdict}|",
            markdown(label),
            d.a,
            d.b,
            d.change
        );
    };
    row("压降 V", &result.voltage_drop_v);
    row("电阻 Ω", &result.resistance_ohm);
    row("铜损 W", &result.copper_loss_w);
    for (key, d) in &result.via_currents_a {
        row(&format!("孔电流 {key} A"), d);
    }
    let err = || {
        Diagnostic::new(
            "pcb.report.write",
            "report",
            "无法导出 PCB 对照报告",
            "请使用未占用的本机文件路径",
        )
    };
    let mut file = File::create_new(local(out)?).map_err(|_| err())?;
    file.write_all(md.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|_| err())?;
    Ok(result)
}
