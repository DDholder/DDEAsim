//! LLC half-bridge command adapter. Inputs are already published Hz commands;
//! the C2 PWM alone handles shadow loading, protection and complementary gates.

use crate::{AdcSide, Pwm, PwmConfig, PwmFrame, Result, Tick};

#[derive(Debug, Clone, Copy)]
pub struct LlcConfig {
    pub timer_hz: f64,
    pub min_hz: f64,
    pub max_hz: f64,
    pub initial_hz: f64,
    /// Applied to the continuous-valued command before timer quantization.
    pub slew_hz_per_s: Option<f64>,
    /// Timer ticks. A dead time as long as a half-cycle suppresses its pulse.
    pub dead_time: Tick,
    pub latch_fault: bool,
}

impl LlcConfig {
    fn hz(self, period: Tick) -> f64 {
        self.timer_hz / period as f64
    }

    // Nearest whole half-period (ties round up) keeps the two legs symmetric.
    // At a band edge the nearest count may be just outside the allowed band;
    // move one count inward and check the actual frequency, not the request.
    fn period(self, hz: f64) -> Result<Tick> {
        let half = (self.timer_hz / hz / 2.).round().max(1.) as Tick;
        let mut period = half * 2;
        let actual = self.hz(period);
        if actual > self.max_hz {
            period += 2;
        } else if actual < self.min_hz && period > 2 {
            period -= 2;
        }
        if !(self.min_hz..=self.max_hz).contains(&self.hz(period)) {
            return Err("LLC band contains no realizable even timer period".into());
        }
        Ok(period)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrequencyWrite {
    pub requested_hz: f64,
    pub clamped_hz: f64,
    pub limited_hz: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlcGate {
    High,
    Low,
}

/// Sample the accepted left limit at `tick` before applying the new gates.
/// `[dead_time_start, tick)` is the final uninterrupted C2 turn-on delay,
/// not time spent in fault lockout. Electrical measurements belong to N3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreTurnOn {
    pub tick: Tick,
    pub version: Tick,
    pub gate: LlcGate,
    pub side: AdcSide,
    pub dead_time_start: Tick,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LlcFrame {
    pub pwm: PwmFrame,
    pub write: Option<FrequencyWrite>,
    /// Source of the active registers; None denotes the initial configuration.
    pub active_write_tick: Option<Tick>,
    /// Active timer frequency, even when protection masks the gates.
    pub actual_hz: f64,
    pub shadow_hz: f64,
    pub dead_time: Tick,
    pub pre_turn_on: Option<PreTurnOn>,
}

pub struct LlcPfm {
    config: LlcConfig,
    pwm: Pwm,
    last_write_tick: Option<Tick>,
    last_hz: f64,
    active_write_tick: Option<Tick>,
    gate: Option<LlcGate>,
}

impl LlcPfm {
    pub fn new(c: LlcConfig) -> Result<Self> {
        if ![c.timer_hz, c.min_hz, c.max_hz, c.initial_hz]
            .into_iter()
            .all(|hz| hz.is_finite() && hz > 0.)
            || !(c.min_hz..=c.max_hz).contains(&c.initial_hz)
            || c.slew_hz_per_s.is_some_and(|r| !r.is_finite() || r <= 0.)
        {
            return Err(
                "LLC requires positive finite frequencies and slew, initial Hz in band".into(),
            );
        }
        if c.timer_hz / c.min_hz > (1_u64 << 53) as f64 {
            return Err("LLC period exceeds exact double integer range".into());
        }
        let period = c.period(c.initial_hz)?;
        let pwm = Pwm::new(PwmConfig {
            period,
            initial_compare: period / 2,
            dead_time: c.dead_time,
            latch_fault: c.latch_fault,
            ..Default::default()
        })?;
        Ok(Self {
            config: c,
            pwm,
            last_write_tick: None,
            last_hz: c.initial_hz,
            active_write_tick: None,
            gate: None,
        })
    }

    fn limit(&self, tick: Tick, requested_hz: f64) -> Result<FrequencyWrite> {
        if !requested_hz.is_finite() {
            return Err("LLC frequency command must be finite".into());
        }
        let c = self.config;
        let clamped_hz = requested_hz.clamp(c.min_hz, c.max_hz);
        let limited_hz = if let Some(rate) = c.slew_hz_per_s {
            let elapsed = tick
                .checked_sub(self.last_write_tick.unwrap_or(0))
                .ok_or("LLC write time moved backwards")?;
            let delta = rate * (elapsed as f64 / c.timer_hz);
            clamped_hz.clamp(self.last_hz - delta, self.last_hz + delta)
        } else {
            clamped_hz
        };
        Ok(FrequencyWrite {
            requested_hz,
            clamped_hz,
            limited_hz,
        })
    }

    /// Consecutive accepted ticks from zero. `None` holds the shadow registers;
    /// slew uses elapsed time between writes, starting at initial_hz at tick 0.
    /// At counter zero the previous shadow loads before this tick's write.
    pub fn step(
        &mut self,
        tick: Tick,
        command_hz: Option<f64>,
        fault: bool,
        clear_fault: bool,
    ) -> Result<LlcFrame> {
        let write = command_hz.map(|hz| self.limit(tick, hz)).transpose()?;
        let period = write
            .map(|w| self.config.period(w.limited_hz))
            .transpose()?;
        let pwm = self
            .pwm
            .step(tick, period.map(|p| p / 2), fault, period, clear_fault)?;
        if pwm.load {
            self.active_write_tick = self.last_write_tick;
        }
        if let Some(w) = write {
            self.last_write_tick = Some(tick);
            self.last_hz = w.limited_hz;
        }

        // Observe only actual rising edges. Do not schedule predicted turn-ons:
        // a fault or a period version change can cancel them inside C2.
        let gate = if pwm.high {
            Some(LlcGate::High)
        } else if pwm.low {
            Some(LlcGate::Low)
        } else {
            None
        };
        let pre_turn_on = gate
            .filter(|&g| self.gate != Some(g))
            .map(|gate| PreTurnOn {
                tick,
                version: pwm.version,
                gate,
                side: AdcSide::Left,
                dead_time_start: tick - self.config.dead_time,
            });
        self.gate = gate;
        Ok(LlcFrame {
            pwm,
            write,
            active_write_tick: self.active_write_tick,
            actual_hz: self.config.hz(pwm.period),
            shadow_hz: self.config.hz(pwm.shadow_period),
            dead_time: self.config.dead_time,
            pre_turn_on,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{LlcGate::*, *};

    fn config() -> LlcConfig {
        LlcConfig {
            timer_hz: 2_000_000.,
            min_hz: 50_000.,
            max_hz: 200_000.,
            initial_hz: 100_000.,
            slew_hz_per_s: None,
            dead_time: 2,
            latch_fault: true,
        }
    }

    #[test]
    fn v08_fixed_table_load_versions_and_left_probes() -> Result<()> {
        let mut llc = LlcPfm::new(config())?;
        let mut loads = Vec::new();
        let mut probes = Vec::new();
        for t in 0..118 {
            let command = match t {
                19 | 87 => Some(125_000.),
                20 => Some(300_000.),
                37 => Some(100_000.), // overwritten before load
                45 => Some(10_000.),
                46 => Some(120_000.),
                _ => None,
            };
            let f = llc.step(t, command, false, false)?;
            let p = f.pwm;
            assert_eq!((p.active * 2, p.shadow * 2), (p.period, p.shadow_period));
            assert_eq!(f.actual_hz, 2_000_000. / p.period as f64);
            assert!(!(p.high && p.low));
            if p.load {
                loads.push((t, f.active_write_tick, p.period, p.version));
            }
            if let Some(probe) = f.pre_turn_on {
                assert_eq!(probe.side, AdcSide::Left);
                assert_eq!((probe.tick, probe.version), (t, p.version));
                assert_eq!(probe.dead_time_start, t - 2);
                assert!(if probe.gate == High { p.high } else { p.low });
                probes.push((t, probe.gate));
            }
        }
        assert_eq!(
            loads,
            [
                (0, None, 20, 0),
                (20, Some(19), 16, 1),
                (36, Some(20), 10, 2),
                (46, Some(45), 40, 3),
                (86, Some(46), 16, 4),
                (102, Some(87), 16, 4),
            ]
        );
        assert_eq!(
            probes,
            [
                (2, High),
                (12, Low),
                (22, High),
                (30, Low),
                (38, High),
                (43, Low),
                (48, High),
                (68, Low),
                (88, High),
                (96, Low),
                (104, High),
                (112, Low),
            ]
        );
        Ok(())
    }

    #[test]
    fn write_before_at_and_after_zero() -> Result<()> {
        for (write, load) in [(19, 20), (20, 40), (21, 40)] {
            let mut llc = LlcPfm::new(config())?;
            for t in 0..=load {
                let f = llc.step(t, (t == write).then_some(125_000.), false, false)?;
                assert_eq!(f.active_write_tick, (t == load).then_some(write));
                assert_eq!(f.actual_hz, if t == load { 125_000. } else { 100_000. });
                assert_eq!(f.shadow_hz, if t >= write { 125_000. } else { 100_000. });
            }
        }
        Ok(())
    }

    #[test]
    fn rounding_stays_inside_both_frequency_limits() -> Result<()> {
        // 14 and 20 ticks would violate the limits; 17 is an exact rounding tie.
        let c = LlcConfig {
            min_hz: 101_000.,
            max_hz: 141_000.,
            initial_hz: 2_000_000. / 17.,
            ..config()
        };
        let mut llc = LlcPfm::new(c)?;
        for t in 0..=34 {
            let command = match t {
                0 => Some(150_000.),
                18 => Some(0.),
                _ => None,
            };
            let f = llc.step(t, command, false, false)?;
            assert_eq!(f.pwm.period, if (18..34).contains(&t) { 16 } else { 18 });
            for hz in [f.actual_hz, f.shadow_hz] {
                assert!((c.min_hz..=c.max_hz).contains(&hz));
            }
        }
        assert!(
            LlcPfm::new(LlcConfig {
                max_hz: 110_000.,
                initial_hz: 105_000.,
                ..c
            })
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn slew_uses_elapsed_write_time_and_accumulates_sub_count_changes() -> Result<()> {
        let mut llc = LlcPfm::new(LlcConfig {
            slew_hz_per_s: Some(2e9),
            ..config()
        })?;
        // 1000 Hz/tick. Invalid or skipped ticks must not advance the limiter.
        for t in 0..=20 {
            let target = match t {
                0..=2 | 6 => Some(300_000.),
                19 => Some(-1.),
                20 => Some(93_500.),
                _ => None,
            };
            if t == 6 {
                assert!(llc.step(t, Some(f64::NAN), false, false).is_err());
                assert!(llc.step(t + 1, Some(50_000.), false, false).is_err());
            }
            let f = llc.step(t, target, false, false)?;
            assert_eq!(f.write.map(|w| w.requested_hz), target);
            if let Some(w) = f.write {
                assert_eq!(w.clamped_hz, w.requested_hz.clamp(50_000., 200_000.));
                let expected = match t {
                    19 => 93_000.,
                    20 => 93_500.,
                    _ => 100_000. + 1000. * t as f64,
                };
                assert_eq!(w.limited_hz, expected);
            }
            assert_eq!(
                f.pwm.shadow_period,
                match t {
                    0..=5 => 20,
                    6..=18 => 18,
                    _ => 22,
                }
            );
        }
        Ok(())
    }

    #[test]
    fn fault_wins_and_release_restarts_dead_time_without_stale_turn_on() -> Result<()> {
        let mut llc = LlcPfm::new(config())?;
        let mut probes = Vec::new();
        for t in 0..=30 {
            // At 19 re-arm low. The period load at 20 must cancel low due at 21.
            let f = llc.step(
                t,
                (t == 19).then_some(125_000.),
                matches!(t, 2 | 12),
                matches!(t, 2 | 4 | 19),
            )?;
            assert_eq!(f.pwm.blocked, matches!(t, 2..=3 | 12..=18));
            assert_eq!(f.pwm.high, matches!(t, 6..=9 | 22..=27));
            assert_eq!(f.pwm.low, t == 30);
            if let Some(p) = f.pre_turn_on {
                probes.push((p.dead_time_start, t, p.gate, p.version));
            }
        }
        assert_eq!(
            probes,
            [(4, 6, High, 0), (20, 22, High, 1), (28, 30, Low, 1)]
        );
        Ok(())
    }

    #[test]
    fn zero_dead_time_and_suppressed_pulses() -> Result<()> {
        for dead_time in [0, 10] {
            let mut llc = LlcPfm::new(LlcConfig {
                dead_time,
                ..config()
            })?;
            for t in 0..=20 {
                let f = llc.step(t, None, false, false)?;
                assert_eq!(f.pwm.high || f.pwm.low, dead_time == 0);
                assert_eq!(f.pre_turn_on.is_some(), dead_time == 0 && t % 10 == 0);
            }
        }
        Ok(())
    }

    #[test]
    fn invalid_timer_range_or_slew_is_rejected() {
        for c in [
            LlcConfig {
                timer_hz: f64::INFINITY,
                ..config()
            },
            LlcConfig {
                min_hz: 0.,
                ..config()
            },
            LlcConfig {
                min_hz: 1e-20,
                ..config()
            },
            LlcConfig {
                max_hz: 90_000.,
                ..config()
            },
            LlcConfig {
                slew_hz_per_s: Some(-1.),
                ..config()
            },
            LlcConfig {
                slew_hz_per_s: Some(f64::NAN),
                ..config()
            },
        ] {
            assert!(LlcPfm::new(c).is_err());
        }
    }
}
