//! 从冻结的电路快照构建可重复执行的 L1 计划。
#![forbid(unsafe_code)]
use anyhow::Result;
use serde_json::Value;
use std::path::Path;

/// 只校验冻结结构、控制接口和 PWM 绑定，不读模型文件、不装配数值系统。
pub fn compile_static(snapshot: &Value) -> Result<Value> {
    Ok(Structure::new(snapshot)?.plan)
}

/// 在一次性数值工作区内检查初值、控制方程、门极和可观测性。没有作业或外部回调。
pub fn preflight(snapshot: &Value, root: &Path) -> Result<Value> {
    Workspace::new(snapshot, root)?.check().map_err(numerical)
}

/// 兼容旧调用方，保留数值诊断和 ready 行表。
pub fn compile(snapshot: &Value, root: &Path) -> Result<Value> {
    preflight(snapshot, root)
}
mod controls;
mod drive;
pub mod feedback;
pub mod independent;
mod joint;
pub mod l1_injection;
pub mod pfc;
use anyhow::{Context, ensure};
use controls::Controls;
use ddea_kernel::{Gates, Kind, Sample, Storage, SwitchOptions, Transient, circuit_network};
use ddea_project::{Diagnostics, ResistanceInput, SampledPi, circuit_loads, circuit_plan};
use drive::{Pwm, SampledPwm};
use feedback::{AcceptedControl, builtin};
use joint::{Joint, Protection};
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};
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

/// 仅供同一冻结快照的逐项试验，不从工程或作业协议选取。
#[derive(Clone, Copy, Debug)]
pub enum CacheStudy {
    Disabled,
    LuOnly,
    LuAndTopology(usize),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CircuitProfile {
    pub joint: Duration,
    pub observations: Duration,
    pub appointments: usize,
    pub gate_iterations: usize,
    pub plant: ddea_kernel::TransientProfile,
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
    protection: Protection,
    enabled: Gates,
    sampled: Option<SampledPwm>,
    joint: Option<Joint>,
    tick: u64,
    controls: Controls,
    pending: VecDeque<Change>,
    parameters: Storage,
    loads: BTreeMap<String, ResistanceInput>,
    initial: Vec<Value>,
    profile: Option<CircuitProfile>,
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

struct Structure {
    plan: Value,
    channels: Vec<Value>,
    drives: Vec<Pwm>,
    sampled: Option<SampledPi>,
    joint: Option<Joint>,
    controls: Controls,
}

impl Structure {
    fn new(snapshot: &Value) -> Result<Self> {
        let plan = circuit_plan(snapshot)?;
        let exp = &snapshot["model"]["experiment"];
        let end = plan["endTime"].as_f64().unwrap();
        let period = plan["samplePeriod"].as_f64().unwrap();
        let joint = Joint::compile(&plan)?;
        let mut sampled = if joint.is_none() {
            ddea_project::sampled_pi(snapshot)?
        } else {
            None
        };
        // 求值使用内核的统一参考端。计划、通道和摘要仍保留原始物理端子。
        let mut channels = plan["channels"].as_array().unwrap().clone();
        let normalize = |node: &mut String| {
            if plan["referenceDomains"][node.as_str()] == node.as_str() {
                *node = "0".into();
            }
        };
        for c in channels.iter_mut().filter(|c| c["kind"] == "voltage") {
            for key in ["p", "n"] {
                if let Value::String(node) = &mut c[key] {
                    normalize(node);
                }
            }
        }
        if let Some((p, n)) = sampled.as_mut().and_then(|pi| pi.feedback.as_mut()) {
            normalize(p);
            normalize(n);
        }
        let controls = Controls::new(exp, period, end, &channels)?;
        let drives = exp["drives"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| {
                let pwm = Pwm::parse(v, end)?;
                if let Some(id) = &pwm.control {
                    ensure!(controls.outputs.contains_key(id), "找不到驱动控制量 {id}。");
                }
                Ok(pwm)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            plan,
            channels,
            drives,
            sampled,
            joint,
            controls,
        })
    }
}

/// 预检与正式初始化各自构造。这里没有 ISR、作业时钟或待发布的事件。
struct Workspace {
    structure: Structure,
    plant: Transient,
    enabled: Gates,
    faults: Vec<Fault>,
    changes: Vec<Change>,
    loads: BTreeMap<String, ResistanceInput>,
    parameters: Storage,
}

impl Workspace {
    fn new(snapshot: &Value, root: &Path) -> Result<Self> {
        Self::prepare(snapshot, root, Structure::new(snapshot)?, None)
    }

    fn prepare(
        snapshot: &Value,
        root: &Path,
        structure: Structure,
        study: Option<CacheStudy>,
    ) -> Result<Self> {
        let plan = &structure.plan;
        let exp = &snapshot["model"]["experiment"];
        let end = plan["endTime"].as_f64().unwrap();
        let cache = exp
            .get("cacheCapacity")
            .map_or(Some(16), Value::as_u64)
            .filter(|v| *v <= 64)
            .context("分解缓存容量应为 0 到 64。")?;
        let options = SwitchOptions {
            max_step: plan["maxStep"].as_f64().unwrap(),
            cache_capacity: if matches!(study, Some(CacheStudy::Disabled)) {
                0
            } else {
                cache as usize
            },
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
        if let Some(joint) = &structure.joint {
            preview.extend(joint.gates(&enabled)?);
        }
        for pwm in &structure.drives {
            if pwm.control.is_none() {
                let h = pwm.initial(&Storage::new())?;
                preview.insert(pwm.id.clone(), h && enabled[&pwm.id]);
            }
        }
        if let Some(pi) = &structure.sampled {
            preview.insert(
                pi.drive.clone(),
                drive::initial_duty(pi)? > 0. && enabled[&pi.drive],
            );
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
        let mut plant = match study {
            None => Transient::with_gates(net, options, &preview),
            Some(CacheStudy::LuAndTopology(capacity)) => {
                Transient::profiled(net, options, &preview, capacity)
            }
            Some(_) => Transient::profiled(net, options, &preview, 0),
        }
        .map_err(numerical)?;
        if structure.channels.iter().any(|c| c["kind"] == "power") {
            plant.enable_power_meter()?;
        }
        Ok(Self {
            structure,
            plant,
            enabled,
            faults,
            changes,
            loads,
            parameters,
        })
    }

    fn check(mut self) -> Result<Value> {
        let s = self.structure;
        // 与启动时相同的物理侧别：先处理零时刻源项，再读传感器。没有消费事件队列。
        self.plant.set_values(
            self.changes
                .iter()
                .take_while(|c| same(c.time, 0.))
                .map(|c| (c.id.as_str(), c.kind, c.value)),
        )?;
        let mut gates = Gates::new();
        let mut sampled = None;
        if let Some(pi) = &s.sampled {
            let (duty, high) = drive::preview_sampled(pi, &self.plant.sample())?;
            sampled = Some((pi.drive.as_str(), duty));
            gates.insert(pi.drive.clone(), high && self.enabled[&pi.drive]);
        }
        let outputs = if let Some(joint) = &s.joint {
            gates.extend(joint.gates(&self.enabled)?);
            joint.preview(&self.plant)?
        } else {
            s.controls.preview(&self.plant)?
        };
        for pwm in &s.drives {
            gates.insert(
                pwm.id.clone(),
                pwm.initial(&outputs)? && self.enabled[&pwm.id],
            );
        }
        for f in self.faults.iter().take_while(|f| same(f.time, 0.)) {
            if f.active {
                gates.insert(f.drive.clone(), false);
            }
        }
        // 同时刻只求门极约束的右极限，不做积分，不进入控制调度器。
        self.plant.advance(0., &gates)?;
        read_values(&self.plant, &s.channels, &gates, sampled, &outputs)?;
        Ok(ready(s.plan, &self.plant))
    }

    fn initialize(self, reject: bool) -> Result<InitializedCircuit> {
        #[cfg(test)]
        lifecycle::INITIALIZATIONS.set(lifecycle::INITIALIZATIONS.get() + 1);
        let Structure {
            plan,
            channels,
            drives,
            sampled,
            mut joint,
            controls,
        } = self.structure;
        if let Some(bound) = &mut joint {
            bound.reject = reject;
        }
        let run = CircuitRun {
            profile: self.plant.profile().map(|_| CircuitProfile::default()),
            plant: self.plant,
            period: plan["samplePeriod"].as_f64().unwrap(),
            end: plan["endTime"].as_f64().unwrap(),
            count: plan["samples"].as_u64().unwrap(),
            seq: 0,
            drives,
            gates: Gates::new(),
            blocked: Gates::new(),
            commanded: Gates::new(),
            faults: self.faults.into(),
            protection: Protection::new(&plan)?,
            enabled: self.enabled,
            sampled: sampled.map(|pi| SampledPwm::bind(pi, reject)).transpose()?,
            joint,
            tick: 0,
            controls,
            pending: self.changes.into(),
            parameters: self.parameters,
            loads: self.loads,
            channels,
            initial: Vec::new(),
        };
        Ok(InitializedCircuit { run, plan })
    }
}

fn ready(mut plan: Value, plant: &Transient) -> Value {
    let rows = plant.plan().rows().iter().map(|r| {
        let unit = if r.quantity == ddea_kernel::Quantity::Voltage {
            "V"
        } else {
            "A"
        };
        json!({"name":r.name, "components":r.elements, "unit":unit})
    });
    plan["rows"] = Value::Array(rows.collect());
    plan["stage"] = json!("ready");
    plan
}

/// 已完成内置作业初始化，尚不能推进。消费该对象后才会首次触发控制器。
pub struct InitializedCircuit {
    run: CircuitRun,
    plan: Value,
}

impl InitializedCircuit {
    pub fn accept_initial(self) -> Result<(CircuitRun, Value)> {
        let Self { mut run, plan } = self;
        let mut initial = Vec::new();
        run.apply(0., None, &mut initial, &mut builtin)
            .map_err(numerical)?;
        run.initial = initial;
        run.values().map_err(numerical)?;
        let plan = ready(plan, &run.plant);
        Ok((run, plan))
    }
}

impl CircuitRun {
    /// 仅支持内置作业。宿主须先核验授权、冻结资源及计划摘要。
    pub fn initialize(snapshot: &Value, root: &Path) -> Result<InitializedCircuit> {
        Workspace::new(snapshot, root)?.initialize(false)
    }

    /// 由求解器独立构造结构，先与记录层核对，再将同一份结构交给本次初始化。
    /// 不复用宿主预检状态，也不从外部元数据恢复求解状态。
    pub fn initialize_checked(
        snapshot: &Value,
        root: &Path,
        info: &Value,
    ) -> Result<InitializedCircuit> {
        let structure = Structure::new(snapshot)?;
        for key in ["planDigest", "samples", "channels", "endTime"] {
            ensure!(
                structure.plan[key] == info[key],
                "求解器与冻结电路计划不一致，字段 {key}。"
            );
        }
        Workspace::prepare(snapshot, root, structure, None)?.initialize(false)
    }
    /// 与正式初始化共享工作区校验和首次接受逻辑。仅专项调用可启用拓扑缓存与计时。
    pub fn initialize_profiled(
        snapshot: &Value,
        root: &Path,
        study: CacheStudy,
    ) -> Result<InitializedCircuit> {
        Workspace::prepare(snapshot, root, Structure::new(snapshot)?, Some(study))?
            .initialize(false)
    }

    pub fn profile(&self) -> Option<CircuitProfile> {
        Some(CircuitProfile {
            plant: self.plant.profile()?,
            ..self.profile?
        })
    }
    pub fn start(snapshot: &Value, root: &Path) -> Result<(Self, Value)> {
        Self::initialize(snapshot, root)?.accept_initial()
    }
    /// 验证工具在同一冻结输入上模拟一次被拒绝的控制试算。工程字段不能选择此模式。
    pub fn with_rejection(snapshot: &Value, root: &Path) -> Result<(Self, Value)> {
        Workspace::new(snapshot, root)?
            .initialize(true)?
            .accept_initial()
    }
    fn uses_counter(&self) -> bool {
        self.sampled.is_some()
            || !self.loads.is_empty()
            || self.joint.as_ref().is_some_and(|j| j.synchronous)
    }
    fn next(&self) -> f64 {
        let mut time = self
            .pending
            .front()
            .map_or(self.end, |c| c.time)
            .min(self.controls.next())
            .min(self.faults.front().map_or(self.end, |f| f.time));
        if let Some(joint) = &self.joint {
            time = time.min(joint.next());
        }
        if self.uses_counter() {
            time = time.min(self.tick as f64 * TICK);
        }
        for drive in &self.drives {
            time = time.min(drive.next);
        }
        time
    }
    fn apply(
        &mut self,
        t: f64,
        stop: Option<&ddea_kernel::AdvanceStop>,
        events: &mut Vec<Value>,
        control: &mut AcceptedControl<'_>,
    ) -> Result<()> {
        #[cfg(test)]
        if t == 0. {
            lifecycle::ACCEPTANCES.set(lifecycle::ACCEPTANCES.get() + 1);
        }
        if let Some(profile) = &mut self.profile {
            profile.appointments += 1;
        }
        // 在同刻源项和门极变化之前保留电气左极限，根命中具有更高优先级。
        let left = self
            .joint
            .as_ref()
            .map(|j| j.left(t, &self.plant, stop))
            .transpose()?
            .unwrap_or_default();
        let hits = stop.map_or(&[][..], |s| s.hits.as_slice());
        self.protection.update(&self.plant, hits, events)?;
        let due = same(t, self.tick as f64 * TICK) && self.uses_counter();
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
            self.protection.update(&self.plant, &[], events)?;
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
        let timer = self.profile.as_ref().map(|_| Instant::now());
        let mut trial = self
            .joint
            .as_ref()
            .filter(|joint| joint.hardware() || same(t, joint.next()))
            .map(|joint| joint.trial(t, &self.plant, events, control))
            .transpose()?;
        if let Some(joint) = &mut trial {
            joint.protect(&self.blocked, &self.protection);
            next.extend(joint.gates(&self.enabled)?);
        }
        if let (Some(timer), Some(profile)) = (timer, &mut self.profile) {
            profile.joint += timer.elapsed();
        }
        let mut commanded = next.clone();
        for (id, high) in &mut next {
            *high &= self.blocked.get(id) != Some(&true);
        }
        if t == 0. || self.gates != next {
            // 换流可使比较器再次翻转。先得到稳定的电气右极限，再发布真实门极。
            loop {
                if let Some(profile) = &mut self.profile {
                    profile.gate_iterations += 1;
                }
                self.plant.advance(t, &next)?;
                if !self.protection.update(&self.plant, &[], events)? {
                    break;
                }
                let joint = trial.as_mut().context("保护没有对应的硬件实例。")?;
                joint.protect(&self.blocked, &self.protection);
                let gates = joint.gates(&self.enabled)?;
                commanded.extend(gates.clone());
                next.extend(gates);
                for (id, high) in &mut next {
                    *high &= self.blocked.get(id) != Some(&true);
                }
            }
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
            self.gates = next;
        }
        self.commanded = commanded;
        if let Some(mut joint) = trial {
            let timer = self.profile.as_ref().map(|_| Instant::now());
            joint.finish(t, &self.plant, &left, events, control)?;
            self.joint = Some(joint);
            if let (Some(timer), Some(profile)) = (timer, &mut self.profile) {
                profile.joint += timer.elapsed();
            }
        }
        Ok(())
    }
    fn values(&self) -> Result<Vec<f64>> {
        read_values(
            &self.plant,
            &self.channels,
            &self.gates,
            self.sampled.as_ref().map(|pi| (pi.id.as_str(), pi.duty)),
            self.joint
                .as_ref()
                .map_or(&self.controls.outputs, |j| &j.values),
        )
    }
}

fn read_values(
    plant: &Transient,
    channels: &[Value],
    gates: &Gates,
    sampled: Option<(&str, f64)>,
    outputs: &Storage,
) -> Result<Vec<f64>> {
    let point = plant.sample();
    let currents = plant.currents()?;
    let power = plant.power_readings()?;
    channels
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
                "gate" => u8::from(gates[get("drive")]) as f64,
                "control" => sampled
                    .filter(|(id, _)| *id == get("block"))
                    .map(|(_, duty)| duty)
                    .or_else(|| outputs.get(get("block")).copied())
                    .context("未找到控制输出。")?,
                _ => anyhow::bail!("通道未绑定。"),
            };
            ensure!(value.is_finite(), "通道 {} 的值无效。", c["id"]);
            Ok(value)
        })
        .collect()
}
impl CircuitRun {
    pub fn stats(&self) -> ddea_kernel::RunStats {
        self.plant.stats()
    }
    pub fn step(&mut self) -> Result<Value> {
        self.step_with(&mut builtin)
    }

    fn step_with(&mut self, control: &mut AcceptedControl<'_>) -> Result<Value> {
        ensure!(self.seq < self.count, "当前电路已完成。");
        let done = self.seq + 1 == self.count;
        let time = if done {
            self.end
        } else if self.joint.as_ref().is_some_and(Joint::hardware) {
            // 与硬件预约采用同一整数时基，避免记录间隔改变同刻积分的末位。
            let tick = ddea_project::control_ticks(self.period)?
                .checked_mul(self.seq)
                .context("硬件记录时刻溢出。")?;
            tick as f64 / 1e12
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
            let stop = if self.protection.is_empty()
                && !self.joint.as_ref().is_some_and(Joint::hardware)
            {
                self.plant.advance(t, &self.gates)?;
                None
            } else {
                Some(
                    self.plant
                        .advance_until(t, &self.gates, &self.protection.monitors())?,
                )
            };
            for root in self.plant.roots() {
                events.push(json!({"source":root.id,"eventTime":root.time,"left":root.left,"right":root.right,"unit":"A","before":format!("{:?}",root.before),"after":format!("{:?}",root.after),"kind":"root"}));
            }
            let actual = stop.as_ref().map_or(t, |s| s.time);
            if same(actual, scheduled)
                || stop
                    .as_ref()
                    .is_some_and(|s| !s.hits.is_empty() || s.left.is_some())
            {
                self.apply(actual, stop.as_ref(), &mut events, control)?;
            }
        }
        let timer = self.profile.as_ref().map(|_| Instant::now());
        let values = self.values()?;
        if let (Some(timer), Some(profile)) = (timer, &mut self.profile) {
            profile.observations += timer.elapsed();
        }
        self.seq += 1;
        Ok(json!({"seq":self.seq,"time":time,"values":values,"events":events,"done":done}))
    }
}

#[cfg(test)]
mod lifecycle {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        pub(super) static INITIALIZATIONS: Cell<usize> = const { Cell::new(0) };
        pub(super) static ACCEPTANCES: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn uc05_preview_never_initializes_or_accepts_a_job() -> Result<()> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec");
        let mut project = ddea_project::read_project(path)?;
        project.document["experiment"]["workload"]["kind"] = json!("circuit-l1");
        let (root, snapshot) = ddea_project::prepare_input(&project)?;
        let calls = || (INITIALIZATIONS.get(), ACCEPTANCES.get());
        let structure = compile_static(&snapshot)?;
        assert_eq!(structure, circuit_plan(&snapshot)?);
        assert!(structure.get("rows").is_none());
        let ready = preflight(&snapshot, &root)?;
        assert_eq!(ready["stage"], "ready");
        assert_eq!(ready["planDigest"], structure["planDigest"]);
        assert_eq!(ready, compile(&snapshot, &root)?);
        assert_eq!(calls(), (0, 0));
        let initialized = CircuitRun::initialize(&snapshot, &root)?;
        assert_eq!(calls(), (1, 0));
        assert_eq!(initialized.run.tick, 0);
        assert!(initialized.run.initial.is_empty());
        let (mut run, actual) = initialized.accept_initial()?;
        assert_eq!(actual, ready);
        assert_eq!(calls(), (1, 1));
        assert_eq!(run.tick, 1);
        let first = run.step()?;
        assert_eq!(first["time"], 0.);
        for source in ["pwm.load", "adc.latch", "adc.ready", "isr.write"] {
            let events = first["events"].as_array().unwrap();
            assert_eq!(events.iter().filter(|e| e["source"] == source).count(), 1);
        }
        assert_eq!(calls(), (1, 1));
        Ok(())
    }
}
