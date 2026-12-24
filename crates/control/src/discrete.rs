//! SISO design and fixed-rate execution. Time is in seconds, angular frequency
//! in rad/s. Sampling and actuator delays are not part of these coefficients.

use crate::Result;
use crate::continuous::StateSpace;
use crate::feedthrough::solve_dense;
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    Zoh,
    Tustin { prewarp_rad_s: Option<f64> },
}

impl Method {
    // Return h = 1/k for the bilinear substitution, or None for a hold.
    fn half_step(self, ts: f64) -> Result<Option<f64>> {
        if !ts.is_finite() || ts <= 0. {
            return Err("Sampling period must be finite and positive (s)".into());
        }
        let Self::Tustin { prewarp_rad_s } = self else {
            return Ok(None);
        };
        let mut h = 0.5 * ts;
        if let Some(w) = prewarp_rad_s {
            if !w.is_finite() || w <= 0. || w >= PI / ts {
                return Err("Prewarp must satisfy 0 < omega < pi/Ts (rad/s)".into());
            }
            let x = w * h;
            if x != 0. {
                h *= x.tan() / x;
            }
        }
        if !h.is_finite() || h == 0. {
            return Err("Unrepresentable Tustin half-step".into());
        }
        Ok(Some(h))
    }
}

/// Parallel PI, with the integral contribution (not integrated error) as `x[0]`.
/// Even Ki = 0 keeps this state, so an initial bias can be restored exactly.
pub fn pi(kp: f64, ki: f64) -> Result<StateSpace> {
    let model = StateSpace {
        a: vec![vec![0.]],
        b: vec![ki],
        c: vec![1.],
        d: kp,
    };
    model.validate()?;
    Ok(model)
}

/// Parallel PI plus Kd * w * s/(s+w). State order: integral contribution,
/// low-pass filtered error. The derivative has finite high-frequency gain Kd*w.
pub fn filtered_pid(kp: f64, ki: f64, kd: f64, filter_rad_s: f64) -> Result<StateSpace> {
    let w = filter_rad_s;
    if !w.is_finite() || w <= 0. {
        return Err("PID filter pole frequency must be finite and positive (rad/s)".into());
    }
    let model = StateSpace {
        a: vec![vec![0., 0.], vec![0., -w]],
        b: vec![ki, w],
        c: vec![1., -kd * w],
        d: kp + kd * w,
    };
    model.validate()?;
    Ok(model)
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiscreteModel {
    /// `x[n+1] = A x[n] + B u[n]`, `y[n] = C x[n] + D u[n]`.
    pub system: StateSpace,
    /// Sampling period (s).
    pub ts: f64,
    pub method: Method,
}

pub fn discretize(model: &StateSpace, ts: f64, method: Method) -> Result<DiscreteModel> {
    model.validate()?;
    let system = match method.half_step(ts)? {
        None => zoh(model, ts)?,
        Some(h) => tustin(model, h)?,
    };
    system.validate()?;
    Ok(DiscreteModel { system, ts, method })
}

fn identity(n: usize) -> Vec<Vec<f64>> {
    let mut rows = vec![vec![0.; n]; n];
    for (i, row) in rows.iter_mut().enumerate() {
        row[i] = 1.;
    }
    rows
}

fn product(a: &[Vec<f64>], b: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let mut rows = vec![vec![0.; b.len()]; a.len()];
    for (out, row) in rows.iter_mut().zip(a) {
        for (v, rhs) in row.iter().zip(b) {
            for (sum, w) in out.iter_mut().zip(rhs) {
                *sum = v.mul_add(*w, *sum);
            }
        }
    }
    rows
}

// Scaling and squaring for M = [ F G ; 0 0 ]. M^j has top row blocks
// F^j and F^(j-1)G, so input units need not affect the scaling. Using F²
// avoids overscaling undamped oscillators in companion coordinates too.
fn augmented_exp(mut m: Vec<Vec<f64>>) -> Result<Vec<Vec<f64>>> {
    let n = m.len() - 1;
    let mut norm2: f64 = 0.;
    for row in product(&m, &m).iter().take(n) {
        let sum = row[..n].iter().map(|x| x.abs()).sum::<f64>();
        if !sum.is_finite() {
            return Err("ZOH matrix exponential exceeds numeric range".into());
        }
        norm2 = norm2.max(sum);
    }
    let mut squares = 0;
    while norm2 > 1. {
        norm2 *= 0.25;
        squares += 1;
    }
    let scale = 0.5_f64.powi(squares);
    for v in m.iter_mut().flatten() {
        *v *= scale;
    }
    // Degree-20 Taylor polynomial in Horner form. After scaling ||F²||∞ <= 1,
    // so the first omitted term is bounded by (||F||∞ + ||G||∞) / 21!.
    let mut result = identity(m.len());
    for k in (1..=20).rev() {
        result = product(&m, &result);
        for (i, row) in result.iter_mut().enumerate() {
            for v in &mut *row {
                *v /= f64::from(k);
            }
            row[i] += 1.;
        }
    }
    for _ in 0..squares {
        result = product(&result, &result);
    }
    Ok(result)
}

fn zoh(model: &StateSpace, ts: f64) -> Result<StateSpace> {
    // exp(Ts [ A B ; 0 0 ]) = [ Ad Bd ; 0 1 ], including singular A.
    let n = model.a.len();
    let mut augmented = vec![vec![0.; n + 1]; n + 1];
    for (i, row) in model.a.iter().enumerate() {
        for (v, a) in augmented[i].iter_mut().zip(row) {
            *v = ts * a;
        }
        augmented[i][n] = ts * model.b[i];
    }
    let mut a = augmented_exp(augmented)?;
    a.truncate(n);
    let b = a.iter_mut().map(|row| row.remove(n)).collect();
    Ok(StateSpace {
        a,
        b,
        c: model.c.clone(),
        d: model.d,
    })
}

fn tustin(model: &StateSpace, h: f64) -> Result<StateSpace> {
    // P = (I-hA)^-1. Solve [P, hPB] together, then form Ad = 2P-I,
    // Bd = 2hPB, Cd = CP and Dd = D + hCPB (including current input).
    let n = model.a.len();
    let mut lhs = identity(n);
    let mut rhs = identity(n);
    for i in 0..n {
        for (v, a) in lhs[i].iter_mut().zip(&model.a[i]) {
            *v -= h * a;
        }
        rhs[i].push(h * model.b[i]);
    }
    let mut a = solve_dense(lhs, rhs).map_err(|e| format!("Tustin I-hA: {e}"))?;
    let mut b = Vec::with_capacity(n);
    let mut c = vec![0.; n];
    let mut d = model.d;
    for (i, row) in a.iter_mut().enumerate() {
        let half_b = row.remove(n);
        d += model.c[i] * half_b;
        b.push(2. * half_b);
        for (cj, p) in c.iter_mut().zip(&mut *row) {
            *cj += model.c[i] * *p;
            *p *= 2.;
        }
        row[i] -= 1.;
    }
    Ok(StateSpace { a, b, c, d })
}

impl DiscreteModel {
    pub fn validate(&self) -> Result<()> {
        self.method.half_step(self.ts)?;
        self.system.validate()
    }

    /// Start an independent run with explicit discrete states, retained for reset.
    /// For Tustin the states are in the transformed realization, not continuous x.
    pub fn block(&self, initial_state: &[f64]) -> Result<DiscreteBlock> {
        self.validate()?;
        if initial_state.len() != self.system.a.len()
            || initial_state.iter().any(|x| !x.is_finite())
        {
            return Err("Expected one finite initial value per discrete state".into());
        }
        Ok(DiscreteBlock {
            model: self.clone(),
            initial_state: initial_state.to_vec(),
            state: initial_state.to_vec(),
            next: vec![0.; initial_state.len()],
        })
    }
}

#[derive(Clone, Debug)]
pub struct DiscreteBlock {
    model: DiscreteModel,
    initial_state: Vec<f64>,
    state: Vec<f64>,
    next: Vec<f64>,
}

impl DiscreteBlock {
    pub fn model(&self) -> &DiscreteModel {
        &self.model
    }

    pub fn initial_state(&self) -> &[f64] {
        &self.initial_state
    }

    pub fn state(&self) -> &[f64] {
        &self.state
    }

    pub(crate) fn state_mut(&mut self) -> &mut [f64] {
        &mut self.state
    }

    pub fn reset(&mut self) {
        self.state.copy_from_slice(&self.initial_state);
    }

    /// Evaluate the current sample without committing any state.
    pub fn output(&self, input: f64) -> Result<f64> {
        let s = &self.model.system;
        let y = dot(&s.c, &self.state) + s.d * input;
        if !input.is_finite() || !y.is_finite() {
            return Err("Non-finite discrete input or output".into());
        }
        Ok(y)
    }

    /// Emit `y[n]` from `x[n]`, then atomically commit `x[n+1]` on an accepted sample.
    pub fn step(&mut self, input: f64) -> Result<f64> {
        let y = self.output(input)?;
        let s = &self.model.system;
        for ((next, row), b) in self.next.iter_mut().zip(&s.a).zip(&s.b) {
            *next = dot(row, &self.state) + b * input;
            if !next.is_finite() {
                return Err("Non-finite discrete next state".into());
            }
        }
        std::mem::swap(&mut self.state, &mut self.next);
        Ok(y)
    }
}

fn dot(row: &[f64], x: &[f64]) -> f64 {
    row.iter().zip(x).map(|(a, b)| a * b).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TUSTIN: Method = Method::Tustin {
        prewarp_rad_s: None,
    };

    fn close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 2e-13 * expected.abs().max(1.),
            "{actual} != {expected}"
        );
    }

    #[test]
    fn v07_zoh_pole_and_unit_step() -> Result<()> {
        let plant = StateSpace::from_transfer(&[1.], &[0.001, 1.])?;
        let ts = 1e-4;
        let sampled = discretize(&plant, ts, Method::Zoh)?;
        let pole = (-ts / 0.001).exp();
        close(sampled.system.a[0][0], pole);
        close(sampled.system.b[0] * sampled.system.c[0], 1. - pole);
        let mut run = sampled.block(&[0.])?;
        for i in 0..30 {
            close(run.step(1.)?, 1. - pole.powi(i));
        }
        Ok(())
    }

    #[test]
    fn singular_double_integrator_and_current_input_feedthrough() -> Result<()> {
        let plant = StateSpace {
            a: vec![vec![0., 1.], vec![0., 0.]],
            b: vec![0., 1.],
            c: vec![2., -3.],
            d: 4.,
        };
        for method in [Method::Zoh, TUSTIN] {
            let s = discretize(&plant, 0.5, method)?.system;
            assert_eq!(s.a, [[1., 0.5], [0., 1.]]);
            assert_eq!(s.b, [0.125, 0.5]);
            if method == Method::Zoh {
                assert_eq!(s.c, plant.c);
                assert_eq!(s.d, plant.d);
            } else {
                assert_eq!(s.c, [2., -2.5]);
                assert_eq!(s.d, 3.375);
            }
        }
        Ok(())
    }

    #[test]
    fn zoh_pole_is_independent_of_input_scaling() -> Result<()> {
        let mut plant = StateSpace::from_transfer(&[1.], &[1., 1.])?;
        plant.b[0] = 1e40;
        let s = discretize(&plant, 1., Method::Zoh)?.system;
        close(s.a[0][0], (-1_f64).exp());
        close(s.b[0] / plant.b[0], 1. - (-1_f64).exp());
        Ok(())
    }

    #[test]
    fn scaled_zoh_oscillator_in_companion_coordinates() -> Result<()> {
        let w = 1e6;
        let plant = StateSpace::from_transfer(&[w * w], &[1., 0., w * w])?;
        let angle: f64 = 7.5;
        let s = discretize(&plant, angle / w, Method::Zoh)?.system;
        close(s.a[0][0], angle.cos());
        close(s.a[1][1], angle.cos());
        close(s.a[0][1] / w, -angle.sin());
        close(s.a[1][0] * w, angle.sin());
        close(s.b[0] * w, angle.sin());
        close(s.b[1] * w * w, 1. - angle.cos());
        Ok(())
    }

    #[test]
    fn tustin_matches_bilinear_coefficients_and_preserves_config() -> Result<()> {
        let plant = StateSpace::from_transfer(&[1.], &[0.001, 1.])?;
        let ts = 0.001;
        let w = 1000.;
        for prewarp_rad_s in [None, Some(w)] {
            let method = Method::Tustin { prewarp_rad_s };
            let sampled = discretize(&plant, ts, method)?;
            let k = if prewarp_rad_s.is_some() {
                w / (w * ts / 2.).tan()
            } else {
                2. / ts
            };
            let s = &sampled.system;
            close(s.a[0][0], (k - w) / (k + w));
            close(s.d, w / (k + w));
            close(s.c[0] * s.b[0] - s.a[0][0] * s.d, s.d);
            let block = sampled.block(&[0.])?;
            assert_eq!(block.model().method, method);
            assert_eq!(block.model().ts, ts);
        }
        Ok(())
    }

    #[test]
    fn pi_and_filtered_pid_keep_integrator_first() -> Result<()> {
        let mut run = discretize(&pi(2., 3.)?, 0.25, TUSTIN)?.block(&[1.])?;
        close(run.output(2.)?, 5.75);
        assert_eq!(run.state(), &[1.]);
        close(run.step(2.)?, 5.75);
        close(run.step(0.)?, 2.5);
        run.reset();
        assert_eq!(run.initial_state(), &[1.]);
        assert_eq!(run.state(), run.initial_state());

        let pid = filtered_pid(2., 3., 0.5, 10.)?;
        let mut run = discretize(&pid, 0.1, Method::Zoh)?.block(&[1., 0.])?;
        for i in 0..8 {
            let t = f64::from(i);
            close(run.state()[0], 1. + 0.3 * t);
            close(run.state()[1], 1. - (-t).exp());
            close(run.step(1.)?, 3. + 0.3 * t + 5. * (-t).exp());
        }
        Ok(())
    }

    #[test]
    fn zero_order_and_invalid_model_or_method() -> Result<()> {
        let gain = StateSpace::from_transfer(&[-2.], &[1.])?;
        for method in [Method::Zoh, TUSTIN] {
            assert_eq!(discretize(&gain, 0.1, method)?.block(&[])?.step(3.)?, -6.);
            for ts in [0., -1., f64::INFINITY, f64::NAN] {
                assert!(discretize(&gain, ts, method).is_err());
            }
            let mut invalid = gain.clone();
            invalid.c.push(0.);
            assert!(discretize(&invalid, 1., method).is_err());
        }
        for w in [0., -1., PI, 4., f64::INFINITY, f64::NAN] {
            let m = Method::Tustin {
                prewarp_rad_s: Some(w),
            };
            assert!(discretize(&gain, 1., m).is_err());
        }
        for w in [0., -1., f64::INFINITY, f64::NAN] {
            assert!(filtered_pid(1., 1., 1., w).is_err());
        }
        assert!(filtered_pid(1., 1., f64::MAX, 2.).is_err());
        assert!(pi(f64::NAN, 1.).is_err());
        let unstable = StateSpace::from_transfer(&[1.], &[1., -2.])?;
        assert!(
            discretize(&unstable, 1., TUSTIN)
                .unwrap_err()
                .contains("singular")
        );
        assert!(discretize(&unstable, 500., Method::Zoh).is_err());
        Ok(())
    }

    #[test]
    fn invalid_initialization_or_tick_does_not_advance_state() -> Result<()> {
        let mut sampled = discretize(&pi(0., 2.)?, 1., Method::Zoh)?;
        assert!(sampled.block(&[]).is_err());
        assert!(sampled.block(&[f64::NAN]).is_err());
        let mut run = sampled.block(&[3.])?;
        sampled.ts = 0.;
        assert!(sampled.block(&[3.]).is_err());
        assert!(run.step(f64::NAN).is_err());
        assert!(run.step(f64::MAX).is_err());
        assert_eq!(run.state(), &[3.]);
        assert_eq!(run.step(-1.)?, 3.);
        assert_eq!(run.state(), &[1.]);
        Ok(())
    }
}
