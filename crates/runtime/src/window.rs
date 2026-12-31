//! 从 G1 或通用 L1 完整记录只读提取 Buck 的 L2 开环激励。SPICE 从预运行起点计时。
mod circuit;
use anyhow::{Context, Result, ensure};
use ddea_project::{BuckLoad, BuckPlant, BuckTiming, local_root, read_json, verify_snapshot};
use ddea_record::verify_record;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

fn seconds(tick: u64) -> f64 {
    tick as f64 * BuckTiming::TICK_SECONDS
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    start_tick: u64,
    end_tick: u64,
    #[serde(default)]
    pre_run_ticks: u64,
}

impl Request {
    fn origin(&self) -> Result<u64> {
        let origin = self
            .start_tick
            .checked_sub(self.pre_run_ticks)
            .context("短窗预运行早于首个 L1 样本")?;
        ensure!(
            self.start_tick < self.end_tick && self.end_tick <= BuckTiming::MAX_TICK,
            "短窗起止刻度无效或超出 L1 支持的时长"
        );
        Ok(origin)
    }
}

/// P4 网表只有一个恒定负载。起点取右极限，终点仍属于观察区间；
/// 即使多支路同时变化后等效值恰好不变，也不能隐去其中的真实阶跃。
pub fn load_ohms(loads: &[BuckLoad], origin: u64, end: u64) -> Result<f64> {
    let mut ids = BTreeSet::new();
    let mut conductance = 0.;
    for load in loads {
        ensure!(
            !load.id.trim().is_empty()
                && ids.insert(&load.id)
                && load.initial.is_finite()
                && load.initial > 0.,
            "短窗负载标识重复、为空或初始阻值无效"
        );
        if let Some((at, right)) = load.step {
            ensure!(
                right.is_finite() && right > 0. && right != load.initial,
                "短窗负载阶跃值无效"
            );
            ensure!(
                at <= origin || at > end,
                "短窗或预运行跨越负载 {} 在第 {at} 拍的阶跃",
                load.id
            );
        }
        conductance += load.ohms_at(origin).recip();
    }
    let ohms = if let [load] = loads {
        load.ohms_at(origin)
    } else {
        conductance.recip()
    };
    ensure!(ohms.is_finite() && ohms > 0., "短窗缺少有效的等效负载");
    Ok(ohms)
}

struct Circuit<'a> {
    timing: BuckTiming,
    plant: BuckPlant,
    switch_id: &'a str,
    load_ohm: f64,
}

fn circuit(model: &Value, origin: u64, end: u64) -> Result<Circuit<'_>> {
    let timing = BuckTiming::from_model(model)?;
    ensure!(end <= timing.end(), "短窗终点超过冻结 L1 实验的停止时间");
    // 接口时钟是模板标称值；实际 PWM 周期和记录长度由实验决定。
    ensure!(
        model["clocks"].as_array().is_some_and(|clocks| {
            clocks.len() == 1 && clocks[0]["period"].as_f64() == Some(1e-5)
        }),
        "冻结电路的 Buck 接口时钟无效"
    );
    let plant = BuckPlant::from_model(model)?;
    ensure!(
        !plant.has_input_resistance,
        "L2 短窗只支持电源直连高侧开关，不能忽略输入串联电阻的压降。"
    );
    ensure!(
        plant.dynamic_loads.is_empty(),
        "L2 短窗不支持逐刻度变化的可变电阻，请改用常量或阶跃负载。"
    );
    // Q1 是 P4 卡的高侧器件槽位，源电路的唯一高侧开关保留其实际标识。
    let switch_id = model["components"]
        .as_array()
        .and_then(|parts| {
            parts
                .iter()
                .find(|c| matches!(c["type"].as_str(), Some("Switch" | "IGBT")))
        })
        .and_then(|c| c["id"].as_str())
        .context("冻结电路缺少高侧开关标识")?;
    let load_ohm = load_ohms(&plant.loads, origin, end)?;
    Ok(Circuit {
        timing,
        plant,
        switch_id,
        load_ohm,
    })
}

// 即使窗口外的提交也要检查：P2 校验和不能证明 G1 时钟连续或事件左右值正确。
fn signals(
    frames: &[Value],
    origin: u64,
    request: &Request,
    circuit: &Circuit<'_>,
) -> Result<(Value, Value, Vec<Value>)> {
    let plant = &circuit.plant;
    let mut initial = json!({
        "busV":plant.bus_v, "inductanceH":plant.inductance_h, "capacitanceF":plant.capacitance_f,
        "loadOhm":circuit.load_ohm
    });
    let mut gates = Vec::new();
    let mut start_state = Value::Null;
    let mut tick = 0;
    let mut previous = 0; // BuckRun 在第零拍之前关断高侧开关。
    let end = circuit.timing.end();
    let mut changes: BTreeMap<_, _> = plant
        .loads
        .iter()
        .filter_map(|load| {
            let (at, right) = load.step?;
            (at <= end).then_some((load.id.as_str(), (at, load.initial, right)))
        })
        .collect();
    for frame in frames {
        let units = &frame["units"];
        ensure!(
            frame["microstep"] == 0
                && units["gate"] == "1"
                && units["iL"] == "A"
                && units["vout"] == "V",
            "第 {} 次提交的 G1 微步或信号单位无效",
            frame["s"]
        );
        let rows = frame["trace"].as_array().context("短窗缺少采样轨迹")?;
        let events = frame["events"].as_array().context("短窗缺少事件记录")?;
        let mut edges = events.iter().filter(|e| e["source"] == "gate");
        for e in events {
            let source = e["source"].as_str().context("短窗事件缺少来源")?;
            if matches!(
                source,
                "gate" | "pwm.load" | "adc.latch" | "adc.ready" | "isr.write"
            ) {
                continue;
            }
            let (at, left, right) = changes
                .remove(source)
                .with_context(|| format!("短窗含重复或未声明的负载事件：{source}"))?;
            ensure!(
                e["tick"] == at
                    && (tick..tick + rows.len() as u64).contains(&at)
                    && e["left"].as_f64() == Some(left)
                    && e["right"].as_f64() == Some(right),
                "负载 {source} 的阶跃与冻结电路或提交区间不符"
            );
        }
        for row in rows {
            ensure!(
                row.as_array()
                    .is_some_and(|a| a.len() == if plant.gate_drive.is_some() { 5 } else { 4 })
                    && row[0].as_f64() == Some(seconds(tick))
                    && row[1].is_number()
                    && row[2].is_number(),
                "第 {tick} 拍时间无效或缺少储能状态"
            );
            let gate = row[3]
                .as_u64()
                .filter(|&g| g <= 1)
                .with_context(|| format!("第 {tick} 拍缺少实际门极或电平不是二值"))?;
            if tick == 0 {
                // 并联支路经电路初值求解再求和，允许浮点舍入差，不改写实测状态。
                let matches_initial = |sample: &Value, expected: f64| {
                    sample
                        .as_f64()
                        .is_some_and(|v| (v - expected).abs() <= 1e-10 * expected.abs().max(1.))
                };
                ensure!(
                    matches_initial(&row[1], plant.initial_voltage)
                        && matches_initial(&row[2], plant.initial_current),
                    "初始储能状态与 G1 冻结快照不符"
                );
            }
            if gate != previous {
                // 事件的 time 是提交时间，以 tick 核对实际门极翻转时刻。
                let event = edges
                    .next()
                    .with_context(|| format!("第 {tick} 拍缺少门极沿"))?;
                ensure!(
                    tick < end
                        && event["tick"] == tick
                        && event["left"].as_f64() == Some(previous as f64)
                        && event["right"].as_f64() == Some(gate as f64),
                    "第 {tick} 拍的门极沿时刻或左右极限不符"
                );
                if origin < tick && tick <= request.end_tick {
                    gates.push(json!({
                        "tick": tick, "time": seconds(tick-origin), "left": previous, "right": gate
                    }));
                }
            }
            if tick == origin {
                initial["vout"] = row[1].clone();
                initial["iL"] = row[2].clone();
                initial["gate"] = gate.into();
                initial["gateLeft"] = previous.into();
            }
            if tick == request.start_tick {
                start_state = json!({"vout":row[1], "iL":row[2], "gate":gate, "gateLeft":previous});
            }
            previous = gate;
            tick += 1;
        }
        let last = rows.last().context("短窗采样轨迹为空")?;
        let values = &frame["values"];
        ensure!(
            edges.next().is_none()
                && frame["time"] == last[0]
                && values["vout"] == last[1]
                && values["iL"] == last[2]
                && values["gate"] == last[3],
            "第 {} 次提交含多余的门极事件或边界不一致",
            frame["s"]
        );
    }
    ensure!(
        tick == end + 1 && changes.is_empty(),
        "Buck 采样时间轴不完整或缺少负载阶跃"
    );
    Ok((initial, start_state, gates))
}

/// 只从已校验的完整 L1 记录提取。initial 取预运行起点右极限，startState 用于
/// 在预运行后核对 L2 状态。此处不判定收敛。
pub fn extract(run: &Path, request: &Value) -> Result<Value> {
    ensure!(request.is_object(), "短窗须为区间对象");
    let manifest = read_json(run.join("manifest.json"))?;
    ensure!(
        manifest["runId"].as_str().is_some_and(|id| !id.is_empty())
            && matches!(
                manifest["engine"].as_str(),
                Some("buck-g1/1" | "circuit-l1/1")
            ),
        "短窗需要具有运行标识的 G1 Buck 或通用 L1 记录。"
    );
    let root = Path::new(
        manifest["projectRoot"]
            .as_str()
            .context("短窗缺少工程根目录")?,
    );
    ensure!(local_root(root), "短窗工程根目录须为本机绝对路径");
    let frozen = read_json(run.join("snapshot/input.json"))?;
    ensure!(frozen["digest"] == manifest["digest"], "短窗快照摘要不符");
    let snapshot = verify_snapshot(&frozen, root)?;
    if manifest["engine"] == "circuit-l1/1" {
        return circuit::extract(run, request, &manifest, &snapshot);
    }
    let request: Request = Request::deserialize(request).context("短窗刻度选择无效")?;
    let origin = request.origin()?;
    let circuit = circuit(&snapshot["model"], origin, request.end_tick)?;
    let frames = verify_record(run, &manifest, &snapshot)?;
    let (initial, start_state, gates) = signals(&frames, origin, &request, &circuit)?;
    let mut replay = json!({
        "initial":initial,"startState":start_state,"gates":gates,
        "openLoop":true, "side":"right", "tickSeconds":BuckTiming::TICK_SECONDS,
        "originTick":origin, "originSeconds":seconds(origin),
        "startTick":request.start_tick, "startSeconds":seconds(request.start_tick),
        "endTick":request.end_tick, "endSeconds":seconds(request.end_tick),
        "preRunTicks":request.pre_run_ticks, "preRunSeconds":seconds(request.pre_run_ticks),
        "durationSeconds":seconds(request.end_tick-origin),
        "tolerances":{"iLA":0.1,"voutV":0.1},
        "source":{"runId":manifest["runId"], "digest":manifest["digest"], "S":manifest["S"], "D":manifest["D"],
            "endTick":circuit.timing.end(), "switchId":circuit.switch_id, "loads":circuit.plant.loads}
    });
    if circuit.plant.gate_drive.is_some_and(|drive| drive.igbt) {
        replay["source"]["switchType"] = json!("IGBT");
        replay["source"]["notice"] =
            json!("开环重放（不向 L1 反馈）：MOS 卡仅重放通断沿，不是 IGBT 器件模型。");
    }
    Ok(replay)
}

#[cfg(test)]
mod tests;
