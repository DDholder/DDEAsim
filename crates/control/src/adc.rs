use crate::{Result, Tick, clock::consecutive};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AdcSide {
    #[default]
    Left,
    Right,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AdcRounding {
    #[default]
    Nearest,
    Floor,
}
#[derive(Debug, Clone, Copy, Default)]
pub struct AdcConfig {
    pub ideal: bool,
    pub window: Tick,
    pub conversion: Tick,
    pub lower: f64,
    pub upper: f64,
    pub bits: u32,
    pub side: AdcSide,
    pub rounding: AdcRounding,
}
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AdcFrame {
    pub tick: Tick,
    pub accepted: bool,
    pub dropped: bool,
    pub busy: bool,
    pub latched: bool,
    pub ready: bool,
    pub sample: f64,
    pub value: f64,
    pub code: u32,
    pub saturated: bool,
    pub microstep: u32,
}

#[derive(Clone, Copy)]
struct Conversion {
    ready: Tick,
    sample: f64,
}

#[derive(Clone, Copy, Default)]
struct Reading {
    value: f64,
    code: u32,
    saturated: bool,
}

#[derive(Clone)]
pub struct Adc {
    config: AdcConfig,
    last: Option<Tick>,
    pending: Option<Conversion>,
    reading: Reading,
}
impl Adc {
    pub fn new(mut config: AdcConfig) -> Result<Self> {
        if config.ideal {
            config.window = 0;
            config.conversion = 0;
        } else {
            if !(1..=32).contains(&config.bits)
                || config.lower >= config.upper
                || !(config.upper - config.lower).is_finite()
            {
                return Err("invalid ADC range or resolution".into());
            }
            config
                .window
                .checked_add(config.conversion)
                .ok_or("ADC latency overflow")?;
        }
        Ok(Self {
            config,
            last: None,
            pending: None,
            reading: Reading::default(),
        })
    }
    fn convert(&self, sample: f64) -> Reading {
        let c = self.config;
        if c.ideal {
            return Reading {
                value: sample,
                ..Default::default()
            };
        }
        let clipped = sample.clamp(c.lower, c.upper);
        let max = ((1u64 << c.bits) - 1) as f64;
        let scaled = (clipped - c.lower) / (c.upper - c.lower) * max;
        let rounded = match c.rounding {
            AdcRounding::Nearest => scaled.round(),
            AdcRounding::Floor => scaled.floor(),
        };
        let fraction = rounded / max;
        // Match std::lerp for opposite signs and preserve both endpoints.
        let value = if c.lower <= 0. && c.upper >= 0. {
            fraction * c.upper + (1. - fraction) * c.lower
        } else if fraction == 1. {
            c.upper
        } else {
            (c.lower + fraction * (c.upper - c.lower)).min(c.upper)
        };
        Reading {
            value,
            code: rounded as u32,
            saturated: clipped != sample,
        }
    }
    pub fn step(&mut self, tick: Tick, trigger: bool, left: f64, right: f64) -> Result<AdcFrame> {
        consecutive(self.last, tick, "ADC")?;
        // Stage completion and a possible new zero-window conversion together.
        let mut pending = self.pending;
        let mut reading = self.reading;
        let c = self.config;
        let mut f = AdcFrame {
            tick,
            ..Default::default()
        };
        let mut advance = |pending: &mut Option<Conversion>| -> Result<()> {
            if let Some(p) = pending {
                if p.ready - c.conversion == tick {
                    f.sample = match c.side {
                        AdcSide::Left => left,
                        AdcSide::Right => right,
                    };
                    if !f.sample.is_finite() {
                        return Err("non-finite ADC sample".into());
                    }
                    p.sample = f.sample;
                    f.latched = true;
                }
                if p.ready == tick {
                    reading = self.convert(p.sample);
                    *pending = None;
                    f.ready = true;
                    f.microstep = u32::from(c.ideal);
                }
            }
            Ok(())
        };
        advance(&mut pending)?;
        if trigger && pending.is_some() {
            f.dropped = true;
        } else if trigger {
            let ready = tick
                .checked_add(c.window + c.conversion)
                .ok_or("ADC completion tick overflow")?;
            pending = Some(Conversion { ready, sample: 0. });
            f.accepted = true;
            advance(&mut pending)?;
        }
        self.last = Some(tick);
        self.pending = pending;
        self.reading = reading;
        f.busy = pending.is_some();
        f.value = reading.value;
        f.code = reading.code;
        f.saturated = reading.saturated;
        Ok(f)
    }
}
