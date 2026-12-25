//! G1 Buck workload: one isolated run, committed at PWM period boundaries.

pub mod continuous;

use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Error, Result, bail, ensure};
use ddea_control::{ControlOutput, Controller, PiConfig};
use ddea_kernel::{Gates, SwitchOptions, Transient, buck_network_from_snapshot};
use ddea_project::{BuckGateDrive, BuckLoad, BuckTiming, DutySource, DynamicLoad};
use serde_json::{Value, json};

pub const TICK_SECONDS: f64 = BuckTiming::TICK_SECONDS;
pub const PERIOD: u64 = 100;
pub const END_TICK: u64 = 200_000;
pub const COMMITS: u64 = END_TICK / PERIOD + 1;

/// Routing hint only. `BuckRun::start` verifies and authorizes the full snapshot.
pub fn is_buck(snapshot: &Value) -> bool {
    snapshot.get("model").unwrap_or(snapshot)["experiment"]["workload"]["kind"] == "buck-g1"
}

/// Host-selected verification variants. There is no project option for these.
#[derive(Clone, Copy, Default)]
pub enum Variant {
    #[default]
    Normal,
    UncachedWithRejections,
    Refined,
}

impl Variant {
    fn solver_options(self) -> SwitchOptions {
        let mut options = SwitchOptions {
            tick_seconds: TICK_SECONDS,
            max_step: TICK_SECONDS,
            cache_capacity: 16,
            ..Default::default()
        };
        match self {
            Self::Normal => {}
            Self::UncachedWithRejections => options.cache_capacity = 0,
            Self::Refined => {
                options.max_step = TICK_SECONDS / 2.0;
                options.step.rtol = 1e-8;
                options.step.voltage_atol = 1e-9;
                options.step.current_atol = 1e-9;
            }
        }
        options
    }
}

// 端口契约与器件、节点标识无关；电气接线由内核编译 Buck 网络时核验。
fn check_interface(model: &Value) -> Result<()> {
    let clocks = model["clocks"].as_array().context("缺少 G1 时钟。")?;
    ensure!(
        clocks.len() == 1 && clocks[0]["period"].as_f64() == Some(1e-5),
        "G1 接口须声明一个 100 kHz 标称时钟。"
    );
    let clock = clocks[0]["clockId"].as_str().context("缺少时钟标识。")?;
    let ports = model["ports"].as_array().context("缺少 G1 端口。")?;
    let port = |id: &str, direction: &str, unit: &str| {
        ports.iter().any(|p| {
            p["portId"] == id
                && p["direction"] == direction
                && p["unit"] == unit
                && p["kind"] == "signal"
                && p["dtype"] == "double"
                && p["width"].as_f64() == Some(1.0)
                && p["clockId"] == clock
        })
    };
    ensure!(
        ports.len() == 2 && port("duty", "input", "1") && port("vout", "output", "V"),
        "G1 须提供 duty 输入与 vout 输出端口。"
    );
    Ok(())
}

struct DynamicBranch {
    id: String,
    source: DynamicLoad,
    ohms: f64,
}

pub struct BuckRun {
    timing: BuckTiming,
    plant: Transient,
    observations: Option<ddea_project::VoltageObservations>,
    output_node: String,
    inductors: Vec<String>,
    load_steps: BTreeMap<u64, Vec<BuckLoad>>,
    dynamic_loads: Vec<DynamicBranch>,
    controller: Option<Controller>,
    duty_source: Option<DutySource>,
    gate_drive: Option<BuckGateDrive>,
    output: ControlOutput,
    sequence: u64,
    tick: u64,
    voltage: f64,
    current: f64,
    square_sum: f64,
}

impl BuckRun {
    pub fn start(snapshot: &Value, root: &Path) -> Result<(Self, Value)> {
        Self::start_variant(snapshot, root, Variant::Normal)
    }

    pub fn start_variant(stored: &Value, root: &Path, variant: Variant) -> Result<(Self, Value)> {
        // Never trust the parent process's authorization or its source bytes.
        let snapshot = ddea_project::verify_snapshot(stored, root)?;
        let mut coupled = if snapshot["model"].get("templates").is_some() {
            Some(ddea_record::authorize_coupled_buck(&snapshot)?)
        } else {
            ddea_record::authorize_builtin(&snapshot)?;
            None
        };
        let model = &snapshot["model"];
        check_interface(model)?;
        let (net, mut stage) = buck_network_from_snapshot(&snapshot, root)?;
        let mut load_steps = BTreeMap::<u64, Vec<BuckLoad>>::new();
        let mut dynamic_loads = Vec::new();
        for load in stage.loads {
            if let Some(source) = stage.dynamic_loads.remove(&load.id) {
                dynamic_loads.push(DynamicBranch {
                    id: load.id,
                    source,
                    ohms: load.initial,
                });
            } else if let Some((tick, _)) = load.step {
                load_steps.entry(tick).or_default().push(load);
            }
        }
        let timing = BuckTiming::from_model(model)?;
        let period = timing.period();
        let mode = model["experiment"]["workload"]["mode"]
            .as_str()
            .context("Missing G1 mode")?;
        let plant = Transient::new(net, variant.solver_options())?;
        let mut info = json!({"steps": timing.commits(), "workload": "buck-g1", "mode": mode});
        let rejected = matches!(variant, Variant::UncachedWithRejections);
        let fixed_duty = coupled.as_ref().and_then(|buck| buck.fixed_duty);
        let duty_source = coupled.as_mut().and_then(|buck| buck.duty_source.take());
        let controller = match mode {
            "open" => None,
            "pi" if duty_source.is_some() => {
                info["dutySource"] = model["experiment"]["dutySource"].clone();
                None
            }
            "pi" if let Some(duty) = fixed_duty => {
                info["fixedDuty"] = json!(duty);
                None
            }
            "pi" if let Some(pi) = coupled => {
                let config = PiConfig {
                    kp: pi.kp,
                    ki: pi.ki,
                    bias: pi.bias,
                    lower: 0.05,
                    upper: 0.95,
                };
                info["pi"] = json!({"kp": pi.kp, "ki": pi.ki, "bias": pi.bias});
                Some(Controller::with_pi_period(config, rejected, period).map_err(Error::msg)?)
            }
            "pi" | "hardware" | "native" | "native-hardware" => Some(
                Controller::with_period(
                    matches!(mode, "hardware" | "native-hardware"),
                    matches!(mode, "native" | "native-hardware"),
                    rejected,
                    0,
                    period,
                )
                .map_err(Error::msg)?,
            ),
            _ => bail!("Unknown G1 mode"),
        };
        // 开环指令在首个周期前装载，不经过 PI 的一拍延迟。
        let duty = match &duty_source {
            Some(source) => source.sample(0.)?,
            None => fixed_duty.unwrap_or(0.5),
        };
        let compare = compare_count(duty, period);
        let run = Self {
            timing,
            plant,
            observations: None,
            output_node: stage.output,
            inductors: stage.inductors,
            load_steps,
            dynamic_loads,
            controller,
            duty_source,
            gate_drive: stage.gate_drive,
            output: ControlOutput {
                high: false,
                low: true,
                duty,
                active: compare,
                shadow: compare,
                latched: false,
                ready: false,
                written: false,
            },
            sequence: 0,
            tick: 0,
            voltage: 0.0,
            current: 0.0,
            square_sum: 0.0,
        };
        Ok((run, info))
    }

    /// 只在首拍前安装一次观测计划，不改变已经编译的功率模型或驱动器。
    pub fn set_voltage_observations(
        &mut self,
        plan: ddea_project::VoltageObservations,
    ) -> Result<()> {
        ensure!(
            self.sequence == 0 && self.observations.is_none(),
            "电压测点已经冻结。"
        );
        let point = self.plant.sample();
        for pair in &plan.pairs {
            for node in [&pair.p, &pair.n] {
                ensure!(
                    node == "0" || point.voltages.contains_key(node),
                    "求解器未提供节点「{node}」的电位。"
                );
            }
        }
        self.observations = Some(plan);
        Ok(())
    }

    // PWM 指令先产生相对发射极的电压，再经阈值比较送入功率级。
    // 指令本身仍由控制器持有，即使驱动电压不足也不改写占空比或比较寄存器。
    fn vge(&self) -> Option<f64> {
        self.gate_drive
            .map(|drive| if self.output.high { drive.high_v } else { 0. })
    }

    fn gate(&self) -> bool {
        self.output.high
            && self
                .gate_drive
                .is_none_or(|drive| drive.enabled(drive.high_v))
    }

    fn sample(&mut self, events: &mut Vec<Value>, voltage_trace: &mut Vec<Value>) -> Result<Value> {
        let tick = self.tick;
        let mut event = |source: &str, left: f64, right: f64| {
            events.push(json!({"tick": tick, "source": source, "left": left, "right": right}));
        };
        // 初值已盖章。各动态支路在同一拍取右值，与离散阶跃合并后只重建一次网络。
        // 逐拍采样由冻结输入重算，不把每个连续变化点都写成离散事件。
        let mut changed = false;
        if tick != 0 {
            for branch in &mut self.dynamic_loads {
                let ohms = branch.source.ohms_at(tick)?;
                changed |= ohms != branch.ohms;
                branch.ohms = ohms;
            }
        }
        let changes = self.load_steps.remove(&tick).unwrap_or_default();
        if changed || !changes.is_empty() {
            self.plant.set_resistances(
                changes
                    .iter()
                    .map(|load| (load.id.as_str(), load.ohms_at(tick)))
                    .chain(
                        self.dynamic_loads
                            .iter()
                            .map(|branch| (branch.id.as_str(), branch.ohms)),
                    ),
            )?;
            for load in changes {
                event(&load.id, load.initial, load.ohms_at(tick));
            }
        }
        let point = self.plant.sample();
        // 与 vout 共用同一次求解和采样侧，在包络降采样前逐点做差。
        if let Some(plan) = &self.observations {
            let read = |node: &str| -> Result<f64> {
                if node == "0" {
                    return Ok(0.);
                }
                point.voltages.get(node).copied().context("节点电位缺失。")
            };
            let mut values = Vec::with_capacity(plan.pairs.len());
            for pair in &plan.pairs {
                let value = read(&pair.p)? - read(&pair.n)?;
                ensure!(value.is_finite(), "差分电压无效。");
                values.push(Value::from(value));
            }
            voltage_trace.push(Value::Array(values));
        }
        let previous = self.voltage;
        let v = *point
            .voltages
            .get(&self.output_node)
            .context("缺少 Buck 输出电压。")?;
        let mut i = 0.;
        for id in &self.inductors {
            i += point.storage.get(id).context("缺少 Buck 电感电流。")?;
        }
        ensure!(v.is_finite() && i.is_finite(), "Buck 状态无效。");
        self.voltage = v;
        self.current = i;
        if tick != 0 {
            // Exact integral of the squared linear interpolant, in tick units.
            self.square_sum += (previous * previous + previous * v + v * v) / 3.0;
        }

        // Sample continuous storage before updating the gate for [tick, tick+1).
        // The terminal sample must not initiate another ISR or PWM period.
        if tick < self.timing.end() {
            let old_gate = self.gate();
            let old = self.output;
            if let Some(control) = &mut self.controller {
                self.output = control.step(tick, v, false).map_err(Error::msg)?;
            } else {
                let period = self.timing.period();
                if tick != 0
                    && tick.is_multiple_of(period)
                    && let Some(source) = &self.duty_source
                {
                    let duty = source.sample(tick as f64 * TICK_SECONDS)?;
                    self.output.duty = duty;
                    self.output.active = compare_count(duty, period);
                    self.output.shadow = self.output.active;
                }
                self.output.high = tick % period < self.output.active;
                self.output.low = !self.output.high;
            }
            let out = self.output;
            if tick.is_multiple_of(self.timing.period()) {
                event("pwm.load", old.active as f64, out.active as f64);
            }
            if out.latched {
                event("adc.latch", v, v);
            }
            if out.ready {
                event("adc.ready", 0.0, 1.0);
            }
            if out.written {
                event("isr.write", old.duty, out.duty);
            }
            let gate = self.gate();
            if old_gate != gate {
                event("gate", u8::from(old_gate) as f64, u8::from(gate) as f64);
            }
        }
        let time = tick as f64 * TICK_SECONDS;
        let gate = u8::from(self.gate());
        Ok(match self.vge() {
            Some(vge) => json!([time, v, i, gate, vge]),
            None => json!([time, v, i, gate]),
        })
    }

    /// 提交初始采样或一个周期，最后一个周期可在指定停止时刻截断。
    pub fn step(&mut self) -> Result<Value> {
        ensure!(
            self.sequence < self.timing.commits(),
            "Buck workload exhausted"
        );
        let mut events = Vec::new();
        let rows = self.timing.rows(self.sequence + 1);
        let mut trace = Vec::with_capacity(rows);
        let mut voltage_trace = Vec::new();
        if self.sequence == 0 {
            trace.push(self.sample(&mut events, &mut voltage_trace)?);
        } else {
            let high = Gates::from([("duty".into(), true)]);
            let low = Gates::from([("duty".into(), false)]);
            for _ in 0..rows {
                let gates = if self.gate() { &high } else { &low };
                self.plant
                    .advance((self.tick + 1) as f64 * TICK_SECONDS, gates)?;
                self.tick += 1;
                trace.push(self.sample(&mut events, &mut voltage_trace)?);
            }
        }
        self.sequence += 1;
        let mut frame = json!({
            "s": self.sequence, "time": self.tick as f64 * TICK_SECONDS, "microstep": 0,
            "units": {"vout": "V", "iL": "A", "gate": "1", "duty": "1", "active": "1", "shadow": "1", "calls": "1"},
            "values": {
                "vout": self.voltage, "iL": self.current, "gate": u8::from(self.gate()),
                "duty": self.output.duty, "active": self.output.active, "shadow": self.output.shadow,
                "calls": self.controller.as_ref().map_or(0, Controller::calls)
            }
        });
        if let Some(vge) = self.vge() {
            frame["units"]["vge"] = json!("V");
            frame["values"]["vge"] = json!(vge);
        }
        frame["events"] = Value::Array(events);
        frame["trace"] = Value::Array(trace);
        if let Some(plan) = &self.observations {
            if self.sequence == 1 {
                frame["voltageObservations"] = json!(plan);
            }
            frame["voltageTrace"] = Value::Array(voltage_trace);
        }
        if self.tick == self.timing.end() {
            frame["onlineVoutRms"] = json!((self.square_sum / self.tick as f64).sqrt());
        }
        Ok(frame)
    }

    pub fn boundary(&mut self, cmd: &str) -> Result<Value> {
        ensure!(
            cmd != "finish" || self.sequence == self.timing.commits(),
            "Invalid Buck boundary"
        );
        Ok(json!({"s": self.sequence}))
    }
}

fn compare_count(duty: f64, period: u64) -> u64 {
    (duty * period as f64).round() as u64
}
