//! Long-window synchronous PFC. All appointments derive from an integer carrier
//! index, including the grid zero every 500 cycles. There are no diode roots
//! in this fixture. The boundary at the end of a run belongs to the next run.
mod benchmark;
use crate::pfc_plant::{CYCLES_PER_LINE, Plant, Segment, State, cycle_time};
use crate::{LinearSolver, StageSolver, StepOptions};
use anyhow::{Context, Result, ensure};
pub use benchmark::compare_backend;

pub const WINDOW: u64 = 10 * CYCLES_PER_LINE;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub tolerances: StepOptions,
    /// Bound the full trial as well as its two accepted half steps. Controlling
    /// local state error alone need not bound accumulated energy drift.
    pub max_step_s: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tolerances: StepOptions::default(),
            max_step_s: 0.5e-6,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub polarity: i8,
    pub transfer: bool,
}

/// Only complete carrier boundaries can be resumed. The private, typed snapshot
/// retains the left mode and clock; neither work vectors nor LU factors survive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Checkpoint {
    plant: Plant,
    cycle: u64,
    state: State,
    mode: Option<Mode>,
    counts: Counts,
}

impl Checkpoint {
    pub fn cold(plant: Plant) -> Result<Self> {
        plant.validate()?;
        Ok(Self {
            plant,
            cycle: 0,
            state: State::default(),
            mode: None,
            counts: Counts::default(),
        })
    }
    pub fn cycle(&self) -> u64 {
        self.cycle
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn counts(&self) -> Counts {
        self.counts
    }
    pub fn mode(&self) -> Option<Mode> {
        self.mode
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
    pub accepted: u64,
    pub rejected: u64,
    /// Atomic bridge updates (including initial drive). A simultaneous line
    /// and PWM change is one update, not two intermediate topologies.
    pub switches: u64,
    pub reversals: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub sequence: u64,
    pub cycle: u64,
    pub interval: Segment,
    pub left_mode: Option<Mode>,
    pub start: State,
    pub end: State,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Energy {
    pub input_j: f64,
    pub output_j: f64,
    pub loss_j: f64,
    pub stored_delta_j: f64,
}

impl Energy {
    pub fn imbalance_j(self) -> f64 {
        self.input_j - self.output_j - self.loss_j - self.stored_delta_j
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run {
    pub end: Checkpoint,
    /// Window totals, unlike the cumulative counters in `end`.
    pub counts: Counts,
    pub energy: Energy,
}

fn error(x: State, full: State, half: State, o: StepOptions) -> Result<f64> {
    let scaled = |a: f64, b: f64, c: f64, atol: f64| -> Result<f64> {
        let scale = atol + o.rtol * a.abs().max(c.abs());
        ensure!(
            scale.is_finite() && (b - c).is_finite(),
            "PFC: nonfinite step error"
        );
        Ok((b - c) / 3. / scale)
    };
    let i = scaled(x.current_a, full.current_a, half.current_a, o.current_atol)?;
    let v = scaled(x.bus_v, full.bus_v, half.bus_v, o.voltage_atol)?;
    Ok(i.hypot(v) / std::f64::consts::SQRT_2)
}

/// Run from a committed boundary. The sink sees only accepted intervals; on
/// failure it may have received a prefix, never a speculative step or event.
pub fn advance(
    plant: Plant,
    start: Checkpoint,
    cycles: u64,
    config: Options,
    solver: &mut impl StageSolver,
    mut sink: impl FnMut(Frame) -> Result<()>,
) -> Result<Run> {
    ensure!(plant == start.plant, "PFC: checkpoint model mismatch");
    let options = config.tolerances;
    options.validate()?;
    ensure!(
        config.max_step_s.is_finite() && config.max_step_s >= options.min_step,
        "PFC: invalid step cap"
    );
    let stop = start
        .cycle
        .checked_add(cycles)
        .context("PFC: clock overflow")?;
    let mut cp = start;
    let mut energy = Energy::default();
    for cycle in start.cycle..stop {
        let mut boundary = cycle_time(cycle);
        for gate in plant.segments(cycle) {
            ensure!(
                gate.start_s == boundary && gate.end_s > boundary,
                "PFC: unresolved appointment at cycle {cycle}"
            );
            boundary = gate.end_s;
            let mode = Mode {
                polarity: gate.polarity,
                transfer: gate.transfer,
            };
            let mut t = gate.start_s;
            let next = |t: f64, cap: f64| {
                let remaining = gate.end_s - t;
                if remaining <= cap {
                    gate.end_s
                } else {
                    t + remaining / (remaining / cap).ceil()
                }
            };
            let mut target = next(t, config.max_step_s);
            let mut retries = 0;
            while t < gate.end_s {
                let mid = t.midpoint(target);
                ensure!(
                    target - t >= options.min_step && t < mid && mid < target,
                    "PFC: minimum step at cycle {cycle}, t={t}"
                );
                let interval = Segment {
                    start_s: t,
                    end_s: target,
                    ..gate
                };
                let trial = |solver: &mut _| -> Result<_> {
                    let full = plant.step(cp.state, interval, solver)?;
                    let first = plant.step(
                        cp.state,
                        Segment {
                            end_s: mid,
                            ..interval
                        },
                        solver,
                    )?;
                    let second = plant.step(
                        first.end,
                        Segment {
                            start_s: mid,
                            ..interval
                        },
                        solver,
                    )?;
                    Ok((
                        error(cp.state, full.end, second.end, options)?,
                        first,
                        second,
                    ))
                };
                let (err, first, second) = trial(solver)
                    .with_context(|| format!("PFC: cycle {cycle}, t={t}, retries={retries}"))?;
                if err > 1. {
                    cp.counts.rejected += 1;
                    retries += 1;
                    ensure!(
                        retries <= options.max_retries,
                        "PFC: LTE retries exhausted at cycle {cycle}, t={t}, error={err}"
                    );
                    target = mid;
                    continue;
                }
                for step in [first, second] {
                    energy.input_j += step.input_j;
                    energy.output_j += step.output_j;
                    energy.loss_j += step.loss_j;
                }
                if cp.mode != Some(mode) {
                    cp.counts.switches += 1;
                    if cp.mode.is_some_and(|m| m.polarity != mode.polarity) {
                        cp.counts.reversals += 1;
                    }
                }
                cp.counts.accepted += 1;
                sink(Frame {
                    sequence: cp.counts.accepted,
                    cycle,
                    interval,
                    left_mode: cp.mode,
                    start: cp.state,
                    end: second.end,
                })?;
                cp.state = second.end;
                cp.mode = Some(mode);
                let h = target - t;
                t = target;
                target = next(t, config.max_step_s.min(2. * h));
                retries = 0;
            }
        }
        cp.cycle = cycle + 1;
        ensure!(
            boundary == cycle_time(cp.cycle),
            "PFC: incomplete cycle {cycle}"
        );
    }
    energy.stored_delta_j = plant.stored_j(cp.state) - plant.stored_j(start.state);
    ensure!(energy.imbalance_j().is_finite(), "PFC: nonfinite energy");
    let counts = Counts {
        accepted: cp.counts.accepted - start.counts.accepted,
        rejected: cp.counts.rejected - start.counts.rejected,
        switches: cp.counts.switches - start.counts.switches,
        reversals: cp.counts.reversals - start.counts.reversals,
    };
    Ok(Run {
        end: cp,
        counts,
        energy,
    })
}

/// Require three successive full mains periods with <1 µA and <1 µV
/// displacement at the same phase. A timeout is not a steady-state result.
pub fn settle(plant: Plant, max_periods: usize) -> Result<Checkpoint> {
    let mut solver = LinearSolver::default();
    let mut cp = Checkpoint::cold(plant)?;
    let mut stable = 0;
    for _ in 0..max_periods {
        let prev = cp.state;
        cp = advance(
            plant,
            cp,
            CYCLES_PER_LINE,
            Options::default(),
            &mut solver,
            |_| Ok(()),
        )?
        .end;
        if (cp.state.current_a - prev.current_a).abs() < 1e-6
            && (cp.state.bus_v - prev.bus_v).abs() < 1e-6
        {
            stable += 1;
            if stable == 3 {
                return Ok(cp);
            }
        } else {
            stable = 0;
        }
    }
    anyhow::bail!("PFC: no periodic steady state after {max_periods} line periods")
}
