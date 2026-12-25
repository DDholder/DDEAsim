//! Sampled boost PFC. The synchronizer supplies phase; a separate modulator
//! owns commutation, dead time and the final protection override.

use crate::{DiscretePi, PiConfig, Result, Tick};
use serde::Serialize;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct PfcConfig {
    pub sample_hz: f64,
    /// Nominal line frequency, not a substitute for a valid phase sample.
    pub line_hz: f64,
    /// Voltage PI fires on multiples of this many current samples, from zero.
    pub outer_divider: Tick,
    /// False: both tasks read one snapshot. True: publish voltage PI first.
    pub use_new_peak: bool,
    pub target_v: f64,
    /// Both the startup hold and the fixed bias of the voltage PI.
    pub initial_peak_a: f64,
    pub min_peak_a: f64,
    pub max_peak_a: f64,
    pub voltage_kp: f64,
    pub voltage_ki: f64,
    pub current_kp: f64,
    pub current_ki: f64,
    pub min_duty: f64,
    pub max_duty: f64,
}

/// V10 timing with illustrative gains and limits, not a plant tuning result.
impl Default for PfcConfig {
    fn default() -> Self {
        Self {
            sample_hz: 50_000.,
            line_hz: 50.,
            outer_divider: 50,
            use_new_peak: false,
            target_v: 400.,
            initial_peak_a: 10.,
            min_peak_a: 0.,
            max_peak_a: 20.,
            voltage_kp: 0.1,
            voltage_ki: 2.,
            current_kp: 0.02,
            current_ki: 20.,
            min_duty: 0.02,
            max_duty: 0.98,
        }
    }
}

impl PfcConfig {
    fn voltage(self) -> PiConfig {
        PiConfig {
            kp: self.voltage_kp,
            ki: self.voltage_ki,
            bias: self.initial_peak_a,
            lower: self.min_peak_a,
            upper: self.max_peak_a,
        }
    }

    fn current(self, feedforward: f64) -> PiConfig {
        PiConfig {
            kp: self.current_kp,
            ki: self.current_ki,
            bias: feedforward,
            lower: self.min_duty,
            upper: self.max_duty,
        }
    }
}

/// One synchronous snapshot. Both line quantities are signed. At exact zero
/// the sign bit of `vac_v` selects the intended half-cycle (+0 or -0).
#[derive(Debug, Clone, Copy, Serialize)]
pub struct PfcInput {
    pub tick: Tick,
    pub vdc_v: f64,
    pub vac_v: f64,
    pub current_a: f64,
    pub phase_rad: f64,
    pub phase_valid: bool,
    pub fault: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PfcFrame {
    pub tick: Tick,
    pub phase_tick: Tick,
    pub current_tick: Tick,
    /// Latest voltage PI publication, including this tick. None = startup hold.
    pub outer_tick: Option<Tick>,
    pub outer_updated: bool,
    pub published_peak_a: f64,
    /// Publication visible to the current PI, possibly one update older.
    pub peak_tick: Option<Tick>,
    pub peak_a: f64,
    pub reference_a: f64,
    /// Signed line error, before conversion to boost switch coordinates.
    pub error_a: f64,
    pub boost_error_a: f64,
    pub feedforward: f64,
    /// Pre-modulation command. Disabled frames request no pulses, even when
    /// min_duty > 0; the modulator must also respect `enabled`.
    pub duty: f64,
    pub voltage_integral: f64,
    pub current_integral: f64,
    /// Limited means actual clipping, distinct from rejecting a trial increment.
    pub voltage_limited: bool,
    pub current_limited: bool,
    pub voltage_frozen: bool,
    pub current_frozen: bool,
    pub phase_valid: bool,
    pub fault: bool,
    pub enabled: bool,
    pub recovered: bool,
}

#[derive(Debug, Clone)]
pub struct PfcLoops {
    config: PfcConfig,
    last: Option<PfcFrame>,
}

impl PfcLoops {
    pub fn new(c: PfcConfig) -> Result<Self> {
        if !c.sample_hz.is_finite()
            || !c.line_hz.is_finite()
            || c.line_hz <= 0.
            || c.sample_hz <= 2. * c.line_hz
            || c.outer_divider == 0
            || c.outer_divider > 1 << 53
            || !(c.outer_divider as f64 / c.sample_hz).is_finite()
            || !c.target_v.is_finite()
            || c.target_v <= 0.
        {
            return Err("PFC requires valid sampling rates, divider and positive target V".into());
        }
        DiscretePi::new(c.voltage(), 0.)?;
        DiscretePi::new(c.current(0.), 0.)?;
        if c.min_peak_a < 0.
            || !(c.min_peak_a..=c.max_peak_a).contains(&c.initial_peak_a)
            || c.min_duty < 0.
            || c.max_duty > 1.
            || [c.voltage_kp, c.voltage_ki, c.current_kp, c.current_ki]
                .into_iter()
                .any(|gain| gain < 0.)
        {
            return Err("PFC requires nonnegative gains, bounded peak A and duty in [0, 1]".into());
        }
        Ok(Self {
            config: c,
            last: None,
        })
    }

    pub fn reset(&mut self) {
        self.last = None;
    }

    /// Consecutive fast ticks from zero. Fault or loss of lock consumes a tick
    /// but skips both PIs. Resume on the original grid with no catch-up term.
    /// Only a complete frame commits; errors leave the tick available for retry.
    pub fn step(&mut self, sample: PfcInput) -> Result<PfcFrame> {
        let tick = sample.tick;
        let expected = match self.last {
            Some(last) => last.tick.checked_add(1).ok_or("PFC tick overflow")?,
            None => 0,
        };
        if tick != expected {
            return Err(format!("PFC expected sample {expected}, got {tick}"));
        }
        let c = self.config;
        let enabled = sample.phase_valid && !sample.fault;
        let peak_a = self.last.map_or(c.initial_peak_a, |f| f.published_peak_a);
        let peak_tick = self.last.and_then(|f| f.outer_tick);
        let mut frame = PfcFrame {
            tick,
            phase_tick: tick,
            current_tick: tick,
            outer_tick: peak_tick,
            outer_updated: enabled && tick.is_multiple_of(c.outer_divider),
            published_peak_a: peak_a,
            peak_tick,
            peak_a,
            reference_a: 0.,
            error_a: 0.,
            boost_error_a: 0.,
            feedforward: 0.,
            duty: 0.,
            voltage_integral: self.last.map_or(0., |f| f.voltage_integral),
            current_integral: self.last.map_or(0., |f| f.current_integral),
            voltage_limited: false,
            current_limited: false,
            voltage_frozen: !enabled,
            current_frozen: !enabled,
            phase_valid: sample.phase_valid,
            fault: sample.fault,
            enabled,
            recovered: enabled && self.last.is_some_and(|f| !f.enabled),
        };
        if enabled {
            if sample.vdc_v <= 0.
                || ![
                    sample.vdc_v,
                    sample.vac_v,
                    sample.current_a,
                    sample.phase_rad,
                ]
                .into_iter()
                .all(f64::is_finite)
            {
                return Err("PFC requires finite active samples and positive DC voltage".into());
            }
            if frame.outer_updated {
                let mut voltage = DiscretePi::new(c.voltage(), frame.voltage_integral)?;
                let dt = c.outer_divider as f64 / c.sample_hz;
                let v = voltage.step(c.target_v, sample.vdc_v, dt)?;
                frame.outer_tick = Some(tick);
                frame.published_peak_a = v.duty;
                frame.voltage_integral = v.integral;
                frame.voltage_limited = v.unclamped != v.duty;
                frame.voltage_frozen = v.frozen;
                if c.use_new_peak {
                    frame.peak_tick = Some(tick);
                    frame.peak_a = v.duty;
                }
            }
            frame.reference_a = frame.peak_a * sample.phase_rad.sin();
            frame.error_a = frame.reference_a - sample.current_a;
            frame.boost_error_a = if sample.vac_v.is_sign_negative() {
                -frame.error_a
            } else {
                frame.error_a
            };
            // Include the changing feedforward in the PI trial, not after its
            // clamp: otherwise the integrator can wind up at line zero.
            frame.feedforward = 1. - sample.vac_v.abs() / sample.vdc_v;
            let mut current =
                DiscretePi::new(c.current(frame.feedforward), frame.current_integral)?;
            let i = current.step(frame.boost_error_a, 0., 1. / c.sample_hz)?;
            frame.duty = i.duty;
            frame.current_integral = i.integral;
            frame.current_limited = i.unclamped != i.duty;
            frame.current_frozen = i.frozen;
        }
        self.last = Some(frame);
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_6};

    // 2 ms voltage period: +0.05 A/V per update. 1 ms current period:
    // +0.01 duty/A per sample. Expected vectors below are hand calculated.
    fn config() -> PfcConfig {
        PfcConfig {
            sample_hz: 1000.,
            outer_divider: 2,
            voltage_kp: 0.5,
            voltage_ki: 25.,
            current_kp: 0.02,
            current_ki: 10.,
            ..PfcConfig::default()
        }
    }

    fn sample(tick: Tick, vdc_v: f64, vac_v: f64, current_a: f64, phase_rad: f64) -> PfcInput {
        PfcInput {
            tick,
            vdc_v,
            vac_v,
            current_a,
            phase_rad,
            phase_valid: true,
            fault: false,
        }
    }

    fn near(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-12, "{actual} != {expected}");
    }

    #[test]
    fn fixed_signed_vectors_use_the_declared_publication() {
        let mut loops = PfcLoops::new(config()).unwrap();
        let first = sample(0, 396., 198., 8., FRAC_PI_2);
        // Input, visible source tick, latest peak, signed reference, signed
        // error, voltage integral, current integral, switch duty.
        for (input, source, peak, reference, error, vi, ii, duty) in [
            (first, None, 12.2, 10., 2., 0.2, 0.02, 0.56),
            (
                sample(1, 300., -150., -10.2, -FRAC_PI_2),
                Some(0),
                12.2,
                -12.2,
                -2.,
                0.2,
                0.04,
                0.58,
            ),
            (
                sample(2, 402., -201., -13.2, -FRAC_PI_2),
                Some(0),
                9.1,
                -12.2,
                1.,
                0.1,
                0.03,
                0.51,
            ),
            (
                sample(3, 400., 200., 4.55, FRAC_PI_6),
                Some(2),
                9.1,
                4.55,
                0.,
                0.1,
                0.03,
                0.53,
            ),
        ] {
            let f = loops.step(input).unwrap();
            assert_eq!((f.phase_tick, f.current_tick), (input.tick, input.tick));
            assert_eq!(f.peak_tick, source);
            assert_eq!(f.outer_tick, Some(input.tick / 2 * 2));
            assert_eq!(f.outer_updated, input.tick.is_multiple_of(2));
            near(f.published_peak_a, peak);
            near(f.reference_a, reference);
            near(f.error_a, error);
            near(f.voltage_integral, vi);
            near(f.current_integral, ii);
            near(f.feedforward, 0.5);
            near(f.duty, duty);
        }

        let mut ordered = PfcLoops::new(PfcConfig {
            use_new_peak: true,
            ..config()
        })
        .unwrap();
        let f = ordered.step(first).unwrap();
        assert_eq!(f.peak_tick, Some(0));
        near(f.reference_a, 12.2);
        near(f.duty, 0.626);
    }

    #[test]
    fn both_rails_freeze_then_release_without_windup() {
        let mut loops = PfcLoops::new(PfcConfig {
            outer_divider: 1,
            use_new_peak: true,
            ..config()
        })
        .unwrap();
        for (input, peak, duty) in [
            (sample(0, 300., 0., 0., FRAC_PI_2), 20., 0.98),
            (sample(1, 500., 500., 20., FRAC_PI_2), 0., 0.02),
        ] {
            let f = loops.step(input).unwrap();
            assert!(f.voltage_limited && f.voltage_frozen && f.current_limited && f.current_frozen);
            near(f.peak_a, peak);
            near(f.duty, duty);
            near(f.voltage_integral, 0.);
            near(f.current_integral, 0.);
        }
        let f = loops.step(sample(2, 402., 201., 9.95, FRAC_PI_2)).unwrap();
        assert!(!f.voltage_frozen && !f.current_frozen);
        near(f.voltage_integral, -0.05);
        near(f.current_integral, -0.01);
        near(f.duty, 0.47);
    }

    #[test]
    fn signed_zero_selects_half_cycle_and_feedforward_is_in_the_trial() {
        let run = |vac, i| {
            PfcLoops::new(config())
                .unwrap()
                .step(sample(0, 400., vac, i, 0.))
                .unwrap()
        };
        let pos = run(0., 2.);
        let neg = run(-0., 2.);
        near(pos.boost_error_a, -2.);
        near(neg.boost_error_a, 2.);
        near(pos.duty, 0.94);
        near(neg.duty, 0.98);
        // Trial 0.97 + 0.008 + 0.004 exceeds 0.98. Rejecting the
        // increment leaves 0.978, not a clipped command.
        let f = run(12., -0.4);
        assert!(f.current_frozen && !f.current_limited);
        near(f.current_integral, 0.);
        near(f.duty, 0.978);
    }

    #[test]
    fn fault_and_invalid_phase_hold_state_without_replaying_missed_ticks() {
        let mut loops = PfcLoops::new(config()).unwrap();
        let first = sample(0, 396., 198., 8., FRAC_PI_2);
        let initial = loops.step(first).unwrap();
        assert!(!initial.recovered);
        for input in [
            PfcInput {
                tick: 1,
                fault: true,
                ..first
            },
            PfcInput {
                tick: 2,
                phase_valid: false,
                phase_rad: f64::NAN,
                ..first
            },
        ] {
            let f = loops.step(input).unwrap();
            assert!(!f.enabled && !f.outer_updated && f.voltage_frozen && f.current_frozen);
            assert_eq!(f.outer_tick, Some(0));
            near(f.voltage_integral, 0.2);
            near(f.current_integral, 0.02);
            near(f.reference_a, 0.);
            near(f.duty, 0.);
        }
        let f = loops.step(sample(3, 396., 198., 11.2, FRAC_PI_2)).unwrap();
        assert!(f.enabled && f.recovered && !f.outer_updated);
        near(f.reference_a, 12.2);
        near(f.current_integral, 0.03);
        let f = loops.step(PfcInput { tick: 4, ..first }).unwrap();
        assert!(f.outer_updated && !f.recovered);
        near(f.voltage_integral, 0.4);
        loops.reset();
        assert_eq!(loops.step(first).unwrap(), initial);
    }

    #[test]
    fn rejected_ticks_and_inner_overflow_do_not_commit_outer_update() {
        let mut loops = PfcLoops::new(PfcConfig {
            current_kp: 2.,
            ..config()
        })
        .unwrap();
        let first = sample(0, 396., 198., 10., FRAC_PI_2);
        let mut snapshot = loops.clone();
        for bad in [
            PfcInput { tick: 1, ..first },
            PfcInput { vdc_v: 0., ..first },
            PfcInput {
                phase_rad: f64::NAN,
                ..first
            },
            PfcInput {
                current_a: f64::MAX,
                ..first
            },
        ] {
            assert!(loops.step(bad).is_err());
        }
        assert_eq!(loops.step(first).unwrap(), snapshot.step(first).unwrap());
        assert!(loops.step(first).is_err());
        let next = PfcInput { tick: 1, ..first };
        assert_eq!(loops.step(next).unwrap(), snapshot.step(next).unwrap());
    }

    #[test]
    fn invalid_clock_and_physical_limits_are_rejected() {
        for bad in [
            PfcConfig {
                outer_divider: 0,
                ..config()
            },
            PfcConfig {
                line_hz: 500.,
                ..config()
            },
            PfcConfig {
                min_peak_a: -1.,
                ..config()
            },
            PfcConfig {
                initial_peak_a: 21.,
                ..config()
            },
            PfcConfig {
                voltage_ki: f64::INFINITY,
                ..config()
            },
            PfcConfig {
                min_duty: 1.,
                ..config()
            },
            PfcConfig {
                max_duty: 1.1,
                ..config()
            },
        ] {
            assert!(PfcLoops::new(bad).is_err());
        }
    }
}
