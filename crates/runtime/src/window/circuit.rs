//! 只读消费通用 L1 的完整 P2 记录。提交仅用于选择边界，驱动来自实际器件门极事件。
use super::*;
use ddea_project::{ControlSource, circuit_plan};
use ddea_record::verify_record_with;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    origin_commit: u64,
    start_commit: u64,
    end_commit: u64,
}

struct Buck<'a> {
    switch: &'a Value,
    coil: &'a Value,
    cap: &'a Value,
    load: &'a Value,
    bus_v: f64,
    gate_rc: bool,
    channels: [&'a str; 3],
    controlled_load: Option<(String, ControlSource)>,
}

fn across(part: &Value, a: &Value, b: &Value) -> bool {
    (part["p"] == *a && part["n"] == *b) || (part["n"] == *a && part["p"] == *b)
}

// P4 卡将开关与续流器件替换为器件模型。其他功率支路必须与实际网表逐一相符。
fn topology(plan: &Value) -> Result<Buck<'_>> {
    ensure!(plan["wiringVersion"] == 2, "通用 L1 短窗需要 V2 接线工程");
    let parts = plan["components"]
        .as_array()
        .context("缺少冻结的元件目录")?;
    let unique = |types: &[&str]| -> Result<&Value> {
        let mut matches = parts
            .iter()
            .filter(|p| p["type"].as_str().is_some_and(|t| types.contains(&t)));
        let part = matches
            .next()
            .with_context(|| format!("Buck 缺少 {} 支路", types[0]))?;
        ensure!(
            matches.next().is_none(),
            "Buck 需要唯一的 {} 支路",
            types[0]
        );
        Ok(part)
    };
    let switch = unique(&["Switch", "Mosfet", "IGBT"])?;
    let diode = unique(&["Diode"])?;
    let coil = unique(&["L"])?;
    let bus = &switch["p"];
    let sw = &switch["n"];
    let out = &coil["n"];
    let gate = &switch["gate"];
    let nodes = [bus, sw, out, gate];
    let ground = json!("0");
    ensure!(
        nodes
            .iter()
            .enumerate()
            .all(|(i, n)| n.is_string() && **n != "0" && !nodes[..i].contains(n))
            && diode["p"] == "0"
            && diode["n"] == *sw
            && coil["p"] == *sw,
        "短窗需要高侧开关、对地续流二极管和串联电感，且各节点不能短接"
    );
    let cap = parts
        .iter()
        .find(|p| p["type"] == "C" && p["p"] == *out && p["n"] == "0")
        .context("Buck 缺少正向输出电容")?;
    let load = parts
        .iter()
        .find(|p| {
            matches!(p["type"].as_str(), Some("R" | "VariableResistor")) && across(p, out, &ground)
        })
        .context("Buck 缺少并联输出电阻")?;
    let source = parts
        .iter()
        .find(|p| p["type"] == "Voltage" && p["p"] == *bus && p["n"] == "0")
        .context("Buck 缺少直连高侧开关的恒压电源")?;
    let driver = parts
        .iter()
        .find(|p| p["type"] == "Voltage" && p["n"] == *sw)
        .context("Buck 缺少以高侧开关源极为参考的驱动")?;
    let drive = &driver["p"];
    let gate_rc = drive != gate;
    if gate_rc {
        // L1 的栅极 RC 影响已记录的开关时刻。器件卡独立指定驱动，不向其重复并入 RC。
        ensure!(
            *drive != ground
                && !nodes.contains(&drive)
                && parts
                    .iter()
                    .any(|p| p["type"] == "R" && across(p, drive, gate))
                && parts
                    .iter()
                    .any(|p| p["type"] == "C" && across(p, gate, sw)),
            "高侧驱动仅支持直连或串联栅极电阻并接栅源电容"
        );
    }
    ensure!(
        parts.len() == if gate_rc { 9 } else { 7 }
            && source.get("pwmDrive").is_none()
            && source.get("signalControl").is_none()
            && plan["sources"].as_array().is_none_or(Vec::is_empty),
        "P4 短窗仅支持恒定母线、单个源极参考驱动和标准 Buck 功率回路，不可忽略额外支路或激励"
    );
    for p in [source, coil, cap] {
        ensure!(
            p["modelLevel"] != "engineering"
                || (["dcr", "esr", "esl", "internalResistance"]
                    .iter()
                    .all(|k| p[*k].as_f64().unwrap_or(0.) == 0.)
                    && p.get("leakageResistance").is_none()
                    && p.get("temperatureCurve").is_none()),
            "P4 短窗不能忽略 {} 的串联阻抗、漏电或温度曲线",
            p["id"]
        );
    }
    let bus_v = source["value"]
        .as_f64()
        .filter(|v| *v > 0.)
        .context("Buck 母线电压须为正")?;
    let controlled_load = if load["type"] == "VariableResistor" {
        let id = load["signalControl"]
            .as_str()
            .context("可变负载缺少数值源")?;
        let block = plan["controls"]
            .as_array()
            .and_then(|controls| controls.iter().find(|c| c["id"] == id))
            .context("可变负载缺少冻结的控制块")?;
        ensure!(
            block["type"] == "Source"
                && matches!(block["source"]["type"].as_str(), Some("Step" | "Constant")),
            "P4 短窗只支持恒定或阶跃电阻，不能冻结连续变化的负载"
        );
        Some((
            format!("Y{}", json!([id])),
            ControlSource::parse(&block["source"], "/controls/source")?,
        ))
    } else {
        None
    };
    // 测量计划可能只记录指定的通道，也允许同向别名。不能把调制器输出当作器件通断状态。
    let channels = plan["channels"].as_array().context("缺少冻结的通道目录")?;
    let channel = |kind: &str, unit: &str, key: &str, id: &Value| -> Result<&str> {
        channels.iter().find(|c| {
            c["kind"] == kind && c["side"] == "right" && c["unit"] == unit && c[key] == *id
                && (kind != "voltage" || c["n"] == "0")
                && (kind != "current" || (c["p"] == *sw && c["n"] == *out))
        }).and_then(|c| c["id"].as_str())
          .with_context(||format!("请在 L1 记录中选择 {} 的 {} 通道，短窗需要实际门极、正向电感电流和输出对地电压",id,unit))
    };
    Ok(Buck {
        switch,
        coil,
        cap,
        load,
        bus_v,
        gate_rc,
        channels: [
            channel("gate", "1", "drive", &switch["id"])?,
            channel("current", "A", "component", &coil["id"])?,
            channel("voltage", "V", "p", out)?,
        ],
        controlled_load,
    })
}

fn level(v: &Value) -> Result<u8> {
    match v.as_f64() {
        Some(0.) => Ok(0),
        Some(1.) => Ok(1),
        _ => anyhow::bail!("实际门极状态必须为数值 0 或 1"),
    }
}

// P2 允许同一物理时刻在累加与相乘之间有舍入差，不能把采样间隔内的沿取整到提交时刻。
fn coincident(a: f64, b: f64) -> bool {
    (a - b).abs() <= 32. * f64::EPSILON * a.abs().max(b.abs())
}

impl Buck<'_> {
    fn decode(
        &self,
        frames: &mut dyn Iterator<Item = Value>,
        selection: &Selection,
        manifest: &Value,
    ) -> Result<Value> {
        let switch = self.switch["id"].as_str().context("缺少高侧开关标识")?;
        let gate_source = format!("gate.{switch}");
        let [logical, current, voltage] = self.channels;
        let mut gate = 0;
        let mut previous = None;
        let mut last_edge = None;
        let mut gates = Vec::new();
        let (mut origin, mut start, mut end) = (0., 0., 0.);
        let (mut initial, mut start_state) = (Value::Null, Value::Null);
        let mut load = 0.;
        for frame in frames {
            let seq = frame["s"].as_u64().context("缺少提交序号")?;
            let t = frame["time"].as_f64().context("缺少提交时间")?;
            ensure!(previous.is_none_or(|p| p < t), "通用 L1 时钟未严格递增");
            let inside = seq > selection.origin_commit && seq <= selection.end_commit;
            let mut gate_left = gate;
            for event in frame["events"].as_array().context("缺少门极事件目录")? {
                if inside && event["source"] == self.load["id"] && event["unit"] == "Ω" {
                    anyhow::bail!("预运行或观察窗口内负载发生阶跃，请调整窗口");
                }
                if event["source"] != gate_source {
                    continue;
                }
                let at = event["eventTime"]
                    .as_f64()
                    .context("实际门极沿缺少物理时刻")?;
                let left = level(&event["left"])?;
                let right = level(&event["right"])?;
                ensure!(
                    at >= 0.
                        && (at <= t || coincident(at, t))
                        && previous.is_none_or(|p| at > p && !coincident(at, p))
                        && last_edge.is_none_or(|last| at > last)
                        && gate == left
                        && left != right,
                    "第 {seq} 次提交的 {gate_source} 时序或门极左右极限不一致"
                );
                gate_left = if coincident(at, t) { left } else { right };
                gate = right;
                last_edge = Some(at);
                if inside {
                    ensure!(gates.len() < 8192, "短窗超过 8192 个实际门极沿，请缩短窗口");
                    let relative = if seq == selection.end_commit && coincident(at, t) {
                        t - origin
                    } else {
                        at - origin
                    };
                    gates
                        .push(json!({"eventTime":at, "time":relative, "left":left, "right":right}));
                }
            }
            let values = &frame["values"];
            ensure!(
                level(&values[logical])? == gate,
                "第 {seq} 次提交的实际门极右极限与边沿不一致"
            );
            if seq == selection.origin_commit || inside {
                let ohms = if let Some((channel, source)) = &self.controlled_load {
                    let expected = source.sample(t)?;
                    ensure!(
                        values
                            .get(channel)
                            .is_none_or(|v| v.as_f64() == Some(expected)),
                        "负载阻值与冻结的数值源不一致"
                    );
                    expected
                } else {
                    self.load["value"].as_f64().context("缺少负载阻值")?
                };
                ensure!(
                    ohms > 0. && (!inside || ohms == load),
                    "预运行或观察窗口内负载无效或发生变化"
                );
                load = ohms;
            }
            let state = || json!({"iL":values[current], "vout":values[voltage], "gate":gate, "gateLeft":gate_left});
            if seq == selection.origin_commit {
                origin = t;
                initial = state();
                initial["inductanceH"] = self.coil["value"].clone();
                initial["capacitanceF"] = self.cap["value"].clone();
                initial["busV"] = json!(self.bus_v);
                initial["loadOhm"] = json!(load);
            } else if seq == selection.start_commit {
                start = t;
                start_state = state();
            } else if seq == selection.end_commit {
                end = t;
            }
            previous = Some(t);
        }
        ensure!(origin < start && start < end, "短窗边界缺少完整的 L1 提交");
        let notice = if self.switch["type"] == "IGBT" {
            "开环重放（不向 L1 反馈）：MOS 卡仅重放通断沿，不是 IGBT 器件模型。"
        } else {
            "开环重放（不向 L1 反馈）"
        };
        Ok(json!({
            "initial":initial,"startState":start_state,"gates":gates,"openLoop":true,"side":"right",
            "originCommit":selection.origin_commit,"startCommit":selection.start_commit,"endCommit":selection.end_commit,
            "originSeconds":origin,"startSeconds":start,"endSeconds":end,
            "preRunSeconds":start-origin,"durationSeconds":end-origin,
            "tolerances":{"iLA":0.1,"voutV":0.1},
            "source":{"engine":manifest["engine"],"runId":manifest["runId"],"digest":manifest["digest"],
                "S":manifest["S"],"D":manifest["D"],"endCommit":manifest["S"],
                "samplePeriod":manifest["worker"]["samplePeriod"],"endSeconds":manifest["worker"]["endTime"],
                "gateNetwork":if self.gate_rc {"seriesRC"} else {"direct"},
                "switchId":switch,"switchType":self.switch["type"],"inductorId":self.coil["id"],
                "capacitorId":self.cap["id"],"loadId":self.load["id"],"loadOhm":load,"notice":notice}
        }))
    }
}

pub(super) fn extract(
    run: &Path,
    request: &Value,
    manifest: &Value,
    snapshot: &Value,
) -> Result<Value> {
    let selection = Selection::deserialize(request)
        .context("通用 L1 短窗须指定预运行、观察起点和终点提交序号")?;
    ensure!(
        selection.origin_commit > 0
            && selection.origin_commit < selection.start_commit
            && selection.start_commit < selection.end_commit
            && manifest["S"]
                .as_u64()
                .is_some_and(|s| selection.end_commit <= s),
        "通用 L1 短窗提交序号须从 1 起严格递增且不超过记录末尾"
    );
    let plan = circuit_plan(snapshot)?;
    let buck = topology(&plan)?;
    verify_record_with(run, manifest, snapshot, |frames| {
        buck.decode(frames, &selection, manifest)
    })?
}
