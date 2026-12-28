//! 硬件通道按本地计数器逐 tick 前进。只在实际 ISR 启动时触发算法。
mod adc;
mod isr;

use super::*;
use ddea_control::{
    Adc, AdcConfig, AdcRounding, AdcSide, BusyPolicy, CounterAlignment, Event, IsrConfig,
    IsrRequest, IsrSchedule, Pwm, PwmConfig, PwmFrame, PwmLoad,
};

struct Config {
    id: String,
    low: Option<String>,
    duty: String,
    enable: Option<String>,
    step: u64,
    initial_period: u64,
    window: u64,
    sensor: Measurement,
    stimuli: Vec<Measurement>,
    alignment: CounterAlignment,
    load: PwmLoad,
    writes: BTreeMap<u64, (u64, u64)>,
}

#[derive(Clone)]
struct Capture {
    source: u64,
    deadline: u64,
    raw: f64,
    inputs: Storage,
    ready: u64,
}

#[derive(Clone, Copy)]
struct Command {
    source: u64,
    duty: f64,
    enable: f64,
}

#[derive(Clone)]
pub(in crate::joint) struct Hardware {
    config: Arc<Config>,
    controller: Arc<Instance>,
    tick: u64,
    ps: u64,
    pwm: Pwm,
    frame: Option<PwmFrame>,
    active: u64,
    enabled: f64,
    shadow_enable: f64,
    adc: Adc,
    conversion: Option<Capture>,
    sequence: u64,
    isr: IsrSchedule,
    pending: Option<Capture>,
    staged: Option<Command>,
}

fn count(duty: f64, period: u64, alignment: CounterAlignment) -> Result<u64> {
    let span = if alignment == CounterAlignment::Center {
        period / 2
    } else {
        period
    };
    let value = (span as f64 * duty).round() as u64;
    ensure!(
        (0.0..=1.).contains(&duty) && value < period,
        "硬件占空比 {duty} 超出允许范围或量化后达到周期上限 {period}。"
    );
    Ok(value)
}

fn integer(v: &Value, id: &str) -> Result<u64> {
    v[id]
        .as_u64()
        .with_context(|| format!("硬件字段 {id} 必须是非负整数。"))
}

fn number(v: &Value, id: &str) -> Result<f64> {
    v[id]
        .as_f64()
        .with_context(|| format!("硬件字段 {id} 必须是有限数。"))
}

impl Hardware {
    pub(in crate::joint) fn new(
        v: &Value,
        instances: &mut Vec<Instance>,
        sensors: &mut Vec<Measurement>,
        values: &mut Storage,
    ) -> Result<Self> {
        let id = key(v, "id")?;
        let duty = key(v, "dutyPort")?;
        let enable = v["enablePort"].as_str();
        let index = instances
            .iter()
            .position(|i| i.drives(duty))
            .with_context(|| format!("驱动 {id} 没有唯一的控制实例。"))?;
        let controller = instances.remove(index);
        let a = &v["adc"];
        let sensor_id = key(a, "portId")?;
        ensure!(
            controller.receives(sensor_id) && enable.is_none_or(|port| controller.drives(port)),
            "驱动 {id} 的采样、使能和命令须连接同一控制实例。"
        );
        let sensor = sensors.remove(
            sensors
                .iter()
                .position(|s| s.id == sensor_id)
                .context("硬件测量端口不存在。")?,
        );
        let mut stimuli = Vec::new();
        let mut index = 0;
        while index < sensors.len() {
            if controller.receives(&sensors[index].id) {
                stimuli.push(sensors.remove(index));
            } else {
                index += 1;
            }
        }
        for input in stimuli.iter().chain([&sensor]) {
            values.insert(input.id.clone(), 0.);
        }
        let initial = number(v, "initialDuty")?;
        values.insert(duty.into(), initial);
        if let Some(port) = enable {
            values.insert(port.into(), 1.);
        }
        let step = control_ticks(number(v, "tickSeconds")?)?;
        let cycle = control_ticks(1. / number(v, "frequency")?)?;
        ensure!(
            step > 0 && cycle > 0 && cycle.is_multiple_of(step),
            "驱动 {id} 周期必须为硬件时基的整数倍。"
        );
        let period = cycle / step;
        let alignment = match key(v, "alignment")? {
            "edge" => CounterAlignment::Edge,
            "center" => CounterAlignment::Center,
            _ => anyhow::bail!("驱动 {id} 的计数方式无效。"),
        };
        let load = match key(v, "loadPoint")? {
            "zero" => PwmLoad::Zero,
            "peak" => PwmLoad::Peak,
            "zeroAndPeak" => PwmLoad::ZeroAndPeak,
            _ => anyhow::bail!("驱动 {id} 的装载点无效。"),
        };
        let active = count(initial, period, alignment)?;
        let pwm = Pwm::new(PwmConfig {
            period,
            initial_compare: active,
            dead_time: integer(v, "deadTicks")?,
            alignment,
            load_point: load,
            latch_fault: false,
        })
        .map_err(|_| anyhow::anyhow!("驱动 {id} 的 PWM 周期、装载点或比较值无效。"))?;
        let window = integer(a, "windowTicks")?;
        let adc = Adc::new(AdcConfig {
            ideal: false,
            window,
            conversion: integer(a, "conversionTicks")?,
            lower: number(a, "lower")?,
            upper: number(a, "upper")?,
            bits: integer(a, "bits")?.try_into()?,
            side: match key(a, "side")? {
                "left" => AdcSide::Left,
                "right" => AdcSide::Right,
                _ => anyhow::bail!("ADC 采样侧无效。"),
            },
            rounding: match key(a, "rounding")? {
                "nearest" => AdcRounding::Nearest,
                "floor" => AdcRounding::Floor,
                _ => anyhow::bail!("ADC 舍入方式无效。"),
            },
        })
        .map_err(|_| anyhow::anyhow!("驱动 {id} 的 ADC 量程、位数或时间配置无效。"))?;
        let i = &v["isr"];
        let isr = IsrSchedule::new(IsrConfig {
            tick_seconds: seconds(step),
            first_dt: period,
            write_delay: integer(i, "writeDelayTicks")?,
            busy: match key(i, "busy")? {
                "drop" => BusyPolicy::Drop,
                "coalesce" => BusyPolicy::Coalesce,
                _ => anyhow::bail!("中断忙策略无效。"),
            },
        })
        .map_err(|_| anyhow::anyhow!("驱动 {id} 的中断时序配置无效。"))?;
        let mut writes = BTreeMap::new();
        for w in v["periodWrites"].as_array().into_iter().flatten() {
            let pair = (integer(w, "periodTicks")?, integer(w, "compareTicks")?);
            ensure!(
                writes.insert(integer(w, "tick")?, pair).is_none(),
                "驱动 {id} 同刻重复写入周期。"
            );
        }
        Ok(Self {
            config: Arc::new(Config {
                id: id.into(),
                low: v["lowDrive"].as_str().map(str::to_owned),
                duty: duty.into(),
                enable: enable.map(str::to_owned),
                step,
                initial_period: period,
                window,
                sensor,
                stimuli,
                alignment,
                load,
                writes,
            }),
            controller: Arc::new(controller),
            tick: 0,
            ps: 0,
            pwm,
            frame: None,
            active,
            enabled: 1.,
            shadow_enable: 1.,
            adc,
            conversion: None,
            sequence: 0,
            isr,
            pending: None,
            staged: None,
        })
    }

    fn log(
        &self,
        source: &str,
        left: impl Into<Value>,
        right: impl Into<Value>,
        fields: Value,
    ) -> Value {
        let mut v = fields;
        v["source"] = json!(source);
        v["drive"] = json!(self.config.id);
        v["tick"] = json!(self.ps);
        v["eventTime"] = json!(seconds(self.ps));
        v["hardwareTick"] = json!(self.tick);
        v["left"] = left.into();
        v["right"] = right.into();
        v
    }

    pub(in crate::joint) fn next(&self) -> f64 {
        seconds(self.ps)
    }

    pub(in crate::joint) fn modulation(&self, out: &mut Modulation, values: &Storage) {
        let c = &self.config;
        let period = self.frame.map_or(c.initial_period, |f| f.period);
        let span = if c.alignment == CounterAlignment::Center {
            period / 2
        } else {
            period
        };
        let loaded = self.active as f64 / span as f64;
        let command = values[&c.duty];
        out.set(&c.id, command, loaded);
        if let Some(low) = &c.low {
            out.set(low, 1. - command, 1. - loaded);
        }
    }

    pub(in crate::joint) fn gates(&self, enabled: &Gates, out: &mut Gates) -> Result<()> {
        let c = &self.config;
        let mut insert = |id: &str, on: bool| -> Result<()> {
            let allowed = enabled
                .get(id)
                .with_context(|| format!("驱动 {id} 没有关联开关。"))?;
            out.insert(id.into(), on && *allowed);
            Ok(())
        };
        insert(&c.id, self.frame.is_some_and(|f| f.high))?;
        if let Some(low) = &c.low {
            insert(low, self.frame.is_some_and(|f| f.low))?;
        }
        Ok(())
    }

    fn inhibit(&mut self) {
        self.pwm.inhibit();
        if let Some(f) = &mut self.frame {
            f.high = false;
            f.low = false;
        }
    }

    pub(in crate::joint) fn protect(&mut self, fault: &Gates, protection: &Protection) {
        let id = &self.config.id;
        if fault.get(id) == Some(&true) || protection.blocked(id) {
            self.inhibit();
        }
    }

    pub(in crate::joint) fn begin(&mut self, t: f64, events: &mut Vec<Value>) -> Result<()> {
        if !same(t, self.next()) {
            return Ok(());
        }
        let f = self
            .pwm
            .step(self.tick, None, false, None, false)
            .map_err(|_| anyhow::anyhow!("驱动 {} 的 PWM 计数时序无效。", self.config.id))?;
        if f.load {
            self.enabled = self.shadow_enable;
            let mut load = self.log(
                "pwm.load",
                self.active,
                f.active,
                json!({"period":f.period,"version":f.version,"enable":self.enabled}),
            );
            if let Some(low) = &self.config.low {
                load["lowDrive"] = json!(low);
            }
            events.push(load);
            self.active = f.active;
        }
        if f.compare {
            events.push(self.log("pwm.compare", f.count, f.count, json!({"down":f.down})));
        }
        self.frame = Some(f);
        if self.enabled == 0. {
            self.inhibit();
        }
        Ok(())
    }

    pub(in crate::joint) fn finish(
        &mut self,
        t: f64,
        plant: &Transient,
        left: &Storage,
        values: &mut Storage,
        events: &mut Vec<Value>,
        control: &mut AcceptedControl<'_>,
    ) -> Result<()> {
        if !same(t, self.next()) {
            return Ok(());
        }
        let frame = self.frame.context("硬件计数器尚未启动。")?;
        let ready = self.convert(frame, plant, left, values, events)?;
        self.interrupt(frame, ready, values, events, control)?;
        self.tick = self.tick.checked_add(1).context("硬件序号溢出。")?;
        self.ps = self
            .ps
            .checked_add(self.config.step)
            .context("硬件时刻溢出。")?;
        Ok(())
    }
}
