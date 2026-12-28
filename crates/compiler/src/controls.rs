//! 同刻先求直通方程，再统一提交延迟、积分器和保持状态。
use super::*;
use ddea_control::{
    Output, analyze_graph,
    feedthrough::{Equation, solve},
};
use std::collections::BTreeSet;

struct Block {
    id: String,
    ty: String,
    inputs: Vec<String>,
    period: f64,
    phase: f64,
    tick: u64,
    state: f64,
    previous: f64,
    raw: Value,
}
impl Block {
    fn next(&self) -> f64 {
        self.phase + self.period * self.tick as f64
    }
    fn param(&self, k: &str, default: f64) -> Result<f64> {
        self.raw
            .get(k)
            .map_or(Some(default), Value::as_f64)
            .filter(|x| x.is_finite())
            .with_context(|| format!("控制块 {} 的参数 {k} 无效。", self.id))
    }
    fn affine(&self) -> Result<(f64, f64)> {
        Ok(match self.ty.as_str() {
            "Constant" => (self.param("value", f64::NAN)?, 0.),
            "Gain" => (self.param("bias", 0.)?, self.param("gain", f64::NAN)?),
            "Sum" => (self.param("bias", 0.)?, 1.),
            "UnitDelay" => (self.state, 0.),
            "StateSpace" => (self.param("c", 1.)? * self.state, self.param("d", 0.)?),
            _ => (0., 1.),
        })
    }
    fn candidate(&self, values: &Storage) -> Result<(f64, f64)> {
        let u = self.inputs.first().map_or(0., |id| values[id]);
        let mut state = self.state;
        let mut previous = self.previous;
        match self.ty.as_str() {
            "UnitDelay" => state = u,
            "PI" | "PID" => {
                state += u * self.param("ki", 0.)? * self.period;
                previous = u;
            }
            "StateSpace" => {
                let a = self.param("a", 0.)?;
                let h = a * self.period;
                state = h.exp() * state
                    + self.param("b", 1.)? * u * if a == 0. { self.period } else { h.exp_m1() / a };
            }
            _ => {}
        }
        ensure!(
            state.is_finite() && values[&self.id].is_finite(),
            "控制块 {} 输出或状态溢出。",
            self.id
        );
        Ok((state, previous))
    }
}
pub struct Controls {
    blocks: Vec<Block>,
    pub outputs: Storage,
    sensors: BTreeMap<String, Value>,
}
impl Controls {
    pub fn new(exp: &Value, period: f64, end: f64, channels: &[Value]) -> Result<Self> {
        let mut blocks = Vec::new();
        let mut outputs = Storage::new();
        let mut sensors = BTreeMap::new();
        let mut budget = 0.;
        for raw in exp["controls"].as_array().into_iter().flatten() {
            let id = raw["id"].as_str().context("控制块缺少标识。")?.to_owned();
            let ty = raw["type"].as_str().context("控制块缺少类型。")?.to_owned();
            let inputs = raw
                .get("inputs")
                .map(|v| serde_json::from_value::<Vec<String>>(v.clone()))
                .transpose()?
                .unwrap_or_default();
            let n = inputs.len();
            ensure!(
                match ty.as_str() {
                    "Constant" => n == 0,
                    "Sum" => n > 0,
                    "Gain" | "Limit" | "PI" | "PID" | "UnitDelay" | "ZOH" | "StateSpace" => n == 1,
                    _ => false,
                },
                "控制块 {id} 类型或输入数量无效。"
            );
            ensure!(
                !channels.iter().any(|c| c["id"] == id),
                "控制块 {id} 与通道重名。"
            );
            let mut block = Block {
                id: id.clone(),
                ty,
                inputs,
                period,
                phase: 0.,
                tick: 0,
                state: 0.,
                previous: 0.,
                raw: raw.clone(),
            };
            block.period = block.param("period", period)?;
            block.phase = block.param("phase", 0.)?;
            block.state = block.param("initial", 0.)?;
            ensure!(
                block.period > 0.
                    && (0.0..block.period).contains(&block.phase)
                    && block.phase < end,
                "控制块 {id} 的周期或相位无效。"
            );
            budget += end / block.period;
            block.affine()?;
            ensure!(
                block.param("min", -f64::MAX)? <= block.param("max", f64::MAX)?,
                "控制块 {id} 限幅范围无效。"
            );
            outputs.insert(id, block.state);
            blocks.push(block);
        }
        ensure!(
            budget <= 2e6 && blocks.len() <= 128,
            "控制任务超过运行预算。"
        );
        for b in &blocks {
            for input in &b.inputs {
                if !outputs.contains_key(input) {
                    let c = channels
                        .iter()
                        .find(|c| {
                            c["id"] == *input && (c["kind"] == "voltage" || c["kind"] == "current")
                        })
                        .with_context(|| format!("控制块 {} 的输入 {input} 未绑定。", b.id))?;
                    sensors.insert(input.clone(), c.clone());
                }
            }
        }
        Ok(Self {
            blocks,
            outputs,
            sensors,
        })
    }
    pub fn next(&self) -> f64 {
        self.blocks
            .iter()
            .map(Block::next)
            .fold(f64::INFINITY, f64::min)
    }
    /// 预检复用同一套方程和状态范围校验，不推进时钟、积分或延时。
    pub fn preview(&self, plant: &Transient) -> Result<Storage> {
        if !same(self.next(), 0.) {
            return Ok(self.outputs.clone());
        }
        let values = self.evaluate(0., plant)?;
        for block in self.blocks.iter().filter(|b| same(b.next(), 0.)) {
            block.candidate(&values)?;
        }
        Ok(values)
    }
    fn evaluate(&self, t: f64, plant: &Transient) -> Result<Storage> {
        let mut values = self.outputs.clone();
        let point = plant.sample();
        let mut currents = None;
        for (id, c) in &self.sensors {
            let y = if c["kind"] == "voltage" {
                voltage(&point, c["p"].as_str().unwrap())?
                    - voltage(&point, c["n"].as_str().unwrap())?
            } else {
                if currents.is_none() {
                    currents = Some(plant.currents()?);
                }
                currents.as_ref().unwrap()[c["component"].as_str().unwrap()]
            };
            values.insert(id.clone(), y);
        }
        let due = self
            .blocks
            .iter()
            .filter(|b| same(t, b.next()))
            .map(|b| b.id.clone())
            .collect::<BTreeSet<_>>();
        let active = self
            .blocks
            .iter()
            .filter(|b| due.contains(&b.id))
            .collect::<Vec<_>>();
        let key = |id: &str| format!("block.{id}");
        let graph = active
            .iter()
            .map(|b| Output {
                id: key(&b.id),
                dependencies: b
                    .inputs
                    .iter()
                    .filter(|id| due.contains(*id) && b.affine().is_ok_and(|a| a.1 != 0.))
                    .map(|s| key(s))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
            })
            .collect::<Vec<_>>();
        for group in analyze_graph(&graph).map_err(anyhow::Error::msg)? {
            let members = group
                .members
                .iter()
                .map(|&i| active[i].id.as_str())
                .collect::<BTreeSet<_>>();
            let mut eq = Vec::new();
            for &i in &group.members {
                let b = active[i];
                let (mut bias, gain) = b.affine()?;
                let mut terms = BTreeMap::new();
                for id in &b.inputs {
                    if members.contains(id.as_str()) {
                        *terms.entry(key(id)).or_insert(0.) += gain;
                    } else {
                        bias += gain * values[id];
                    }
                }
                if matches!(b.ty.as_str(), "PI" | "PID" | "Limit") {
                    ensure!(
                        group.cycle.is_empty(),
                        "限幅或控制状态参与直通环 {members:?}，请显式增加延时。"
                    );
                    if b.ty != "Limit" {
                        let u = bias;
                        bias = b.param("bias", 0.)?
                            + b.state
                            + b.param("kp", 0.)? * u
                            + b.param("ki", 0.)? * u * b.period
                            + b.param("kd", 0.)? * (u - b.previous) / b.period;
                    }
                    bias = bias.clamp(b.param("min", -f64::MAX)?, b.param("max", f64::MAX)?);
                }
                eq.push(Equation::affine(
                    &key(&b.id),
                    bias,
                    &terms
                        .iter()
                        .map(|(k, v)| (k.as_str(), *v))
                        .collect::<Vec<_>>(),
                ));
            }
            let solved = solve(&eq)
                .map_err(|_| anyhow::anyhow!("控制直通方程无唯一解，相关路径 {members:?}。"))?;
            for id in members {
                values.insert(id.to_owned(), solved[&key(id)]);
            }
        }
        Ok(values)
    }
    pub fn sample(&mut self, t: f64, plant: &Transient) -> Result<()> {
        let values = self.evaluate(t, plant)?;
        for b in &mut self.blocks {
            if !same(t, b.next()) {
                continue;
            }
            (b.state, b.previous) = b.candidate(&values)?;
            b.tick += 1;
            self.outputs.insert(b.id.clone(), values[&b.id]);
        }
        Ok(())
    }
}
