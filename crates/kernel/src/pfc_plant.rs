//! 图腾柱 PFC。以下为 N4 固定门极基线；[`DrivenPlant`] 单独消费实际四路电平。
//! Open-loop, synchronous totem-pole PFC. The slow leg selects the bottom
//! rail on the positive half-line and the top rail on the negative one.
//! The fast leg selects the same rail to charge L, the opposite to transfer.
//! Both legs are complementary with ideal commutation (no dead time or diode
//! clamp); the two conducting switches and winding have a lumped series R.
//!
//! Eliminating the two bridge midpoints gives, with q = 0 or ±1:
//! L di/dt = v_line - R i - q v,  C dv/dt = q i - v / R_load.
//! The AC current is signed even at a leg change. There is no state reset.

use crate::{FactorKey, Matrix, Method, StageSolver, positive};
use anyhow::{Result, ensure};
use std::f64::consts::{SQRT_2, TAU};

mod driven;
pub use driven::{CycleResult, DrivenPlant, GateSegment};

pub const SWITCH_HZ: f64 = 50_000.;
pub const LINE_HZ: f64 = 50.;
pub const CYCLES_PER_LINE: u64 = (SWITCH_HZ / LINE_HZ) as u64;
const HALF_LINE: u64 = CYCLES_PER_LINE / 2;
const OMEGA: f64 = TAU * LINE_HZ;
const LINE_PEAK: f64 = SQRT_2 * 230.;
const L: f64 = 1e-3;
const C: f64 = 680e-6;
const R: f64 = 0.35;
const NOMINAL_LOAD: f64 = 160.;
const BUS_TARGET: f64 = 400.;
const MIN_PULSE_S: f64 = 50e-9;
const GAMMA: f64 = 2. - SQRT_2;
const BETA: f64 = 1. / (GAMMA * (2. - GAMMA));

/// Use integer appointments on both sides of a cycle boundary, not t += T.
pub fn cycle_time(cycle: u64) -> f64 {
    cycle as f64 / SWITCH_HZ
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plant {
    /// Changing the resistive load does not retune the reference gates.
    pub load_ohm: f64,
}

impl Default for Plant {
    fn default() -> Self {
        Self {
            load_ohm: NOMINAL_LOAD,
        }
    }
}

/// Default is de-energized: the numerical cold start has no inrush limiter.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct State {
    pub current_a: f64,
    pub bus_v: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub start_s: f64,
    pub end_s: f64,
    pub polarity: i8,
    pub transfer: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub end: State,
    pub input_j: f64,
    pub output_j: f64,
    pub loss_j: f64,
}

// Only the fixed gate schedule uses an averaged design point. For target
// i = I sin(theta), solve (Vpk I - R I²)/2 = P for the low-current root.
// Include the 2ω bus ripple: y = v² satisfies
// C/2 y' + y/R_nom = P (1 - cos 2θ) - (ω L I²/2) sin 2θ.
// Finally use the inductor voltage balance to command the transfer fraction.
fn transfer_fraction(cycle: u64) -> f64 {
    let theta = TAU * ((cycle % HALF_LINE) as f64 + 0.5) / CYCLES_PER_LINE as f64;
    let (s, c) = theta.sin_cos();
    let g = 1. / NOMINAL_LOAD;
    let p = BUS_TARGET * BUS_TARGET * g;
    let peak = 4. * p / (LINE_PEAK + (LINE_PEAK * LINE_PEAK - 8. * R * p).sqrt());
    let k = OMEGA * C;
    let ripple = OMEGA * L * peak * peak / 2.;
    let denom = g * g + k * k;
    let cos_coeff = (k * ripple - g * p) / denom;
    let sin_coeff = -(g * ripple + k * p) / denom;
    let v = (BUS_TARGET * BUS_TARGET + cos_coeff * (c * c - s * s) + sin_coeff * 2. * s * c).sqrt();
    let fraction = ((LINE_PEAK - R * peak) * s - OMEGA * L * peak * c) / v;
    let min = MIN_PULSE_S * SWITCH_HZ;
    fraction.clamp(min, 1. - min)
}

impl Plant {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            positive(self.load_ohm) && self.load_ohm.recip().is_finite(),
            "PFC: invalid load"
        );
        Ok(())
    }

    pub fn line_v(&self, time_s: f64) -> f64 {
        LINE_PEAK * (OMEGA * time_s).sin()
    }

    pub fn stored_j(&self, state: State) -> f64 {
        (L * state.current_a.powi(2) + C * state.bus_v.powi(2)) / 2.
    }

    /// Center-aligned transfer pulse; polarity changes on the exact PWM
    /// appointment even if sin(ωt) has roundoff at the zero crossing.
    /// At unresolvable absolute times the collapsed intervals are rejected
    /// by `step` rather than wrapping the next appointment back to t = 0.
    pub fn segments(&self, cycle: u64) -> Vec<Segment> {
        let start = cycle_time(cycle);
        let end = cycle_time(cycle.saturating_add(1));
        let wing = 0.5 * (1. - transfer_fraction(cycle)) / SWITCH_HZ;
        let polarity = if cycle % CYCLES_PER_LINE < HALF_LINE {
            1
        } else {
            -1
        };
        let segment = |start_s, end_s, transfer| Segment {
            start_s,
            end_s,
            polarity,
            transfer,
        };
        vec![
            segment(start, start + wing, false),
            segment(start + wing, end - wing, true),
            segment(end - wing, end, false),
        ]
    }

    /// One TR-BDF2 step strictly within a fixed gate mode. A caller can
    /// subdivide the interval without resampling the PWM reference.
    pub fn step(&self, state: State, seg: Segment, solver: &mut impl StageSolver) -> Result<Step> {
        self.validate()?;
        let h = seg.end_s - seg.start_s;
        let mid = seg.start_s + GAMMA * h;
        ensure!(
            positive(h)
                && seg.start_s >= 0.
                && seg.start_s < mid
                && mid < seg.end_s
                && matches!(seg.polarity, -1 | 1),
            "PFC: invalid gate segment"
        );
        ensure!(
            state.current_a.is_finite() && state.bus_v.is_finite(),
            "PFC: invalid state"
        );
        let q = if seg.transfer {
            f64::from(seg.polarity)
        } else {
            0.
        };
        let g = self.load_ohm.recip();
        let ah = GAMMA * h / 2.;
        let a = Matrix::from([[L + ah * R, ah * q], [-ah * q, C + ah * g]]);
        let key = FactorKey {
            layout: 0x5046_4301, // PFC, signed i_L then v_C
            mode: (u64::from(seg.polarity > 0) << 1) | u64::from(seg.transfer),
            coefficients: self.load_ohm.to_bits(),
            method: Method::TrBdf2,
            step: h,
        };
        let mut solve = |rhs: [f64; 2]| -> Result<State> {
            let x = solver.solve_stage(&a, &rhs, key)?;
            ensure!(
                x.len() == 2 && x[0].is_finite() && x[1].is_finite(),
                "PFC: invalid stage solution"
            );
            Ok(State {
                current_a: x[0],
                bus_v: x[1],
            })
        };
        let (u0, um, u1) = (
            self.line_v(seg.start_s),
            self.line_v(mid),
            self.line_v(seg.end_s),
        );
        let (i, v) = (state.current_a, state.bus_v);
        let stage = solve([
            L * i + ah * (u0 + um - R * i - q * v),
            C * v + ah * (q * i - g * v),
        ])?;
        let end = solve([
            L * (i + BETA * (stage.current_a - i)) + ah * u1,
            C * (v + BETA * (stage.bus_v - v)),
        ])?;

        // Integrate the quadratic through power samples at 0, γ, 1. Keep
        // loss independent of stored energy so a balance defect is visible.
        let integrate = |p0: f64, pm: f64, p1: f64| {
            let w0 = 0.5 - 1. / (6. * GAMMA);
            let w1 = 0.5 - 1. / (6. * (1. - GAMMA));
            h * (w0 * p0 + (1. - w0 - w1) * pm + w1 * p1)
        };
        let input_j = integrate(u0 * i, um * stage.current_a, u1 * end.current_a);
        let output_j = g * integrate(v * v, stage.bus_v.powi(2), end.bus_v.powi(2));
        let loss_j = R * integrate(i * i, stage.current_a.powi(2), end.current_a.powi(2));
        ensure!(
            input_j.is_finite() && output_j.is_finite() && loss_j.is_finite(),
            "PFC: non-finite energy"
        );
        Ok(Step {
            end,
            input_j,
            output_j,
            loss_j,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LinearSolver;

    #[test]
    fn fixed_gates_cover_exact_appointments() {
        let plant = Plant::default();
        let perturbed = Plant { load_ohm: 180. };
        let mut last = 0.;
        for cycle in 0..=CYCLES_PER_LINE {
            let gates = plant.segments(cycle);
            assert_eq!(gates, perturbed.segments(cycle));
            assert_eq!(gates.len(), 3);
            let polarity = if (500..1000).contains(&cycle) { -1 } else { 1 };
            for (j, segment) in gates.iter().enumerate() {
                assert_eq!(segment.start_s, last);
                assert!(segment.end_s > segment.start_s);
                assert_eq!(segment.transfer, j == 1);
                assert_eq!(segment.polarity, polarity);
                last = segment.end_s;
            }
            assert_eq!(last, cycle_time(cycle + 1));
        }
    }

    #[test]
    fn bridge_reverses_both_couplings_but_not_the_bus() -> Result<()> {
        let plant = Plant::default();
        let mut solver = LinearSolver::default();
        let run = |cycle, i, solver: &mut LinearSolver| {
            plant.step(
                State {
                    current_a: i,
                    bus_v: 400.,
                },
                plant.segments(cycle)[1],
                solver,
            )
        };
        let pos = run(250, 6., &mut solver)?;
        let neg = run(750, -6., &mut solver)?;
        assert!(pos.end.current_a < 6. && pos.end.bus_v > 400.);
        assert!((pos.end.current_a + neg.end.current_a).abs() < 1e-11);
        assert!((pos.end.bus_v - neg.end.bus_v).abs() < 1e-11);
        assert!((pos.input_j - neg.input_j).abs() < 1e-13);
        assert_eq!(solver.stats().requests, 4);
        assert_eq!(solver.stats().factorizations, 2);
        let reverse = run(250, -1., &mut solver)?;
        assert!(reverse.input_j < 0. && reverse.output_j > 0. && reverse.loss_j > 0.);
        assert!(reverse.end.current_a < -1. && reverse.end.bus_v < 400.);
        Ok(())
    }

    #[test]
    fn charge_mode_converges_to_independent_rl_and_rc_solutions() -> Result<()> {
        let plant = Plant::default();
        let mut solver = LinearSolver::default();
        let initial = State {
            current_a: 1.,
            bus_v: 390.,
        };
        let gate = plant.segments(100)[0];
        let h = gate.end_s - gate.start_s;
        let particular = |t: f64| {
            let (s, c) = (OMEGA * t).sin_cos();
            LINE_PEAK * (R * s - OMEGA * L * c) / (R * R + (OMEGA * L).powi(2))
        };
        let expected_i = particular(gate.end_s)
            + (initial.current_a - particular(gate.start_s)) * (-R * h / L).exp();
        let expected_v = initial.bus_v * (-h / (plant.load_ohm * C)).exp();
        let whole = plant.step(initial, gate, &mut solver)?;
        let mid = gate.start_s + h / 2.;
        let first = plant.step(initial, Segment { end_s: mid, ..gate }, &mut solver)?;
        let second = plant.step(
            first.end,
            Segment {
                start_s: mid,
                ..gate
            },
            &mut solver,
        )?;
        let e1 = (whole.end.current_a - expected_i).abs();
        let e2 = (second.end.current_a - expected_i).abs();
        assert!((3.9..4.1).contains(&(e1 / e2)), "{e1}, {e2}");
        assert!((whole.end.bus_v - expected_v).abs() < 1e-10);
        let expected_output = C * (initial.bus_v.powi(2) - expected_v.powi(2)) / 2.;
        assert!((whole.output_j - expected_output).abs() < 1e-12);
        Ok(())
    }

    #[test]
    fn zero_state_settles_without_feedback_or_resets() -> Result<()> {
        let plant = Plant::default();
        let mut solver = LinearSolver::default();
        let mut start = State::default();
        for cycle in 0..7 * CYCLES_PER_LINE {
            for gate in plant.segments(cycle) {
                start = plant.step(start, gate, &mut solver)?.end;
            }
        }
        // Run the eighth line period twice from the same state. Check the
        // independent energy defect decreases at second order on refinement.
        let mut defects = [0.; 2];
        for (refine, defect) in defects.iter_mut().enumerate() {
            let mut state = start;
            let (mut input, mut output, mut loss) = (0., 0., 0.);
            for cycle in 7 * CYCLES_PER_LINE..8 * CYCLES_PER_LINE {
                for gate in plant.segments(cycle) {
                    let mid = (gate.start_s + gate.end_s) / 2.;
                    let halves = [
                        Segment { end_s: mid, ..gate },
                        Segment {
                            start_s: mid,
                            ..gate
                        },
                    ];
                    let steps = if refine == 0 {
                        std::slice::from_ref(&gate)
                    } else {
                        &halves
                    };
                    for &seg in steps {
                        let step = plant.step(state, seg, &mut solver)?;
                        input += step.input_j;
                        output += step.output_j;
                        loss += step.loss_j;
                        state = step.end;
                    }
                }
            }
            if refine == 0 {
                assert!((state.current_a - start.current_a).abs() < 1e-6);
                assert!((state.bus_v - start.bus_v).abs() < 1e-6);
            }
            assert!((state.bus_v - BUS_TARGET).abs() < 1.);
            assert!((output - 20.).abs() < 0.01 && (0.12..0.15).contains(&loss));
            *defect = input - output - loss - (plant.stored_j(state) - plant.stored_j(start));
        }
        assert!(defects[1].abs() < 3e-4, "{defects:?} J");
        assert!(
            (3.9..4.1).contains(&(defects[0] / defects[1])),
            "{defects:?} J"
        );
        Ok(())
    }

    #[test]
    fn invalid_load_and_segment_fail_before_solving() {
        let plant = Plant::default();
        let gate = plant.segments(0)[0];
        let mut solver = LinearSolver::default();
        for load_ohm in [0., -1., f64::NAN, f64::INFINITY] {
            assert!(
                Plant { load_ohm }
                    .step(State::default(), gate, &mut solver)
                    .is_err()
            );
        }
        for bad in [
            Segment {
                end_s: gate.start_s,
                ..gate
            },
            Segment {
                polarity: 0,
                ..gate
            },
        ] {
            assert!(plant.step(State::default(), bad, &mut solver).is_err());
        }
        let exhausted = plant.segments(u64::MAX);
        assert_eq!(exhausted[2].end_s, cycle_time(u64::MAX));
        assert!(
            plant
                .step(State::default(), exhausted[0], &mut solver)
                .is_err()
        );
        assert_eq!(solver.stats().requests, 0);
    }
}
