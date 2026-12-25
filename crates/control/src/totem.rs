//! Single-phase totem-pole PFC. The caller supplies an already loaded boost
//! command and an independent trip level at each accepted carrier boundary.
//! Inputs hold for one period; these segments are not an asynchronous trip model.

use crate::{Result, Tick};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TotemConfig {
    pub period_ns: Tick,
    pub dead_time_ns: Tick,
}

impl Default for TotemConfig {
    fn default() -> Self {
        Self {
            period_ns: 20_000,
            dead_time_ns: 200,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Polarity {
    Positive,
    Negative,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TotemInput {
    pub start_ns: Tick,
    pub polarity: Polarity,
    /// Already limited to [0, 1], before dead time. The boost interval rounds
    /// to the nearest ns (ties up). Boost and line use the lower devices for
    /// positive polarity, the upper devices for negative polarity.
    pub boost_duty: f64,
    pub enabled: bool,
    pub fault: bool,
}

/// Actual gate levels throughout the absolute interval [start_ns, end_ns).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct GateSegment {
    pub start_ns: Tick,
    pub end_ns: Tick,
    pub fast_high: bool,
    pub fast_low: bool,
    pub line_high: bool,
    pub line_low: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TotemFrame {
    pub input: TotemInput,
    /// Sampled polarity changed, including while the gates were blocked.
    pub zero_crossing: bool,
    /// Disabled or tripped, not a normal commutation blanking interval.
    pub blocked: bool,
    /// Falling edge of the independent trip, even if still disabled.
    pub fault_cleared: bool,
    pub segments: Vec<GateSegment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    Off,
    High,
    Low,
}

#[derive(Debug, Clone)]
pub struct TotemPole {
    config: TotemConfig,
    previous: Option<TotemInput>,
    /// Uninterrupted fast-leg request and its earliest allowed turn-on.
    fast: Option<(Gate, Tick)>,
}

impl TotemPole {
    pub fn new(config: TotemConfig) -> Result<Self> {
        if config.period_ns > 1 << 53 || config.dead_time_ns >= config.period_ns {
            return Err("totem-pole requires dead time < period <= 2^53 ns".into());
        }
        Ok(Self {
            config,
            previous: None,
            fast: None,
        })
    }

    pub fn reset(&mut self) {
        self.previous = None;
        self.fast = None;
    }

    /// Accept any first start tick, then consecutive periods only. Invalid input
    /// consumes no time. A trip cancels pending edges; release is non-latching.
    pub fn step(&mut self, input: TotemInput) -> Result<TotemFrame> {
        use Gate::{High, Low, Off};
        let TotemConfig {
            period_ns,
            dead_time_ns,
        } = self.config;
        if self
            .previous
            .is_some_and(|p| p.start_ns + period_ns != input.start_ns)
        {
            return Err("totem-pole periods must be consecutive".into());
        }
        let end_ns = input
            .start_ns
            .checked_add(period_ns)
            .ok_or("totem-pole tick overflow")?;
        if !(0.0..=1.0).contains(&input.boost_duty) {
            return Err("boost duty must be in [0, 1]".into());
        }

        let zero_crossing = self.previous.is_some_and(|p| p.polarity != input.polarity);
        let fault_cleared = self.previous.is_some_and(|p| p.fault && !input.fault);
        let blocked = input.fault || !input.enabled;
        let mut segments = Vec::with_capacity(4);
        let mut cursor = input.start_ns;
        let mut emit = |end_ns, fast, line| {
            if cursor < end_ns {
                segments.push(GateSegment {
                    start_ns: cursor,
                    end_ns,
                    fast_high: fast == High,
                    fast_low: fast == Low,
                    line_high: line == High,
                    line_low: line == Low,
                });
                cursor = end_ns;
            }
        };

        if blocked {
            self.fast = None;
            emit(end_ns, Off, Off);
        } else {
            // On start, recovery or line commutation, blank BOTH legs even
            // when the new boost switch was the old synchronous rectifier.
            if self.fast.is_none() || zero_crossing {
                self.fast = None;
                emit(input.start_ns + dead_time_ns, Off, Off);
            }
            let (boost, rectifier) = match input.polarity {
                Polarity::Positive => (Low, High),
                Polarity::Negative => (High, Low),
            };
            let line = boost;
            let compare = input.start_ns + (input.boost_duty * period_ns as f64).round() as Tick;
            for (start, stop, target) in [
                (input.start_ns, compare, boost),
                (compare, end_ns, rectifier),
            ] {
                if start == stop {
                    continue;
                }
                // Do not retrigger a continuous request at counter zero. A
                // short tail can finish its delay in the next period, unless
                // superseded. No representable interval extends past Tick::MAX.
                let ready = match self.fast {
                    Some((gate, ready)) if gate == target => ready,
                    _ => start.saturating_add(dead_time_ns),
                };
                self.fast = Some((target, ready));
                if ready < stop {
                    emit(ready, Off, line);
                    emit(stop, target, line);
                }
            }
            emit(end_ns, Off, line);
        }
        self.previous = Some(input);
        Ok(TotemFrame {
            input,
            zero_crossing,
            blocked,
            fault_cleared,
            segments,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Gate::*, Polarity::*, *};

    const SHORT: TotemConfig = TotemConfig {
        period_ns: 8,
        dead_time_ns: 2,
    };

    fn command(start_ns: Tick, polarity: Polarity, boost_duty: f64) -> TotemInput {
        TotemInput {
            start_ns,
            polarity,
            boost_duty,
            enabled: true,
            fault: false,
        }
    }

    fn leg(high: bool, low: bool) -> Gate {
        match (high, low) {
            (true, true) => panic!("shoot-through"),
            (true, false) => High,
            (false, true) => Low,
            (false, false) => Off,
        }
    }

    fn trace(frame: &TotemFrame) -> Vec<(Tick, Tick, Gate, Gate)> {
        frame
            .segments
            .iter()
            .map(|s| {
                (
                    s.start_ns,
                    s.end_ns,
                    leg(s.fast_high, s.fast_low),
                    leg(s.line_high, s.line_low),
                )
            })
            .collect()
    }

    #[test]
    fn absolute_gate_table_and_line_commutation() -> Result<()> {
        let mut pwm = TotemPole::new(TotemConfig::default())?;
        let first = pwm.step(command(37, Positive, 0.25))?;
        assert!(!first.zero_crossing);
        assert_eq!(
            trace(&first),
            [
                (37, 237, Off, Off),
                (237, 5037, Low, Low),
                (5037, 5237, Off, Low),
                (5237, 20_037, High, Low),
            ]
        );
        let next = pwm.step(command(20_037, Positive, 0.5))?;
        assert_eq!(
            trace(&next),
            [
                (20_037, 20_237, Off, Low),
                (20_237, 30_037, Low, Low),
                (30_037, 30_237, Off, Low),
                (30_237, 40_037, High, Low),
            ]
        );
        let reversed = pwm.step(command(40_037, Negative, 0.25))?;
        assert!(reversed.zero_crossing && !reversed.blocked);
        assert_eq!(
            trace(&reversed),
            [
                (40_037, 40_237, Off, Off),
                (40_237, 45_037, High, High),
                (45_037, 45_237, Off, High),
                (45_237, 60_037, Low, High),
            ]
        );
        Ok(())
    }

    #[test]
    fn pending_turn_on_survives_only_a_continuous_request() -> Result<()> {
        let mut pwm = TotemPole::new(SHORT)?;
        assert_eq!(
            trace(&pwm.step(command(0, Positive, 0.875))?),
            [(0, 2, Off, Off), (2, 7, Low, Low), (7, 8, Off, Low),]
        );
        let mut replay = pwm.clone();
        assert_eq!(
            trace(&pwm.step(command(8, Positive, 0.0))?),
            [(8, 9, Off, Low), (9, 16, High, Low),]
        );
        assert_eq!(
            trace(&pwm.step(command(16, Positive, 0.0))?),
            [(16, 24, High, Low)]
        );
        assert_eq!(
            trace(&replay.step(command(8, Positive, 1.0))?),
            [(8, 10, Off, Low), (10, 16, Low, Low),]
        );
        Ok(())
    }

    #[test]
    fn fault_at_turn_on_cancels_pending_and_rearms_from_off() -> Result<()> {
        let mut pwm = TotemPole::new(SHORT)?;
        pwm.step(command(0, Positive, 0.75))?; // High due at t=8.
        let trip = pwm.step(TotemInput {
            fault: true,
            ..command(8, Positive, 0.0)
        })?;
        assert!(trip.blocked && !trip.fault_cleared);
        assert_eq!(trace(&trip), [(8, 16, Off, Off)]);
        let recovery = pwm.step(command(16, Positive, 0.0))?;
        assert!(recovery.fault_cleared && !recovery.blocked);
        assert_eq!(trace(&recovery), [(16, 18, Off, Off), (18, 24, High, Low)]);
        let disabled = pwm.step(TotemInput {
            enabled: false,
            ..command(24, Negative, 1.0)
        })?;
        assert!(disabled.blocked && disabled.zero_crossing && !disabled.fault_cleared);
        assert_eq!(trace(&disabled), [(24, 32, Off, Off)]);
        let resumed = pwm.step(command(32, Negative, 1.0))?;
        assert!(!resumed.zero_crossing);
        assert_eq!(trace(&resumed), [(32, 34, Off, Off), (34, 40, High, High)]);
        Ok(())
    }

    #[test]
    fn clearing_fault_while_disabled_does_not_arm_either_leg() -> Result<()> {
        let mut pwm = TotemPole::new(SHORT)?;
        let trip = TotemInput {
            fault: true,
            enabled: false,
            ..command(0, Positive, 0.5)
        };
        assert_eq!(trace(&pwm.step(trip)?), [(0, 8, Off, Off)]);
        let clear = pwm.step(TotemInput {
            start_ns: 8,
            fault: false,
            ..trip
        })?;
        assert!(clear.fault_cleared && clear.blocked);
        assert_eq!(trace(&clear), [(8, 16, Off, Off)]);
        // A 1.5 ns request rounds to 2 ns, fully consumed by dead time.
        let enabled = pwm.step(command(16, Positive, 0.1875))?;
        assert_eq!(
            trace(&enabled),
            [(16, 18, Off, Off), (18, 20, Off, Low), (20, 24, High, Low)]
        );
        Ok(())
    }

    #[test]
    fn interlock_and_coverage_across_short_pulses_and_extremes() -> Result<()> {
        for dead_time_ns in [0, 1, 2, 7] {
            let mut pwm = TotemPole::new(TotemConfig {
                dead_time_ns,
                ..SHORT
            })?;
            let mut last_on = [(Off, 0); 2];
            let mut cursor = 0;
            for polarity in [Positive, Negative, Positive] {
                for count in 0..=8 {
                    let frame = pwm.step(command(cursor, polarity, count as f64 / 8.))?;
                    for (start, stop, fast, line) in trace(&frame) {
                        assert_eq!(start, cursor);
                        assert!(stop > start);
                        for ((previous, end), gate) in last_on.iter_mut().zip([fast, line]) {
                            if gate != Off {
                                if gate != *previous {
                                    assert!(start - *end >= dead_time_ns);
                                }
                                (*previous, *end) = (gate, stop);
                            }
                        }
                        cursor = stop;
                    }
                    assert_eq!(cursor, frame.input.start_ns + 8);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn invalid_calls_do_not_advance_and_reset_discards_history() -> Result<()> {
        for period_ns in [0, 2, (1 << 53) + 1] {
            assert!(TotemPole::new(TotemConfig { period_ns, ..SHORT }).is_err());
        }
        let mut pwm = TotemPole::new(SHORT)?;
        let initial = pwm.step(command(0, Positive, 0.5))?;
        let mut snapshot = pwm.clone();
        for duty in [f64::NAN, f64::INFINITY, -0.1, 1.1] {
            assert!(pwm.step(command(8, Negative, duty)).is_err());
        }
        for tick in [0, 7, 9] {
            assert!(pwm.step(command(tick, Negative, 0.5)).is_err());
        }
        let valid = TotemInput {
            fault: true,
            ..command(8, Negative, 0.5)
        };
        assert_eq!(pwm.step(valid)?, snapshot.step(valid)?);
        pwm.reset();
        assert_eq!(pwm.step(initial.input)?, initial);
        pwm.reset();
        assert!(pwm.step(command(Tick::MAX - 7, Positive, 0.875)).is_err());
        let last = pwm.step(command(Tick::MAX - 8, Positive, 0.875))?;
        assert_eq!(
            trace(&last).last(),
            Some(&(Tick::MAX - 1, Tick::MAX, Off, Low))
        );
        Ok(())
    }
}
