//! Analytical SISO response, not a measured or switched-model sweep.
//! Frequencies are in rad/s, periods and delays in seconds.

use crate::Result;
use crate::continuous::StateSpace;
use crate::discrete::{DiscreteModel, Method};
use crate::feedthrough::solve_dense;
use std::f64::consts::{PI, TAU};

/// A timing contribution has a single owner. `InL1` records the hardware
/// setting for comparison but never multiplies the response by it again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Term {
    #[default]
    None,
    Equivalent(f64),
    InL1(f64),
}

impl Term {
    fn seconds(self) -> Option<f64> {
        match self {
            Self::None => None,
            Self::Equivalent(t) | Self::InL1(t) => Some(t),
        }
    }

    fn applied(self) -> f64 {
        match self {
            Self::Equivalent(t) => t,
            _ => 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timing {
    /// Normalized zero-order hold period. A ZOH-discretized plant already
    /// includes its input hold, so do not attach another equivalent one.
    pub hold: Term,
    /// Sample to computation completion.
    pub computation: Term,
    /// Additional wait from computation completion to the PWM load edge,
    /// not the total elapsed time from sampling.
    pub pwm_update: Term,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodePoint {
    pub omega_rad_s: f64,
    pub gain_db: f64,
    /// Model phase unwrapped from the first point, then corrected by the
    /// exact hold and delay phases. Sample the model densely enough that
    /// its phase changes by less than 180 degrees between adjacent points.
    pub phase_deg: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BodeCurve {
    pub points: Vec<BodePoint>,
    /// Model sampling period and discretization (including prewarp), if any.
    pub ts: Option<f64>,
    pub method: Option<Method>,
    /// Band starts at DC. The slowest sampler/hold sets the strict upper
    /// bound; `None` means no sampling constraint, not unlimited accuracy.
    pub upper_exclusive_rad_s: Option<f64>,
    pub timing: Timing,
}

/// Evaluate at s = jω. Supply a nonempty, strictly increasing grid, ω >= 0.
/// A pole, zero magnitude or invalid frequency fails the sweep explicitly.
pub fn continuous(model: &StateSpace, omega_rad_s: &[f64], timing: Timing) -> Result<BodeCurve> {
    model.validate()?;
    sweep(model, None, omega_rad_s, timing)
}

/// Evaluate at z = exp(jωTs), strictly below Nyquist, on the same grid
/// convention as [`continuous`]. Prewarping is already in the coefficients.
pub fn discrete(model: &DiscreteModel, omega_rad_s: &[f64], timing: Timing) -> Result<BodeCurve> {
    model.validate()?;
    sweep(
        &model.system,
        Some((model.ts, model.method)),
        omega_rad_s,
        timing,
    )
}

fn sweep(
    model: &StateSpace,
    sampling: Option<(f64, Method)>,
    grid: &[f64],
    timing: Timing,
) -> Result<BodeCurve> {
    if grid.is_empty() {
        return Err("Bode requires at least one frequency".into());
    }
    let (ts, method) = sampling.unzip();
    let hold = timing.hold.seconds();
    if hold.is_some_and(|t| !t.is_finite() || t <= 0.0) {
        return Err("Bode hold period must be finite and positive".into());
    }
    if method == Some(Method::Zoh) && matches!(timing.hold, Term::Equivalent(_)) {
        return Err("ZOH discretization already accounts for the input hold".into());
    }
    for (name, term) in [
        ("computation", timing.computation),
        ("PWM update", timing.pwm_update),
    ] {
        if term.seconds().is_some_and(|t| !t.is_finite() || t < 0.0) {
            return Err(format!("Bode {name} delay must be finite and nonnegative"));
        }
    }
    let upper_exclusive_rad_s = ts.into_iter().chain(hold).reduce(f64::max).map(|t| PI / t);
    if upper_exclusive_rad_s.is_some_and(|limit| !limit.is_finite()) {
        return Err("Bode Nyquist frequency is not representable".into());
    }
    let mut points = Vec::with_capacity(grid.len());
    let mut last_phase: Option<f64> = None;
    for (i, &omega) in grid.iter().enumerate() {
        if !omega.is_finite() || omega < 0.0 || (i > 0 && omega <= grid[i - 1]) {
            return Err(format!(
                "Bode frequency {i} ({omega} rad/s): expected finite, nonnegative, strictly increasing frequencies"
            ));
        }
        if let Some(limit) = upper_exclusive_rad_s
            && omega >= limit
        {
            return Err(format!(
                "Bode frequency {omega} rad/s must be below Nyquist ({limit} rad/s)"
            ));
        }
        let (im, re) = ts.map_or((omega, 0.0), |t| (omega * t).sin_cos());
        let (real, imag) =
            response(model, re, im).map_err(|e| format!("Bode at {omega} rad/s: {e}"))?;
        let magnitude = real.hypot(imag);
        if !magnitude.is_finite() || magnitude == 0.0 {
            return Err(format!(
                "Bode at {omega} rad/s: zero or non-finite magnitude, phase undefined"
            ));
        }
        let mut phase = imag.atan2(real);
        if let Some(last) = last_phase {
            phase += TAU * ((last - phase) / TAU).round();
        }
        last_phase = Some(phase);

        // Normalized hold: sinc(ωT/2) exp(-jωT/2), with positive sinc in band.
        let half = omega * timing.hold.applied() / 2.0;
        let sinc = if half == 0.0 { 1.0 } else { half.sin() / half };
        let gain_db = 20.0 * (magnitude.log10() + sinc.log10());
        let phase_deg = (phase
            - half
            - omega * timing.computation.applied()
            - omega * timing.pwm_update.applied())
        .to_degrees();
        if !phase_deg.is_finite() || !gain_db.is_finite() {
            return Err(format!(
                "Bode at {omega} rad/s: non-finite timing correction"
            ));
        }
        points.push(BodePoint {
            omega_rad_s: omega,
            gain_db,
            phase_deg,
        });
    }
    Ok(BodeCurve {
        points,
        ts,
        method,
        upper_exclusive_rad_s,
        timing,
    })
}

/// D + C (pI - A)^-1 B. Solve once for real and imaginary state components
/// together, with p = s or z. No explicit matrix inverse is needed.
pub(crate) fn response(model: &StateSpace, re: f64, im: f64) -> Result<(f64, f64)> {
    let n = model.b.len();
    if n == 0 {
        return Ok((model.d, 0.0));
    }
    let mut lhs = vec![vec![0.0; 2 * n]; 2 * n];
    let mut rhs = vec![vec![0.0]; 2 * n];
    for (i, row) in model.a.iter().enumerate() {
        for (j, &a) in row.iter().enumerate() {
            let entry = if i == j { re - a } else { -a };
            lhs[i][j] = entry;
            lhs[i + n][j + n] = entry;
        }
        lhs[i][i + n] = -im;
        lhs[i + n][i] = im;
        rhs[i][0] = model.b[i];
    }
    let x = solve_dense(lhs, rhs)?;
    let (mut real, mut imag) = (model.d, 0.0);
    for (i, c) in model.c.iter().enumerate() {
        real += c * x[i][0];
        imag += c * x[i + n][0];
    }
    Ok((real, imag))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discrete::discretize;

    fn first_order() -> StateSpace {
        StateSpace::from_transfer(&[1.0], &[0.001, 1.0]).unwrap()
    }

    fn close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-9, "{actual} != {expected}");
    }

    #[test]
    fn v07_continuous_and_prewarped_tustin_match_at_design_frequency() {
        let model = first_order();
        let w = 1000.0;
        let curve = continuous(&model, &[0.0, w], Timing::default()).unwrap();
        assert_eq!(curve.upper_exclusive_rad_s, None);
        close(curve.points[0].gain_db, 0.0);
        let reference = curve.points[1];
        assert!((reference.gain_db + 3.0103).abs() < 0.01);
        assert!((reference.phase_deg + 45.0).abs() < 0.1);

        let tustin = |prewarp_rad_s| {
            let d = discretize(&model, 0.001, Method::Tustin { prewarp_rad_s }).unwrap();
            let response = discrete(&d, &[w], Timing::default()).unwrap();
            assert_eq!(response.method, Some(d.method));
            assert_eq!(response.ts, Some(d.ts));
            response.points[0]
        };
        let warped = tustin(Some(w));
        close(warped.gain_db, reference.gain_db);
        close(warped.phase_deg, reference.phase_deg);
        let plain = tustin(None);
        let ratio = 2.0 * 0.5_f64.tan();
        close(plain.gain_db, -10.0 * (1.0 + ratio * ratio).log10());
        close(plain.phase_deg, -ratio.atan().to_degrees());
        assert!((plain.phase_deg - reference.phase_deg).abs() > 1.0);
    }

    #[test]
    fn zoh_matches_sampled_pole_without_a_second_hold() {
        let ts = 0.001;
        let d = discretize(&first_order(), ts, Method::Zoh).unwrap();
        let pole = (-ts / 0.001).exp();
        close(d.system.a[0][0], pole);
        // At z = j, the exact transfer is (1 - pole) / (j - pole).
        let curve = discrete(&d, &[PI / (2.0 * ts)], Timing::default()).unwrap();
        close(
            curve.points[0].gain_db,
            20.0 * ((1.0 - pole) / pole.hypot(1.0)).log10(),
        );
        close(
            curve.points[0].phase_deg,
            -1.0_f64.atan2(-pole).to_degrees(),
        );
        let duplicate = Timing {
            hold: Term::Equivalent(ts),
            ..Timing::default()
        };
        assert!(
            discrete(&d, &[1.0], duplicate)
                .unwrap_err()
                .contains("already")
        );
    }

    #[test]
    fn nyquist_is_excluded_and_the_slowest_sampler_wins() {
        let mut d = discretize(&first_order(), 0.001, Method::Zoh).unwrap();
        let limit = PI / d.ts;
        let curve = discrete(&d, &[limit.next_down()], Timing::default()).unwrap();
        assert_eq!(curve.upper_exclusive_rad_s, Some(limit));
        for omega in [limit, limit.next_up()] {
            assert!(
                discrete(&d, &[omega], Timing::default())
                    .unwrap_err()
                    .contains("Nyquist")
            );
        }
        let timing = Timing {
            hold: Term::InL1(2.0 * d.ts),
            ..Timing::default()
        };
        assert!(discrete(&d, &[limit / 2.0], timing).is_err());
        d.ts = 0.0;
        assert!(discrete(&d, &[1.0], Timing::default()).is_err());
    }

    #[test]
    fn hold_computation_and_pwm_have_independent_owners() {
        let gain = StateSpace::from_transfer(&[1.0], &[1.0]).unwrap();
        let timing = Timing {
            hold: Term::Equivalent(0.001),
            computation: Term::Equivalent(0.004),
            pwm_update: Term::Equivalent(0.0005),
        };
        let w = 500.0 * PI;
        let eval = |t| continuous(&gain, &[0.0, w], t).unwrap();
        let curve = eval(timing);
        assert_eq!(curve.timing, timing);
        close(curve.points[0].gain_db, 0.0);
        close(curve.points[0].phase_deg, 0.0);
        let half = PI / 4.0;
        close(curve.points[1].gain_db, 20.0 * (half.sin() / half).log10());
        close(curve.points[1].phase_deg, -450.0);
        let mixed = Timing {
            computation: Term::InL1(0.004),
            ..timing
        };
        close(eval(mixed).points[1].phase_deg, -90.0);
        let hardware = Timing {
            hold: Term::InL1(0.001),
            pwm_update: Term::InL1(0.0005),
            ..mixed
        };
        let curve = eval(hardware);
        close(curve.points[1].phase_deg, 0.0);
        close(curve.points[1].gain_db, 0.0);
    }

    #[test]
    fn coupled_states_include_feedthrough_and_unwrap_phase() {
        // 2 + 1/(s+1)^2 at s = j is 2 - j/2.
        let system = StateSpace::from_transfer(&[2.0, 4.0, 3.0], &[1.0, 2.0, 1.0]).unwrap();
        let point = continuous(&system, &[1.0], Timing::default())
            .unwrap()
            .points[0];
        close(point.gain_db, 10.0 * 4.25_f64.log10());
        close(point.phase_deg, -0.25_f64.atan().to_degrees());
        let third = StateSpace::from_transfer(&[1.0], &[1.0, 3.0, 3.0, 1.0]).unwrap();
        let curve = continuous(&third, &[1.0, 2.0, 10.0], Timing::default()).unwrap();
        for p in curve.points {
            close(p.phase_deg, -3.0 * p.omega_rad_s.atan().to_degrees());
        }
    }

    #[test]
    fn invalid_grids_poles_zeros_and_bad_timing_are_not_plotted() {
        let eval = |grid: &[f64], timing| continuous(&first_order(), grid, timing);
        for grid in [
            &[][..],
            &[-1.0],
            &[f64::NAN],
            &[f64::INFINITY],
            &[1.0, 1.0],
            &[2.0, 1.0],
        ] {
            assert!(eval(grid, Timing::default()).is_err());
        }
        for timing in [
            Timing {
                hold: Term::Equivalent(0.0),
                ..Timing::default()
            },
            Timing {
                hold: Term::Equivalent(f64::from_bits(1)),
                ..Timing::default()
            },
            Timing {
                computation: Term::InL1(-0.1),
                ..Timing::default()
            },
            Timing {
                pwm_update: Term::Equivalent(f64::NAN),
                ..Timing::default()
            },
            Timing {
                pwm_update: Term::Equivalent(f64::MAX),
                ..Timing::default()
            },
        ] {
            assert!(eval(&[2.0], timing).is_err());
        }
        let integrator = StateSpace::from_transfer(&[1.0], &[1.0, 0.0]).unwrap();
        let zero = StateSpace::from_transfer(&[1.0, 0.0], &[1.0, 1.0]).unwrap();
        for model in [integrator, zero] {
            assert!(
                continuous(&model, &[0.0], Timing::default())
                    .unwrap_err()
                    .contains("0 rad/s")
            );
        }
    }
}
