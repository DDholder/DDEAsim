//! 从冻结的电路快照构建可重复执行的 L1 计划。
#![forbid(unsafe_code)]
use anyhow::Result;
use serde_json::Value;
use std::path::Path;

pub fn compile(snapshot: &Value, root: &Path) -> Result<Value> {
    CircuitRun::start(snapshot, root).map(|(_, r)| r)
}
mod controls;
mod drive;
use anyhow::{Context, ensure};
use controls::Controls;
use ddea_kernel::{Gates, Kind, Sample, Storage, SwitchOptions, Transient, circuit_network};
use ddea_project::{Diagnostics, ResistanceInput, circuit_loads, circuit_plan};
use drive::{Pwm, SampledPwm};
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};
const TICK: f64 = 1e-7;
fn same(a: f64, b: f64) -> bool {
    a == b || (a - b).abs() <= 32. * f64::EPSILON * a.abs().max(b.abs()).min(1e30)
}
fn voltage(point: &Sample, node: &str) -> Result<f64> {
    if node == "0" {
        return Ok(0.);
    }
    point
        .voltages
        .get(node)
        .copied()
        .with_context(|| format!("节点 {node} 缺少电位。"))
}
fn event(source: &str, t: f64, left: f64, right: f64) -> Value {
    json!({"eventTime":t,"source":source,"left":left,"right":right})
}
struct Change {
    time: f64,
    id: String,
    value: f64,
    kind: Kind,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Fault {
    time: f64,
    drive: String,
    active: bool,
}

pub struct CircuitRun {
    plant: Transient,
    channels: Vec<Value>,
    period: f64,
    end: f64,
    count: u64,
    seq: u64,
    drives: Vec<Pwm>,
    gates: Gates,
    commanded: Gates,
    blocked: Gates,
    faults: VecDeque<Fault>,
    enabled: Gates,
    sampled: Option<SampledPwm>,
    tick: u64,
    controls: Controls,
    pending: VecDeque<Change>,
    parameters: Storage,
    loads: BTreeMap<String, ResistanceInput>,
    initial: Vec<Value>,
}
fn numerical(error: anyhow::Error) -> anyhow::Error {
    if error.is::<Diagnostics>() {
        return error;
    }
    let reason = error.to_string();
    let (code, text) = if reason.contains("inconsistent initial") {
        (
            "circuit.initial_conflict",
            "初值或理想源约束冲突，请核对储能初值与极性。",
        )
    } else if reason.contains("underdetermined") {
        (
            "circuit.underdetermined",
            "方程欠定，请检查浮岛、理想源回路和电感割集。",
        )
    } else {
        (
            "circuit.initialization",
            "无法建立一致初值，请检查器件模式和控制端。",
        )
    };
    Diagnostics::one(code, "/components", format!("{text} {reason}")).into()
}

impl CircuitRun {
    pub fn start(snapshot: &Value, root: &Path) -> Result<(Self, Value)> {
        Self::build(snapshot, root, false)
    }
    /// 验证工具在同一冻结输入上模拟一次被拒绝的控制试算。工程字段不能选择此模式。
    pub fn with_rejection(snapshot: &Value, root: &Path) -> Result<(Self, Value)> {
        Self::build(snapshot, root, true)
    }
    fn build(snapshot: &Value, root: &Path, reject: bool) -> Result<(Self, Value)> {
        let mut plan = circuit_plan(snapshot)?;
        let exp = &snapshot["model"]["experiment"];
        let end = plan["endTime"].as_f64().unwrap();
        let period = plan["samplePeriod"].as_f64().unwrap();
        let count = plan["samples"].as_u64().unwrap();
        let cache = exp
            .get("cacheCapacity")
            .map_or(Some(16), Value::as_u64)
            .filter(|v| *v <= 64)
            .context("分解缓存容量应为 0 到 64。")?;
        let options = SwitchOptions {
            max_step: plan["maxStep"].as_f64().unwrap(),
            cache_capacity: cache as usize,
            ..Default::default()
        };
        let mut net = circuit_network(snapshot, root).map_err(numerical)?;
        let parts = plan["components"].as_array().unwrap();
        let mut loads = circuit_loads(exp, parts)?;
        let mut changes = Vec::new();
        for (id, input) in &loads {
            if let Some((time, value)) = input.step() {
                changes.push(Change {
                    time,
                    id: id.clone(),
                    value,
                    kind: Kind::R,
                });
            }
        }
        // 历史工程可包含一条普通电阻阶跃。允许同时使用独立的可变电阻。
        if let Some(step) = exp.get("step") {
            let id = step["component"]
                .as_str()
                .context("电阻阶跃缺少元件标识。")?;
            let initial = parts
                .iter()
                .find(|c| c["id"] == id && c["type"] == "R")
                .and_then(|c| c["value"].as_f64())
                .context("电阻阶跃未绑定普通电阻。")?;
            let time = step["time"]
                .as_f64()
                .filter(|x| *x >= 0.)
                .context("电阻阶跃时刻无效。")?;
            let value = step["value"]
                .as_f64()
                .filter(|x| *x > 0. && x.recip().is_finite())
                .context("电阻阶跃阻值无效。")?;
            if initial != value {
                changes.push(Change {
                    time,
                    id: id.into(),
                    value,
                    kind: Kind::R,
                });
            }
        }
        if let Some(sources) = exp.get("sources") {
            for s in sources.as_array().context("独立源时序须为数组。")? {
                let id = s["component"].as_str().context("阶跃缺少元件标识。")?;
                // 只允许调节原理图支路，不能让外部时序改写展开后的内阻或漏电阻。
                ensure!(!id.starts_with('/'), "阶跃不能绑定内部支路 {id}。");
                let kind = net
                    .linear
                    .iter()
                    .find(|p| {
                        p.id == id && matches!(p.kind, Kind::R | Kind::Voltage | Kind::Current)
                    })
                    .with_context(|| format!("阶跃未绑定普通电阻或独立源 {id}。"))?
                    .kind;
                let time = s["time"]
                    .as_f64()
                    .filter(|t| *t > 0. && *t <= end)
                    .context("阶跃时间超出范围。")?;
                let value = s["value"]
                    .as_f64()
                    .filter(|x| kind != Kind::R || (*x > 0. && x.recip().is_finite()))
                    .context("阶跃右值无效。")?;
                ensure!(!loads.contains_key(id), "可变电阻不能绑定两个激励。");
                changes.push(Change {
                    time,
                    id: id.to_owned(),
                    value,
                    kind,
                });
            }
        }
        loads.retain(|_, source| source.continuous());
        changes.sort_by(|a, b| a.time.total_cmp(&b.time).then_with(|| a.id.cmp(&b.id)));
        ensure!(
            !changes
                .windows(2)
                .any(|w| w[0].id == w[1].id && same(w[0].time, w[1].time)),
            "同刻重复设置同一支路。"
        );
        let drives = exp["drives"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| Pwm::parse(v, end))
            .collect::<Result<Vec<_>>>()?;
        let mut sampled = SampledPwm::bind(snapshot, reject)?;
        // 只替换求值器内部的参考端，保留报告中的原始物理端子与通道标识。
        let mut evaluation = plan.clone();
        let reference = |node: &str| plan["referenceDomains"][node] == node;
        for c in evaluation["channels"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .filter(|c| c["kind"] == "voltage")
        {
            for key in ["p", "n"] {
                if c[key].as_str().is_some_and(reference) {
                    c[key] = json!("0");
                }
            }
        }
        if let Some(pi) = &mut sampled {
            pi.map_references(reference);
        }
        let controls = Controls::new(exp, period, end, &evaluation)?;
        let mut enabled = Gates::new();
        let high = exp
            .get("gateVoltage")
            .map_or(Some(15.), Value::as_f64)
            .filter(|v| *v >= 0.)
            .context("门极高电平无效。")?;
        for c in parts.iter().filter(|c| c["drive"].is_string()) {
            let id = c["drive"].as_str().unwrap();
            let threshold = c
                .get("thresholdVoltage")
                .map_or(Some(5.), Value::as_f64)
                .filter(|v| *v > 0.)
                .context("门极阈值无效。")?;
            ensure!(
                enabled
                    .insert(id.into(), high > threshold)
                    .is_none_or(|x| x == (high > threshold)),
                "驱动 {id} 绑定了使能条件不同的开关。"
            );
        }
        let mut preview = Gates::new();
        for v in exp["drives"].as_array().into_iter().flatten() {
            let mut pwm = Pwm::parse(v, end)?;
            if v.get("control").is_none() {
                let h = pwm.update(0., &Storage::new())?;
                preview.insert(pwm.id.clone(), h && enabled[&pwm.id]);
            }
        }
        if let Some(pi) = &sampled {
            preview.insert(pi.id.clone(), pi.duty > 0. && enabled[&pi.id]);
        }
        if exp["initialization"] == "dc" {
            ensure!(net.devices.is_empty(), "开关网络暂仅支持储能初值。");
            let p = ddea_kernel::CircuitPlan::new(net.linear.clone())?;
            net.initial = ddea_kernel::storage_at(
                &p,
                &ddea_kernel::operating_point(&p, 0.).map_err(numerical)?,
            )?;
        } else {
            ensure!(
                exp.get("initialization").is_none() || exp["initialization"] == "storage",
                "未知初始化方式。"
            );
        }
        let mut faults: Vec<Fault> = exp
            .get("faults")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .context("保护事件的格式无效。")?
            .unwrap_or_default();
        faults.sort_by(|a, b| {
            a.time
                .total_cmp(&b.time)
                .then_with(|| a.drive.cmp(&b.drive))
        });
        ensure!(
            faults.len() <= 10000
                && !faults
                    .windows(2)
                    .any(|w| w[0].drive == w[1].drive && same(w[0].time, w[1].time)),
            "同刻保护命令重复或超出预算。"
        );
        for f in &faults {
            ensure!(
                enabled.contains_key(&f.drive) && f.time >= 0. && f.time < end,
                "保护事件的驱动 {} 或时刻无效。",
                f.drive
            );
            if f.time == 0. && f.active {
                preview.insert(f.drive.clone(), false);
            }
        }
        let parameters = net.linear.iter().map(|e| (e.id.clone(), e.value)).collect();
        let mut plant = Transient::with_gates(net, options, &preview).map_err(numerical)?;
        if evaluation["channels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["kind"] == "power")
        {
            plant.enable_power_meter()?;
        }
        let mut run = Self {
            plant,
            period,
            end,
            count,
            seq: 0,
            drives,
            gates: Gates::new(),
            blocked: Gates::new(),
            commanded: Gates::new(),
            faults: faults.into(),
            enabled,
            sampled,
            tick: 0,
            controls,
            pending: changes.into(),
            parameters,
            loads,
            channels: evaluation["channels"].as_array().unwrap().clone(),
            initial: Vec::new(),
        };
        let mut initial = Vec::new();
        run.apply(0., &mut initial).map_err(numerical)?;
        run.initial = initial;
        run.values().map_err(numerical)?;
        let p = run.plant.plan();
        plan["rows"]=json!(p.rows().iter().map(|r|json!({"name":r.name,"components":r.elements,"unit":if r.quantity==ddea_kernel::Quantity::Voltage{"V"}else{"A"}})).collect::<Vec<_>>());
        plan["stage"] = json!("ready");
        Ok((run, plan))
    }
    fn next(&self) -> f64 {
        let mut time = self
            .pending
            .front()
            .map_or(self.end, |c| c.time)
            .min(self.controls.next())
            .min(self.faults.front().map_or(self.end, |f| f.time));
        if self.sampled.is_some() || !self.loads.is_empty() {
            time = time.min(self.tick as f64 * TICK);
        }
        for drive in &self.drives {
            time = time.min(drive.next);
        }
        time
    }
    fn apply(&mut self, t: f64, events: &mut Vec<Value>) -> Result<()> {
        let due =
            same(t, self.tick as f64 * TICK) && (self.sampled.is_some() || !self.loads.is_empty());
        let mut changes = Vec::new();
        while self.pending.front().is_some_and(|x| same(x.time, t)) {
            let x = self.pending.pop_front().unwrap();
            events.push(event(&x.id, t, self.parameters[&x.id], x.value));
            self.parameters.insert(x.id.clone(), x.value);
            changes.push((x.id, x.kind, x.value));
        }
        if due && self.tick != 0 {
            for (id, load) in &self.loads {
                let r = load.sample(self.tick as f64 * TICK)?;
                if self.parameters[id] != r {
                    changes.push((id.clone(), Kind::R, r));
                    self.parameters.insert(id.clone(), r);
                }
            }
        }
        if !changes.is_empty() {
            self.plant
                .set_values(changes.iter().map(|(id, k, v)| (id.as_str(), *k, *v)))?;
        }
        if t >= self.end {
            return Ok(());
        }
        while self.faults.front().is_some_and(|f| same(f.time, t)) {
            let f = self.faults.pop_front().unwrap();
            let prior = self
                .blocked
                .insert(f.drive.clone(), f.active)
                .unwrap_or(false);
            events.push(event(
                &format!("fault.{}", f.drive),
                t,
                u8::from(prior) as f64,
                u8::from(f.active) as f64,
            ));
        }
        let mut next = self.commanded.clone();
        if due {
            if let Some(pi) = &mut self.sampled {
                let high = pi.sample(self.tick, &self.plant.sample(), events)?;
                next.insert(pi.id.clone(), high && self.enabled[&pi.id]);
            }
            self.tick += 1;
        }
        if same(self.controls.next(), t) {
            self.controls.sample(t, &self.plant)?;
        }
        for drive in &mut self.drives {
            if same(drive.next, t) {
                let h = drive.update(t, &self.controls.outputs)?;
                next.insert(drive.id.clone(), h && self.enabled[&drive.id]);
            }
        }
        self.commanded.clone_from(&next);
        for (id, high) in &mut next {
            *high &= self.blocked.get(id) != Some(&true);
        }
        if t == 0. || self.gates != next {
            for (id, high) in &next {
                let prev = self.gates.get(id) == Some(&true);
                if prev != *high {
                    events.push(event(
                        &format!("gate.{id}"),
                        t,
                        u8::from(prev) as f64,
                        u8::from(*high) as f64,
                    ));
                }
            }
            self.plant.advance(t, &next)?;
            self.gates = next;
        }
        Ok(())
    }
    fn values(&self) -> Result<Vec<f64>> {
        let point = self.plant.sample();
        let currents = self.plant.currents()?;
        let power = self.plant.power_readings()?;
        self.channels
            .iter()
            .map(|c| {
                let get = |k: &str| c[k].as_str().unwrap_or("");
                let value = match get("kind") {
                    "voltage" => voltage(&point, get("p"))? - voltage(&point, get("n"))?,
                    "current" => *currents.get(get("component")).context("支路电流缺失。")?,
                    "power" | "energy" => {
                        let component = power.get(get("component")).context("元件功率缺失。")?;
                        let reading = if get("role") == "input" {
                            component.supplied
                        } else {
                            component.dissipated
                        };
                        if get("kind") == "power" {
                            reading.watts
                        } else {
                            reading.joules
                        }
                    }
                    "gate" => u8::from(self.gates[get("drive")]) as f64,
                    "control" => self
                        .sampled
                        .as_ref()
                        .filter(|pi| pi.id == get("block"))
                        .map(|pi| pi.duty)
                        .or_else(|| self.controls.outputs.get(get("block")).copied())
                        .context("未找到控制输出。")?,
                    _ => anyhow::bail!("通道未绑定。"),
                };
                ensure!(value.is_finite(), "通道 {} 的值无效。", c["id"]);
                Ok(value)
            })
            .collect()
    }
    pub fn stats(&self) -> ddea_kernel::RunStats {
        self.plant.stats()
    }
    pub fn step(&mut self) -> Result<Value> {
        ensure!(self.seq < self.count, "当前电路已完成。");
        let done = self.seq + 1 == self.count;
        let time = if done {
            self.end
        } else {
            self.seq as f64 * self.period
        };
        let mut events = std::mem::take(&mut self.initial);
        let mut appointments = 0;
        while self.plant.time() < time {
            let scheduled = self.next();
            let t = if same(scheduled, time) {
                time
            } else {
                scheduled.min(time)
            };
            appointments += 1;
            ensure!(
                t > self.plant.time() && appointments <= 200_000 && events.len() < 16384,
                "事件密度超限或时间没有推进，请调整周期和记录间隔。"
            );
            self.plant.advance(t, &self.gates)?;
            for root in self.plant.roots() {
                events.push(json!({"source":root.id,"eventTime":root.time,"left":root.left,"right":root.right,"unit":"A","before":format!("{:?}",root.before),"after":format!("{:?}",root.after),"kind":"root"}));
            }
            if same(t, scheduled) {
                self.apply(t, &mut events)?;
            }
        }
        let values = self.values()?;
        self.seq += 1;
        Ok(json!({"seq":self.seq,"time":time,"values":values,"events":events,"done":done}))
    }
}
