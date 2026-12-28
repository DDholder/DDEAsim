//! 同刻先求直通方程，再统一提交延迟、积分器和保持状态。
use super::*;
use ddea_control::{
    Adc, AdcConfig, Output, analyze_graph,
    feedthrough::{Equation, solve},
};
use ddea_project::ControlSource;
use std::borrow::Cow;
use std::collections::BTreeSet;

pub(super) fn continuous_source(raw: &Value) -> bool {
    raw["type"] == "Source"
        && raw.get("period").is_none()
        && matches!(
            raw["source"]["type"].as_str(),
            Some("Ramp" | "SineWave" | "TriangleWave" | "Clock")
        )
}

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Trigger,
    Latch,
    Publish,
}

struct Block {
    id: String,
    ty: String,
    inputs: Vec<String>,
    period: f64,
    phase: f64,
    tick: u64,
    state: f64,
    previous: f64,
    last_update: f64,
    weights: Vec<f64>,
    source: Option<ControlSource>,
    continuous: bool,
    edge: Edge,
    window: f64,
    latency: f64,
    adc: Option<Adc>,
    raw: Value,
}
impl Block {
    fn next(&self) -> f64 {
        // 离散边沿按绝对时间入队。连续信号按各自的采样时钟更新，与记录间隔无关。
        if self.tick > 0 {
            if self.continuous || matches!(self.ty.as_str(), "Constant" | "Integrator") {
                return f64::INFINITY;
            }
            let source = &self.raw["source"];
            if source["type"] == "Step" {
                let at = source["stepTime"].as_f64().unwrap();
                return if self.tick == 1 && at > 0. {
                    at
                } else {
                    f64::INFINITY
                };
            }
            if source["type"] == "PulseGenerator" {
                let start = source["phaseDelay"].as_f64().unwrap();
                let width = source["pulseWidth"].as_f64().unwrap() / 100.;
                let edge = self.tick - u64::from(start > 0.);
                if width == 0. || (width == 1. && edge > 0) {
                    return f64::INFINITY;
                }
                let phase = if edge % 2 == 1 { width } else { 0. };
                return start + ((edge / 2) as f64 + phase) * source["period"].as_f64().unwrap();
            }
        }
        let trigger = self.phase + self.period * self.tick as f64;
        match self.edge {
            Edge::Trigger => trigger,
            Edge::Latch => trigger + self.window,
            Edge::Publish => trigger + self.window + self.latency,
        }
    }
    fn latching(&self) -> bool {
        self.edge == Edge::Latch || (self.edge == Edge::Trigger && self.window == 0.)
    }
    fn converted(&self, input: f64) -> Result<f64> {
        // 绝对时间由本任务排队，量程、位数与舍入复用控制引擎的 ADC。
        let Some(mut adc) = self.adc.clone() else {
            return Ok(input);
        };
        adc.step(0, true, input, input)
            .map(|frame| frame.value)
            .map_err(|_| anyhow::anyhow!("ADC {} 采样值无效。", self.id))
    }
    fn advance_edge(&mut self, t: f64, values: &Storage, events: &mut Vec<Value>) {
        let mut log = |name: &str, left: f64, right: f64| {
            let mut entry = event(name, t, left, right);
            entry["stateChanges"] = json!({"block":self.id, "tick":self.tick, "sourceTime":self.phase + self.period * self.tick as f64});
            events.push(entry);
        };
        if self.ty == "ADC" && self.edge == Edge::Trigger {
            log("adc.trigger", 0., 1.);
            if self.window > 0. {
                self.edge = Edge::Latch;
                return;
            }
        }
        if matches!(self.ty.as_str(), "ADC" | "ISR") {
            if self.latching() {
                let sample = values[&self.inputs[0]];
                log(
                    if self.ty == "ADC" {
                        "adc.latch"
                    } else {
                        "isr.start"
                    },
                    sample,
                    sample,
                );
                if self.latency > 0. {
                    self.edge = Edge::Publish;
                    return;
                }
            }
            log(
                if self.ty == "ADC" {
                    "adc.ready"
                } else {
                    "isr.write"
                },
                self.state,
                values[&self.id],
            );
        }
        self.edge = Edge::Trigger;
        self.tick += 1;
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
            "Source" => (self.source.as_ref().unwrap().sample(self.next())?, 0.),
            "Gain" => (self.param("bias", 0.)?, self.param("gain", f64::NAN)?),
            "Sum" => (self.param("bias", 0.)?, 1.),
            "UnitDelay" | "Integrator" => (self.state, 0.),
            "ADC" | "ISR" if self.edge == Edge::Publish => (self.previous, 0.),
            "ADC" | "ISR" if !self.latching() || self.latency > 0. => (self.state, 0.),
            "StateSpace" => (self.param("c", 1.)? * self.state, self.param("d", 0.)?),
            _ => (0., 1.),
        })
    }
    fn integrated(&self, t: f64) -> Result<f64> {
        let value = self.state + (t - self.last_update) * self.previous;
        ensure!(value.is_finite(), "能量表 {} 在 {t} s 积分溢出。", self.id);
        Ok(value)
    }
    fn candidate(&self, values: &Storage) -> Result<(f64, f64)> {
        // 触发和就绪边沿复用已锁存的值，只有采样边沿需要读取传感器。
        let u = if self.latching() {
            self.inputs.first().map_or(0., |id| values[id])
        } else {
            0.
        };
        let mut state = self.state;
        let mut previous = self.previous;
        match self.ty.as_str() {
            "UnitDelay" => state = u,
            "ADC" | "ISR" => {
                state = values[&self.id];
                if self.latching() && self.latency > 0. {
                    previous = self.converted(u)?;
                }
            }
            // 本拍确认前一段积分，再锁存本拍的新功率。物理支路能量由电气求解器处理。
            "Integrator" => {
                state = values[&self.id];
                previous = u * self.param("gain", 1.)?;
            }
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
            state.is_finite() && previous.is_finite() && values[&self.id].is_finite(),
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
        for (index, raw) in exp["controls"].as_array().into_iter().flatten().enumerate() {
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
                    "Constant" | "Source" => n == 0,
                    "Comparator" | "Product" => n == 2,
                    "Sum" => n > 0,
                    "Gain" | "Limit" | "PI" | "PID" | "UnitDelay" | "ZOH" | "StateSpace"
                    | "Integrator" | "ADC" | "ISR" => n == 1,
                    _ => false,
                },
                "控制块 {id} 类型或输入数量无效。"
            );
            ensure!(
                !channels.iter().any(|c| c["id"] == id) && !outputs.contains_key(&id),
                "控制块 {id} 与通道重名。"
            );
            let source = if ty == "Source" {
                let path = format!("/experiment/controls/{index}/source");
                ensure!(
                    raw["source"]["id"] == id,
                    "数值源 {id} 的标识与控制块不符。"
                );
                Some(ControlSource::parse(&raw["source"], &path)?)
            } else {
                ensure!(
                    raw.get("source").is_none(),
                    "控制块 {id} 不接受数值源参数。"
                );
                None
            };
            let weights = if let Some(w) = raw.get("weights") {
                let w = serde_json::from_value::<Vec<f64>>(w.clone())
                    .with_context(|| format!("控制块 {id} 的输入权重无效。"))?;
                ensure!(
                    ty == "Sum" && w.len() == n && w.iter().all(|k| k.is_finite()),
                    "控制块 {id} 的权重与输入数量不符。"
                );
                w
            } else {
                vec![1.; n]
            };
            let mut block = Block {
                id: id.clone(),
                ty,
                inputs,
                period,
                phase: 0.,
                tick: 0,
                state: 0.,
                previous: 0.,
                last_update: 0.,
                weights,
                source,
                continuous: continuous_source(raw),
                edge: Edge::Trigger,
                window: 0.,
                latency: 0.,
                adc: None,
                raw: raw.clone(),
            };
            block.period = block.param("period", period)?;
            block.phase = block.param("phase", 0.)?;
            block.state = block.param("initial", 0.)?;
            if matches!(block.ty.as_str(), "ADC" | "ISR") {
                block.latency = block.param("latency", 0.)?;
                if block.ty == "ADC" {
                    block.window = block.param("window", 0.)?;
                    let bits = block.param("bits", 0.)?;
                    ensure!(
                        bits.fract() == 0. && (0.0..=32.).contains(&bits),
                        "ADC {id} 量化位数无效。"
                    );
                    if bits > 0. {
                        block.adc = Some(
                            Adc::new(AdcConfig {
                                bits: bits as u32,
                                lower: block.param("min", -10.)?,
                                upper: block.param("max", 10.)?,
                                ..Default::default()
                            })
                            .map_err(|_| anyhow::anyhow!("ADC {id} 的量程或位数无效。"))?,
                        );
                    }
                }
                ensure!(
                    block.latency >= 0.
                        && block.window >= 0.
                        && block.latency + block.window < block.period,
                    "控制块 {id} 的采样窗与处理延迟无效。"
                );
            }
            // 触发时钟相位接近周期末时，首个 ADC 就绪边沿可能落在下一周期。
            let phase_limit = if block.ty == "ISR" {
                2. * block.period
            } else {
                block.period
            };
            ensure!(
                block.period > 0.
                    && (0.0..phase_limit).contains(&block.phase)
                    && (block.phase < end || matches!(block.ty.as_str(), "ADC" | "ISR")),
                "控制块 {id} 的周期或相位无效。"
            );
            let waveform = &raw["source"];
            let exact = block.continuous
                || block.ty == "Constant"
                || matches!(waveform["type"].as_str(), Some("Step" | "PulseGenerator"));
            if exact && exp["wiringVersion"] == 2 {
                ensure!(
                    block.phase == 0.,
                    "数值源 {id} 按自身边沿更新，请将采样相位设为零。"
                );
            }
            budget += if waveform["type"] == "PulseGenerator" {
                2. + 2. * end / waveform["period"].as_f64().unwrap()
            } else if exact || block.ty == "Integrator" {
                2.
            } else {
                let edges = 1 + u8::from(block.window > 0.) + u8::from(block.latency > 0.);
                f64::from(edges) * end / block.period
            };
            let (bias, _) = block.affine()?;
            ensure!(
                block.param("min", -f64::MAX)? <= block.param("max", f64::MAX)?,
                "控制块 {id} 限幅范围无效。"
            );
            let initial = if (block.ty == "Constant" || block.source.is_some()) && block.phase == 0.
            {
                bias
            } else {
                block.state
            };
            outputs.insert(id, initial);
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
                            c["id"] == *input
                                && (matches!(
                                    c["kind"].as_str(),
                                    Some("voltage" | "current" | "gate" | "duty")
                                ) || c["role"] == "terminal"
                                    && matches!(c["kind"].as_str(), Some("power" | "energy")))
                        })
                        .with_context(|| format!("控制块 {} 的输入 {input} 未绑定。", b.id))?;
                    sensors.insert(input.clone(), c.clone());
                }
            }
        }
        let mut controls = Self {
            blocks,
            outputs,
            sensors,
        };
        if exp["wiringVersion"] == 2 {
            // 初次装配前可确定纯信号子图。依赖物理测量的部分保留初值，待电路预解后再采样。
            let mut deferred = controls.sensors.keys().cloned().collect::<BTreeSet<_>>();
            loop {
                let previous = deferred.len();
                for b in &controls.blocks {
                    if same(b.next(), 0.)
                        && b.affine()?.1 != 0.
                        && b.inputs.iter().any(|id| deferred.contains(id))
                    {
                        deferred.insert(b.id.clone());
                    }
                }
                if deferred.len() == previous {
                    break;
                }
            }
            controls.outputs = controls.solve_blocks(0., controls.outputs.clone(), &deferred)?;
        }
        Ok(controls)
    }
    pub fn next(&self) -> f64 {
        self.blocks
            .iter()
            .map(Block::next)
            .fold(f64::INFINITY, f64::min)
    }
    /// 保持型功率只在信号改变时更新。记录时补齐未满整拍的尾段，不推动控制时钟。
    pub fn record_outputs(&self, t: f64) -> Result<Cow<'_, Storage>> {
        let mut result = Cow::Borrowed(&self.outputs);
        for b in &self.blocks {
            if b.ty == "Integrator" {
                let source = self
                    .blocks
                    .iter()
                    .find(|src| src.continuous && src.id == b.inputs[0]);
                let value = if let Some(src) = source {
                    b.param("initial", 0.)?
                        + b.param("gain", 1.)? * src.source.as_ref().unwrap().integral(t)?
                } else {
                    b.integrated(t)?
                };
                ensure!(value.is_finite(), "能量表 {} 在 {t} s 积分溢出。", b.id);
                result.to_mut().insert(b.id.clone(), value);
            } else if b.continuous {
                result
                    .to_mut()
                    .insert(b.id.clone(), b.source.as_ref().unwrap().sample(t)?);
            }
        }
        Ok(result)
    }
    /// 预检复用同一套方程和状态范围校验，不推进时钟、积分或延时。
    pub fn preview(&self, plant: &Transient, gates: &Gates, duties: &Storage) -> Result<Storage> {
        if !same(self.next(), 0.) {
            return Ok(self.outputs.clone());
        }
        let values = self.evaluate(0., plant, gates, duties)?;
        for block in self.blocks.iter().filter(|b| same(b.next(), 0.)) {
            block.candidate(&values)?;
        }
        Ok(values)
    }
    fn evaluate(
        &self,
        t: f64,
        plant: &Transient,
        gates: &Gates,
        duties: &Storage,
    ) -> Result<Storage> {
        let mut values = self.record_outputs(t)?.into_owned();
        let point = plant.settled();
        if self.sensors.is_empty() {
            return self.solve_blocks(t, values, &BTreeSet::new());
        }
        let sensors = self
            .blocks
            .iter()
            .filter(|b| b.ty == "Integrator" || b.latching() && same(t, b.next()))
            .flat_map(|b| b.inputs.iter())
            .filter_map(|id| self.sensors.get_key_value(id))
            .collect::<BTreeMap<_, _>>();
        let mut needed = sensors
            .values()
            .filter(|c| c["kind"] == "current" || c["kind"] == "power")
            .filter_map(|c| c["component"].as_str())
            .peekable();
        let currents = if needed.peek().is_some() {
            plant.feedback_currents(needed)?
        } else {
            Storage::new()
        };
        for (id, c) in sensors {
            let get = |k: &str| c[k].as_str().unwrap_or("");
            let volts =
                || -> Result<f64> { Ok(voltage(point, get("p"))? - voltage(point, get("n"))?) };
            let amps = || {
                currents
                    .get(get("component"))
                    .copied()
                    .with_context(|| format!("反馈信号 {id} 的支路电流缺失。"))
            };
            let sign = c["sign"].as_f64().unwrap_or(1.);
            let y = match get("kind") {
                "voltage" => volts()?,
                "current" => amps()?,
                "power" => plant.terminal_power(volts()?, amps()?) * sign,
                "energy" => plant.terminal_energy(get("meter"))? * sign,
                "gate" => u8::from(
                    *gates
                        .get(get("drive"))
                        .with_context(|| format!("反馈信号 {id} 的开关状态缺失。"))?,
                ) as f64,
                "duty" => *duties
                    .get(get("drive"))
                    .with_context(|| format!("反馈信号 {id} 的占空比缺失。"))?,
                _ => anyhow::bail!("反馈信号 {id} 类型无效。"),
            };
            ensure!(y.is_finite(), "反馈信号 {id} 的值无效。");
            values.insert(id.clone(), y);
        }
        self.solve_blocks(t, values, &BTreeSet::new())
    }
    fn solve_blocks(
        &self,
        t: f64,
        mut values: Storage,
        deferred: &BTreeSet<String>,
    ) -> Result<Storage> {
        let due = self
            .blocks
            .iter()
            .filter(|b| same(t, b.next()) && !deferred.contains(&b.id))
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
                for (id, weight) in b.inputs.iter().zip(&b.weights) {
                    let gain = gain * weight;
                    if gain == 0. {
                        continue;
                    }
                    if members.contains(id.as_str()) {
                        *terms.entry(key(id)).or_insert(0.) += gain;
                    } else {
                        bias += gain * values[id];
                    }
                }
                if b.adc.is_some() && gain != 0. {
                    ensure!(
                        group.cycle.is_empty(),
                        "量化采样参与直通环 {members:?}，请显式设置转换延时。"
                    );
                    bias = b.converted(bias)?;
                } else if matches!(
                    b.ty.as_str(),
                    "PI" | "PID" | "Limit" | "Comparator" | "Product"
                ) {
                    ensure!(
                        group.cycle.is_empty(),
                        "非线性控制块参与直通环 {members:?}，请显式增加延时。"
                    );
                    if b.ty == "Comparator" {
                        bias = u8::from(values[&b.inputs[0]] > values[&b.inputs[1]]) as f64;
                    } else if b.ty == "Product" {
                        bias = b.param("gain", 1.)? * values[&b.inputs[0]] * values[&b.inputs[1]];
                    } else if b.ty != "Limit" {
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
    pub fn sample(
        &mut self,
        t: f64,
        plant: &Transient,
        gates: &Gates,
        duties: &Storage,
        events: &mut Vec<Value>,
    ) -> Result<()> {
        let values = self.evaluate(t, plant, gates, duties)?;
        self.commit(t, &values, events)
    }
    fn commit(&mut self, t: f64, values: &Storage, events: &mut Vec<Value>) -> Result<()> {
        // 任一候选状态校验失败时，所有控制块保持上一拍，避免局部推进时钟。
        let accepted = self
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| b.ty == "Integrator" || same(t, b.next()))
            .map(|(index, b)| Ok((index, b.candidate(values)?)))
            .collect::<Result<Vec<_>>>()?;
        for (index, next) in accepted {
            let b = &mut self.blocks[index];
            b.advance_edge(t, values, events);
            (b.state, b.previous) = next;
            b.last_update = t;
            self.outputs.insert(b.id.clone(), values[&b.id]);
        }
        for b in self.blocks.iter().filter(|b| b.continuous) {
            self.outputs.insert(b.id.clone(), values[&b.id]);
        }
        Ok(())
    }
}
