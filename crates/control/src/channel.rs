use crate::{
    Adc, AdcConfig, AdcFrame, Event, Pwm, PwmConfig, PwmFrame, Result, Tick, TriggerHistory,
    clock::consecutive,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BusyPolicy {
    #[default]
    Drop,
    Coalesce,
}
#[derive(Debug, Clone, Copy, Default)]
pub struct IsrConfig {
    pub tick_seconds: f64,
    pub first_dt: Tick,
    pub write_delay: Tick,
    pub busy: BusyPolicy,
}
#[derive(Debug, Clone, PartialEq)]
pub struct IsrRequest {
    pub event: Event,
    pub sample: f64,
    pub deadline: Tick,
}
#[derive(Debug, Default, Clone, PartialEq)]
pub struct IsrFrame {
    pub tick: Tick,
    pub started: bool,
    pub source: Option<IsrRequest>,
    pub dt: Tick,
    pub scheduled_write: Tick,
    pub missed_deadline: bool,
    pub write: Option<f64>,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct IsrStats {
    pub started: Tick,
    pub dropped: Tick,
    pub coalesced: Tick,
    pub missed_deadlines: Tick,
}

pub type Callback<'a> = Box<dyn FnMut(f64, f64, f64) -> Result<f64> + Send + 'a>;

pub struct Isr<'a> {
    scheduler: IsrSchedule,
    callback: Callback<'a>,
}

/// 中断的可回滚状态，不持有回调。硬件联合执行由试算实例提供本拍调用。
#[derive(Clone)]
pub struct IsrSchedule {
    config: IsrConfig,
    history: TriggerHistory,
    stats: IsrStats,
    last: Option<Tick>,
    last_start: Option<Tick>,
    pending: Option<IsrRequest>,
    write_tick: Tick,
    staged: f64,
    stopped: bool,
    calls: u64,
}
impl<'a> Isr<'a> {
    pub fn new(
        config: IsrConfig,
        callback: impl FnMut(f64, f64, f64) -> Result<f64> + Send + 'a,
    ) -> Result<Self> {
        Ok(Self {
            scheduler: IsrSchedule::new(config)?,
            callback: Box::new(callback),
        })
    }
    pub fn stats(&self) -> IsrStats {
        self.scheduler.stats()
    }
    pub fn step(&mut self, tick: Tick, request: Option<IsrRequest>) -> Result<IsrFrame> {
        let seconds = self.scheduler.config.tick_seconds;
        self.scheduler.step_with(tick, request, |source, dt| {
            (self.callback)(tick as f64 * seconds, dt as f64 * seconds, source.sample)
        })
    }
}

impl IsrSchedule {
    pub fn new(config: IsrConfig) -> Result<Self> {
        if !config.tick_seconds.is_finite() || config.tick_seconds <= 0. {
            return Err("invalid ISR configuration".into());
        }
        Ok(Self {
            config,
            history: TriggerHistory::default(),
            stats: IsrStats::default(),
            last: None,
            last_start: None,
            pending: None,
            write_tick: 0,
            staged: 0.,
            stopped: false,
            calls: 0,
        })
    }
    pub fn stats(&self) -> IsrStats {
        self.stats
    }
    pub fn step_with(
        &mut self,
        tick: Tick,
        request: Option<IsrRequest>,
        run: impl FnOnce(&IsrRequest, Tick) -> Result<f64>,
    ) -> Result<IsrFrame> {
        if self.stopped {
            return Err("ISR failed or callback still running".into());
        }
        consecutive(self.last, tick, "ISR")?;
        if request
            .as_ref()
            .is_some_and(|r| r.event.tick != tick || !r.sample.is_finite())
        {
            return Err("invalid ISR sample or trigger time".into());
        }
        let mut frame = IsrFrame {
            tick,
            write: (self.last_start.is_some() && tick == self.write_tick).then_some(self.staged),
            started: tick >= self.write_tick && (self.pending.is_some() || request.is_some()),
            ..Default::default()
        };
        let c = self.config;
        let t = tick as f64 * c.tick_seconds;
        if frame.started {
            frame.scheduled_write = tick
                .checked_add(c.write_delay)
                .ok_or("ISR write tick overflow")?;
            frame.dt = self.last_start.map_or(c.first_dt, |start| tick - start);
            if !t.is_finite() || !(frame.dt as f64 * c.tick_seconds).is_finite() {
                return Err("ISR time overflows seconds".into());
            }
        }
        if let Some(r) = &request {
            self.history.accept(&r.event, 0)?;
        }
        if frame.started {
            // An older coalesced request starts first; a simultaneous arrival waits.
            let source = if self.pending.is_some() {
                std::mem::replace(&mut self.pending, request)
            } else {
                request
            }
            .unwrap();
            frame.missed_deadline = frame.scheduled_write >= source.deadline;
            self.stopped = true;
            self.calls += 1;
            self.staged = run(&source, frame.dt)?;
            if !self.staged.is_finite() {
                return Err("non-finite ISR result".into());
            }
            self.stopped = false;
            frame.source = Some(source);
            if c.write_delay == 0 {
                frame.write = Some(self.staged);
            }
            self.write_tick = frame.scheduled_write;
            self.last_start = Some(tick);
            self.stats.started += 1;
            self.stats.missed_deadlines += u64::from(frame.missed_deadline);
        } else if let Some(r) = request {
            match c.busy {
                BusyPolicy::Drop => self.stats.dropped += 1,
                BusyPolicy::Coalesce => {
                    self.stats.coalesced += u64::from(self.pending.replace(r).is_some())
                }
            }
        }
        self.last = Some(tick);
        Ok(frame)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ChannelConfig {
    pub trigger_id: String,
    pub tick_seconds: f64,
    pub adc: AdcConfig,
    pub period: Tick,
    pub initial_compare: Tick,
    pub dead_time: Tick,
    pub write_delay: Tick,
    pub busy: BusyPolicy,
    pub latch_fault: bool,
}
#[derive(Debug, Clone, Copy, Default)]
pub struct ChannelInput {
    pub left: f64,
    pub right: f64,
    pub fault: bool,
    pub clear_fault: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelFrame {
    pub adc: AdcFrame,
    pub isr: IsrFrame,
    pub pwm: PwmFrame,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeDecision {
    Rejected,
    Accepted,
}

pub struct ControlChannel<'a> {
    config: ChannelConfig,
    adc: Adc,
    isr: Isr<'a>,
    pwm: Pwm,
    sequence: u64,
    stopped: bool,
}
impl<'a> ControlChannel<'a> {
    pub fn new(
        config: ChannelConfig,
        duty: impl FnMut(f64, f64, f64) -> Result<f64> + Send + 'a,
    ) -> Result<Self> {
        if config.trigger_id.is_empty() {
            return Err("missing channel trigger ID".into());
        }
        if config.period > 1 << 53 {
            return Err("period exceeds exact double integer range".into());
        }
        let adc = Adc::new(config.adc)?;
        let isr = Isr::new(
            IsrConfig {
                tick_seconds: config.tick_seconds,
                first_dt: config.period,
                write_delay: if config.adc.ideal {
                    0
                } else {
                    config.write_delay
                },
                busy: config.busy,
            },
            duty,
        )?;
        let pwm = Pwm::new(PwmConfig {
            period: config.period,
            initial_compare: config.initial_compare,
            dead_time: config.dead_time,
            latch_fault: config.latch_fault,
            ..Default::default()
        })?;
        Ok(Self {
            config,
            adc,
            isr,
            pwm,
            sequence: 0,
            stopped: false,
        })
    }
    pub fn stats(&self) -> IsrStats {
        self.isr.stats()
    }
    pub fn calls(&self) -> u64 {
        self.isr.scheduler.calls
    }
    pub fn step(
        &mut self,
        tick: Tick,
        input: ChannelInput,
        decision: TimeDecision,
    ) -> Result<Option<ChannelFrame>> {
        if self.stopped {
            return Err("control channel stopped".into());
        }
        if decision == TimeDecision::Rejected {
            return Ok(None);
        }
        let period = self.config.period;
        let adc = self
            .adc
            .step(tick, tick.is_multiple_of(period), input.left, input.right)?;
        // Once a peripheral has committed, external callback effects cannot be undone.
        self.stopped = true;
        let request = if adc.ready {
            let c = self.config.adc;
            let sampled_at = if c.ideal {
                tick
            } else {
                tick - c.conversion - c.window
            };
            let deadline = sampled_at
                .checked_add(period)
                .ok_or("next load tick overflows")?;
            let event = Event {
                tick,
                microstep: adc.microstep,
                priority: 0,
                id: self.config.trigger_id.clone(),
                sequence: self.sequence,
            };
            self.sequence += 1;
            Some(IsrRequest {
                event,
                sample: adc.value,
                deadline,
            })
        } else {
            None
        };
        let isr = self.isr.step(tick, request)?;
        let compare = if let Some(command) = isr.write {
            let count = (command * period as f64).round();
            if command < 0. || count >= period as f64 {
                return Err("duty outside representable PWM range".into());
            }
            Some(count as Tick)
        } else {
            None
        };
        let pwm = self
            .pwm
            .step(tick, compare, input.fault, None, input.clear_fault)?;
        self.stopped = false;
        Ok(Some(ChannelFrame { adc, isr, pwm }))
    }
}
