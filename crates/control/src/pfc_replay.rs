//! C4 reference chain. One accepted current sample in, one ideal PWM period out.
//! The caller owns time; the synthetic fixture below never models a power stage.

use crate::pfc::{PfcConfig, PfcFrame, PfcInput, PfcLoops};
use crate::synchronization::{PllConfig, PllOutput, SinglePhasePll};
use crate::totem::{Polarity, TotemConfig, TotemFrame, TotemInput, TotemPole};
use crate::{Result, Tick};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::f64::consts::TAU;

/// Tick is the fast sample index, not a rounded floating-point timestamp.
/// Current is signed; a negative zero voltage starts a negative half-cycle.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Measurement {
    pub tick: Tick,
    pub vac_v: f64,
    pub vdc_v: f64,
    pub current_a: f64,
    pub fault: bool,
}

#[derive(Debug, Serialize)]
pub struct Frame {
    pub sample: Measurement,
    pub pll: PllOutput,
    pub control: PfcFrame,
    pub gates: TotemFrame,
}

/// A clone includes synchronization, held outer reference and pending dead time.
#[derive(Clone)]
pub struct PfcDrive {
    pll: SinglePhasePll,
    loops: PfcLoops,
    modulator: TotemPole,
    period_ns: Tick,
}

impl PfcDrive {
    pub fn new(pll: PllConfig, loops: PfcConfig, pwm: TotemConfig) -> Result<Self> {
        if pll.nominal_hz != loops.line_hz
            || pll.sample_hz != loops.sample_hz
            || pll.sample_hz != 1e9 / pwm.period_ns as f64
        {
            return Err("PFC requires one synchronized sample per PWM period".into());
        }
        Ok(Self {
            pll: SinglePhasePll::new(pll)?,
            loops: PfcLoops::new(loops)?,
            modulator: TotemPole::new(pwm)?,
            period_ns: pwm.period_ns,
        })
    }

    pub fn step(&mut self, sample: Measurement) -> Result<Frame> {
        let start_ns = sample
            .tick
            .checked_mul(self.period_ns)
            .ok_or("PFC time overflow")?;
        // A rejected controller or gate transition must not advance the PLL.
        let mut next = self.clone();
        let pll = next.pll.step(sample.vac_v)?;
        let control = next.loops.step(PfcInput {
            tick: sample.tick,
            vdc_v: sample.vdc_v,
            vac_v: sample.vac_v,
            current_a: sample.current_a,
            phase_rad: pll.phase_rad,
            phase_valid: pll.locked,
            fault: sample.fault,
        })?;
        let gates = next.modulator.step(TotemInput {
            start_ns,
            polarity: if sample.vac_v.is_sign_negative() {
                Polarity::Negative
            } else {
                Polarity::Positive
            },
            boost_duty: control.duty,
            enabled: control.enabled,
            fault: sample.fault,
        })?;
        *self = next;
        Ok(Frame {
            sample,
            pll,
            control,
            gates,
        })
    }
}

const SAMPLES: Tick = 1000; // 50 kHz / 50 Hz

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Replay {
    format: String,
    warmup_cycles: Tick,
    periods: Tick,
    line_peak_v: f64,
    bus_v: f64,
    initial_peak_a: f64,
    current_peak_a: f64,
    fault: Option<[Tick; 2]>,
    line_dropout: Option<[Tick; 2]>,
}

impl Replay {
    fn validate(&self) -> Result<()> {
        if self.format != "ddea.pfc-replay/1"
            || self.warmup_cycles > 100
            || !(1..=10_000).contains(&self.periods)
            || !(0.0 < self.line_peak_v && self.line_peak_v < self.bus_v)
            || self.current_peak_a < 0.0
        {
            return Err("Expected ddea.pfc-replay/1, 0–100 warmup cycles, 1–10000 periods, 0 < line peak < bus and nonnegative current peak".into());
        }
        for [start, end] in [self.fault, self.line_dropout].into_iter().flatten() {
            if start >= end || end > self.periods {
                return Err(
                    "PFC disturbance must be a nonempty [start,end) within the recorded periods"
                        .into(),
                );
            }
        }
        Ok(())
    }

    fn sample(&self, tick: Tick) -> Measurement {
        let index = tick.checked_sub(self.warmup_cycles * SAMPLES);
        let active = |window: Option<[Tick; 2]>| {
            window
                .zip(index)
                .is_some_and(|([a, b], i)| (a..b).contains(&i))
        };
        // Reflect a half-wave to make opposite half-cycles exact negatives,
        // including the direction at zero. No cumulative phase drift.
        let k = tick % SAMPLES;
        let half = SAMPLES / 2;
        let magnitude = if active(self.line_dropout) {
            0.0
        } else {
            (TAU * (k % half) as f64 / SAMPLES as f64).sin()
        };
        let sine = if k < half { magnitude } else { -magnitude };
        Measurement {
            tick,
            vac_v: self.line_peak_v * sine,
            vdc_v: self.bus_v,
            current_a: self.current_peak_a * sine,
            fault: active(self.fault),
        }
    }
}

/// Read-only V10 control fixture. Keep absolute timestamps across the warmup boundary.
pub fn analyze(input: Value) -> Result<Value> {
    let replay: Replay = serde_json::from_value(input).map_err(|e| e.to_string())?;
    replay.validate()?;
    let pll = PllConfig::default();
    let loops = PfcConfig {
        initial_peak_a: replay.initial_peak_a,
        ..Default::default()
    };
    let pwm = TotemConfig::default();
    let mut drive = PfcDrive::new(pll, loops, pwm)?;
    let first = replay.warmup_cycles * SAMPLES;
    for tick in 0..first {
        drive.step(replay.sample(tick))?;
    }
    let trace = (first..first + replay.periods)
        .map(|tick| drive.step(replay.sample(tick)))
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({
        "ok": true, "scope": "fixed-input-control-replay", "design": replay,
        "pll": pll, "loops": loops, "pwm": pwm, "line_hz": 50,
        "first_tick": first, "duration_ns": replay.periods * pwm.period_ns,
        "locked_periods": trace.iter().filter(|f| f.pll.locked).count(),
        "blocked_periods": trace.iter().filter(|f| f.gates.blocked).count(),
        "zero_crossings": trace.iter().filter(|f| f.gates.zero_crossing).count(),
        "trace": trace
    }))
}
