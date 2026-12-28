use crate::{Result, Tick, clock::consecutive};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CounterAlignment {
    #[default]
    Edge,
    Center,
}
impl CounterAlignment {
    fn peak(self, period: Tick) -> Result<Tick> {
        match (self, period) {
            (_, 0) => Err("zero counter period".into()),
            (Self::Edge, p) => Ok(p - 1),
            (Self::Center, p) if p % 2 == 0 => Ok(p / 2),
            _ => Err("center-aligned period must be even".into()),
        }
    }
    fn count(self, period: Tick, phase: Tick) -> (Tick, bool) {
        let down = self == Self::Center && phase >= period / 2;
        (if down { period - phase } else { phase }, down)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterFrame {
    pub tick: Tick,
    pub count: Tick,
    pub active: Tick,
    pub shadow: Tick,
    pub down: bool,
    pub load: bool,
    pub compare: bool,
    pub sample: bool,
}

pub struct Counter {
    period: Tick,
    sample_tick: Tick,
    peak: Tick,
    alignment: CounterAlignment,
    active: Tick,
    shadow: Tick,
    last: Option<Tick>,
}
impl Counter {
    pub fn new(
        period: Tick,
        initial_compare: Tick,
        sample_tick: Tick,
        alignment: CounterAlignment,
    ) -> Result<Self> {
        let peak = alignment.peak(period)?;
        if sample_tick >= period || initial_compare > peak {
            return Err("counter sample phase or compare out of range".into());
        }
        Ok(Self {
            period,
            sample_tick,
            peak,
            alignment,
            active: initial_compare,
            shadow: initial_compare,
            last: None,
        })
    }
    pub fn step(&mut self, tick: Tick, write: Option<Tick>) -> Result<CounterFrame> {
        consecutive(self.last, tick, "counter")?;
        if write.is_some_and(|v| v > self.peak) {
            return Err("counter compare out of range".into());
        }
        let phase = tick % self.period;
        let (count, down) = self.alignment.count(self.period, phase);
        let load = phase == 0;
        if load {
            self.active = self.shadow;
        }
        if let Some(value) = write {
            self.shadow = value;
        }
        self.last = Some(tick);
        Ok(CounterFrame {
            tick,
            count,
            active: self.active,
            shadow: self.shadow,
            down,
            load,
            compare: count == self.active,
            sample: phase == self.sample_tick,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PwmLoad {
    #[default]
    Zero,
    Peak,
    ZeroAndPeak,
}
#[derive(Debug, Clone, Copy, Default)]
pub struct PwmConfig {
    pub period: Tick,
    pub initial_compare: Tick,
    pub dead_time: Tick,
    pub alignment: CounterAlignment,
    pub load_point: PwmLoad,
    pub latch_fault: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PwmFrame {
    pub tick: Tick,
    pub count: Tick,
    pub active: Tick,
    pub shadow: Tick,
    pub period: Tick,
    pub shadow_period: Tick,
    pub version: Tick,
    pub down: bool,
    pub load: bool,
    pub compare: bool,
    pub high: bool,
    pub low: bool,
    pub blocked: bool,
}
#[derive(Clone, Copy)]
struct Registers {
    period: Tick,
    compare: Tick,
}
impl Registers {
    fn new(period: Tick, compare: Tick, alignment: CounterAlignment) -> Result<Self> {
        if compare > alignment.peak(period)? {
            return Err("PWM compare out of range".into());
        }
        Ok(Self { period, compare })
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Gate {
    Off,
    High,
    Low,
}
#[derive(Clone)]
struct TurnOn {
    gate: Gate,
    start: Tick,
    version: Tick,
}

#[derive(Clone)]
pub struct Pwm {
    config: PwmConfig,
    active: Registers,
    shadow: Registers,
    last: Option<Tick>,
    phase: Tick,
    version: Tick,
    blocked: bool,
    gate: Gate,
    pending: Option<TurnOn>,
}
impl Pwm {
    pub fn new(config: PwmConfig) -> Result<Self> {
        if config.alignment == CounterAlignment::Edge && config.load_point != PwmLoad::Zero {
            return Err("peak load requires center alignment".into());
        }
        let active = Registers::new(config.period, config.initial_compare, config.alignment)?;
        Ok(Self {
            config,
            active,
            shadow: active,
            last: None,
            phase: 0,
            version: 0,
            blocked: false,
            gate: Gate::Off,
            pending: None,
        })
    }
    /// 异步保护可发生在两个硬件 tick 之间。解除后需在下次判定重新走死区。
    pub fn inhibit(&mut self) {
        self.gate = Gate::Off;
        self.pending = None;
    }

    /// 同刻 ADC 读取电气右极限后才允许写影子。已生效的装载不再改变。
    pub fn write_shadow(&mut self, period: Tick, compare: Tick) -> Result<()> {
        self.shadow = Registers::new(period, compare, self.config.alignment)?;
        Ok(())
    }

    fn drive(&mut self, tick: Tick, target: Gate) {
        if self.blocked {
            self.inhibit();
        } else if self.gate != target {
            self.gate = Gate::Off;
            if self
                .pending
                .as_ref()
                .is_none_or(|p| p.gate != target || p.version != self.version)
            {
                self.pending = Some(TurnOn {
                    gate: target,
                    start: tick,
                    version: self.version,
                });
            }
            if tick - self.pending.as_ref().unwrap().start >= self.config.dead_time {
                self.gate = target;
                self.pending = None;
            }
        }
    }
    /// An incompatible period/compare pair does not consume this tick. A load
    /// always transfers both OLD shadow registers before accepting new writes.
    pub fn step(
        &mut self,
        tick: Tick,
        write: Option<Tick>,
        fault: bool,
        period_write: Option<Tick>,
        clear_fault: bool,
    ) -> Result<PwmFrame> {
        consecutive(self.last, tick, "PWM")?;
        let c = self.config;
        let next = Registers::new(
            period_write.unwrap_or(self.shadow.period),
            write.unwrap_or(self.shadow.compare),
            c.alignment,
        )?;
        self.blocked = fault || (self.blocked && c.latch_fault && !clear_fault);
        let peak = c.alignment == CounterAlignment::Center && self.phase == self.active.period / 2;
        let load = (self.phase == 0 && c.load_point != PwmLoad::Peak)
            || (peak && c.load_point != PwmLoad::Zero);
        if load {
            if self.active.period != self.shadow.period {
                self.version += 1;
                if peak {
                    self.phase = self.shadow.period / 2;
                }
            }
            self.active = self.shadow;
        }
        let (count, down) = c.alignment.count(self.active.period, self.phase);
        let compare = count == self.active.compare;
        self.drive(
            tick,
            if count < self.active.compare || (compare && down) {
                Gate::High
            } else {
                Gate::Low
            },
        );
        self.shadow = next;
        self.last = Some(tick);
        self.phase += 1;
        if self.phase == self.active.period {
            self.phase = 0;
        }
        Ok(PwmFrame {
            tick,
            count,
            active: self.active.compare,
            shadow: next.compare,
            period: self.active.period,
            shadow_period: next.period,
            version: self.version,
            down,
            load,
            compare,
            high: self.gate == Gate::High,
            low: self.gate == Gate::Low,
            blocked: self.blocked,
        })
    }
}
