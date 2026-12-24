//! Continuous SISO models. Trial states belong to the integrator: evaluation
//! never advances time, commits state or calls a discrete controller.

use crate::Result;

/// Output, state derivative and instantaneous input-to-output gain.
#[derive(Clone, Debug, PartialEq)]
pub struct Stage {
    pub y: f64,
    pub dx: Vec<f64>,
    pub d: f64,
}

impl Stage {
    fn checked(y: f64, dx: Vec<f64>, d: f64) -> Result<Self> {
        if !y.is_finite() || dx.iter().any(|v| !v.is_finite()) {
            return Err("Non-finite continuous stage output or derivative".into());
        }
        Ok(Self { y, dx, d })
    }
}

/// `dx = A x + B u`, `y = C x + D u`. Empty A, B and C represent a static gain.
#[derive(Clone, Debug, PartialEq)]
pub struct StateSpace {
    pub a: Vec<Vec<f64>>,
    pub b: Vec<f64>,
    pub c: Vec<f64>,
    pub d: f64,
}

impl StateSpace {
    pub fn validate(&self) -> Result<()> {
        let n = self.a.len();
        if self.b.len() != n || self.c.len() != n || self.a.iter().any(|row| row.len() != n) {
            return Err("SISO state space requires square A and matching B, C".into());
        }
        if !self.d.is_finite()
            || self
                .a
                .iter()
                .flatten()
                .chain(&self.b)
                .chain(&self.c)
                .any(|v| !v.is_finite())
        {
            return Err("State-space coefficients must be finite".into());
        }
        Ok(())
    }

    /// Proper rational transfer function in descending powers of s. Realize
    /// in controllable companion form (B = e₁), without cancelling any poles.
    pub fn from_transfer(numerator: &[f64], denominator: &[f64]) -> Result<Self> {
        if numerator.is_empty()
            || denominator.is_empty()
            || denominator[0] == 0.0
            || numerator.iter().chain(denominator).any(|v| !v.is_finite())
        {
            return Err(
                "Transfer requires finite nonempty polynomials and a nonzero leading denominator"
                    .into(),
            );
        }
        let start = numerator
            .iter()
            .position(|&v| v != 0.0)
            .unwrap_or(numerator.len());
        let numerator = &numerator[start..];
        if numerator.len() > denominator.len() {
            return Err("Improper transfer requires input derivatives".into());
        }
        let n = denominator.len() - 1;
        let normalize = |v: f64| -> Result<f64> {
            let scaled = v / denominator[0];
            if !scaled.is_finite() || (v != 0.0 && scaled == 0.0) {
                return Err("Transfer normalization outside numerical range".into());
            }
            Ok(scaled)
        };
        let mut padded = vec![0.0; n + 1];
        padded[denominator.len() - numerator.len()..].copy_from_slice(numerator);
        let d = normalize(padded[0])?;
        let mut a = vec![vec![0.0; n]; n];
        let mut b = vec![0.0; n];
        let mut c = Vec::with_capacity(n);
        if n > 0 {
            b[0] = 1.0;
            for j in 0..n {
                a[0][j] = -normalize(denominator[j + 1])?;
                // The strictly proper remainder is N(s) - D * Q(s).
                c.push(normalize(padded[j + 1])? + d * a[0][j]);
            }
            for (i, row) in a.iter_mut().enumerate().skip(1) {
                row[i - 1] = 1.0;
            }
        }
        let model = Self { a, b, c, d };
        model.validate()?;
        Ok(model)
    }

    /// Evaluate only the supplied trial. Even for D = 0, the derivative may
    /// depend on the current input.
    pub fn stage(&self, t: f64, x: &[f64], u: f64) -> Result<Stage> {
        self.validate()?;
        if x.len() != self.a.len()
            || !t.is_finite()
            || !u.is_finite()
            || x.iter().any(|v| !v.is_finite())
        {
            return Err(
                "State-space stage requires matching state dimension and finite t, x, u".into(),
            );
        }
        let dot = |row: &[f64]| row.iter().zip(x).map(|(a, v)| a * v).sum::<f64>();
        let y = dot(&self.c) + self.d * u;
        let dx = self
            .a
            .iter()
            .zip(&self.b)
            .map(|(row, b)| dot(row) + b * u)
            .collect();
        Stage::checked(y, dx, self.d)
    }
}

/// Ideal, fixed-input Buck with resistive load, in V, H, F, Ω and Hz.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuckCcm {
    pub vin: f64,
    pub l: f64,
    pub c: f64,
    pub r: f64,
    pub switching_hz: f64,
}

/// Steady operating point; valley includes the ideal triangular current ripple.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuckPoint {
    pub duty: f64,
    pub current_a: f64,
    pub voltage_v: f64,
    pub valley_current_a: f64,
    plant: BuckCcm,
}

impl BuckCcm {
    fn validate(&self, duty: f64) -> Result<()> {
        if [self.vin, self.l, self.c, self.r, self.switching_hz]
            .into_iter()
            .any(|p| !p.is_finite() || p <= 0.0)
        {
            return Err(
                "Buck requires finite positive Vin, L, C, R and switching frequency".into(),
            );
        }
        if !(duty > 0.0 && duty < 1.0) {
            return Err("Buck CCM requires unsaturated duty strictly between 0 and 1".into());
        }
        Ok(())
    }

    // Removing the average slope from the on-slope leaves (1 - duty) Vin / L.
    // This gives the triangular ripple about the slowly varying average.
    fn valley(&self, current_a: f64, duty: f64) -> Result<f64> {
        let ripple = duty * self.vin * (1.0 - duty) / self.l / self.switching_hz;
        if !current_a.is_finite() || !ripple.is_finite() || ripple == 0.0 {
            return Err("Buck current or ripple is outside numerical range".into());
        }
        let valley = current_a - 0.5 * ripple;
        // Avoid accepting boundary conduction due to roundoff in the subtraction.
        if valley <= 4.0 * f64::EPSILON * current_a.abs() {
            return Err("Buck at CCM boundary or in DCM: no positive valley margin".into());
        }
        Ok(valley)
    }

    /// A zero valley is boundary conduction, not a valid CCM linearization point.
    pub fn operating_point(&self, duty: f64) -> Result<BuckPoint> {
        self.validate(duty)?;
        let voltage_v = duty * self.vin;
        let current_a = voltage_v / self.r;
        let valley_current_a = self.valley(current_a, duty)?;
        Ok(BuckPoint {
            duty,
            current_a,
            voltage_v,
            valley_current_a,
            plant: *self,
        })
    }

    /// Recheck before reusing a linearization. The caller supplies external
    /// limiter status and changes of bias not visible in the plant parameters.
    pub fn check_applicability(
        &self,
        point: &BuckPoint,
        limited: bool,
        operating_point_changed: bool,
    ) -> Result<()> {
        if limited {
            return Err("Buck linearization invalid while duty is limited".into());
        }
        if operating_point_changed
            || point.plant != *self
            || *point != self.operating_point(point.duty)?
        {
            return Err("Buck operating point changed; linearize again".into());
        }
        Ok(())
    }

    /// Absolute averaged state `[i_L, v_o]` and held duty. The valley check
    /// assumes slow variation over one switching cycle; actual switching data
    /// indicating DCM override this estimate during fast transients.
    pub fn stage(&self, t: f64, x: &[f64], duty: f64) -> Result<Stage> {
        self.validate(duty)?;
        let &[i, v] = x else {
            return Err("Buck state must be [inductor current, output voltage]".into());
        };
        if !t.is_finite() || !v.is_finite() || v < 0.0 {
            return Err("Buck CCM requires finite t and finite nonnegative output voltage".into());
        }
        self.valley(i, duty)?;
        let di = (duty * self.vin - v) / self.l;
        let dv = (i - v / self.r) / self.c;
        Stage::checked(v, vec![di, dv], 0.0)
    }

    /// Duty perturbation to output voltage perturbation with state `[δi_L, δv_o]`.
    pub fn small_signal(&self, duty: f64) -> Result<StateSpace> {
        self.operating_point(duty)?;
        let model = StateSpace {
            a: vec![
                vec![0.0, -1.0 / self.l],
                vec![1.0 / self.c, -1.0 / self.c / self.r],
            ],
            b: vec![self.vin / self.l, 0.0],
            c: vec![0.0, 1.0],
            d: 0.0,
        };
        model.validate()?;
        Ok(model)
    }

    /// Same perturbation transfer in descending powers: Vin/(LC s² + (L/R)s + 1).
    pub fn transfer(&self, duty: f64) -> Result<([f64; 1], [f64; 3])> {
        self.operating_point(duty)?;
        let denominator = [self.l * self.c, self.l / self.r, 1.0];
        if denominator.iter().any(|a| !a.is_finite() || *a <= 0.0) {
            return Err("Buck transfer coefficients outside numerical range".into());
        }
        Ok(([self.vin], denominator))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() <= 1e-12 * expected.abs().max(1.0),
            "{actual} != {expected}"
        );
    }

    #[test]
    fn v07_first_order_pole_and_frequency_response() {
        let model = StateSpace::from_transfer(&[1.0], &[0.001, 1.0]).unwrap();
        let pole = model.a[0][0];
        close(pole, -1000.0);
        assert_eq!(model.d, 0.0);
        // For one state, G(jw) = C B / (jw - A).
        let w = 1000.0;
        let gain = model.c[0] * model.b[0] / pole.hypot(w);
        assert!((20.0 * gain.log10() + 3.0103).abs() < 0.01);
        assert!((-w.atan2(-pole).to_degrees() + 45.0).abs() < 0.1);
        let stage = model.stage(0.0, &[0.001], 1.0).unwrap();
        close(stage.y, 1.0);
        close(stage.dx[0], 0.0);
    }

    #[test]
    fn equal_degree_transfer_preserves_feedthrough_on_every_trial() {
        // (4s² + 10s + 16)/(2s² + 6s + 4) = 2 + (-s + 4)/(s² + 3s + 2).
        let model = StateSpace::from_transfer(&[4.0, 10.0, 16.0], &[2.0, 6.0, 4.0]).unwrap();
        let x = [1.0, 3.0];
        let first = model.stage(0.1, &x, 5.0).unwrap();
        assert_eq!(
            first,
            Stage {
                y: 21.0,
                dx: vec![-4.0, 1.0],
                d: 2.0
            }
        );
        assert_eq!(model.stage(0.1, &x, 0.0).unwrap().y, 11.0);
        assert_eq!(model.stage(0.1, &x, 5.0).unwrap(), first);
    }

    #[test]
    fn static_and_zero_transfers_need_no_fictitious_state_or_delay() {
        let gain = StateSpace::from_transfer(&[0.0, 3.0], &[-2.0]).unwrap();
        assert_eq!(
            gain.stage(0.0, &[], 4.0).unwrap(),
            Stage {
                y: -6.0,
                dx: vec![],
                d: -1.5
            }
        );
        let zero = StateSpace::from_transfer(&[0.0], &[1.0]).unwrap();
        assert_eq!(zero.stage(0.0, &[], 5.0).unwrap().y, 0.0);
    }

    #[test]
    fn rejects_bad_dimensions_coefficients_and_nonfinite_trials() {
        for (num, den) in [
            (&[][..], &[1.0][..]),
            (&[1.0], &[]),
            (&[1.0], &[0.0, 1.0]),
            (&[1.0, 0.0], &[1.0]),
            (&[f64::NAN], &[1.0]),
            (&[1.0], &[f64::INFINITY]),
            (&[f64::MAX], &[0.1]),
            (&[f64::MIN_POSITIVE], &[f64::MAX]),
            (&[1.0], &[f64::MAX, f64::MIN_POSITIVE]),
        ] {
            assert!(StateSpace::from_transfer(num, den).is_err());
        }
        let mut model = StateSpace::from_transfer(&[1.0], &[1.0, 2.0]).unwrap();
        assert!(model.stage(0.0, &[], 0.0).is_err());
        assert!(model.stage(f64::NAN, &[0.0], 0.0).is_err());
        assert!(model.stage(0.0, &[f64::MAX], 0.0).is_err());
        assert!(model.stage(0.0, &[0.0], f64::INFINITY).is_err());
        model.a[0].clear();
        assert!(model.stage(0.0, &[0.0], 0.0).is_err());
    }

    const BUCK: BuckCcm = BuckCcm {
        vin: 24.0,
        l: 100e-6,
        c: 220e-6,
        r: 12.0,
        switching_hz: 100e3,
    };

    #[test]
    fn buck_equilibrium_and_small_signal_match_absolute_equations() {
        let point = BUCK.operating_point(0.5).unwrap();
        close(point.current_a, 1.0);
        close(point.voltage_v, 12.0);
        close(point.valley_current_a, 0.7);
        let eq = BUCK
            .stage(0.0, &[point.current_a, point.voltage_v], point.duty)
            .unwrap();
        assert_eq!(eq.dx, [0.0, 0.0]);
        let absolute = BUCK.stage(0.0, &[1.125, 11.75], 0.51).unwrap();
        let linear = BUCK
            .small_signal(0.5)
            .unwrap()
            .stage(0.0, &[0.125, -0.25], 0.01)
            .unwrap();
        close(linear.y, absolute.y - eq.y);
        close(linear.dx[0], absolute.dx[0]);
        close(linear.dx[1], absolute.dx[1]);
        assert_eq!(linear.d, 0.0);
        let (num, den) = BUCK.transfer(0.5).unwrap();
        assert_eq!(num, [24.0]);
        close(den[0], 2.2e-8);
        close(den[1], 1.0 / 120000.0);
        close(den[2], 1.0);
    }

    #[test]
    fn buck_rejects_boundary_dcm_clipping_and_stale_linearization() {
        for r in [40.0, 48.0] {
            let light_load = BuckCcm { r, ..BUCK };
            assert!(light_load.operating_point(0.5).unwrap_err().contains("DCM"));
            assert!(light_load.stage(0.0, &[12.0 / r, 12.0], 0.5).is_err());
            assert!(light_load.small_signal(0.5).is_err());
            assert!(light_load.transfer(0.5).is_err());
        }
        let point = BUCK.operating_point(0.5).unwrap();
        BUCK.check_applicability(&point, false, false).unwrap();
        assert!(BUCK.check_applicability(&point, true, false).is_err());
        assert!(BUCK.check_applicability(&point, false, true).is_err());
        let changed = BuckCcm { r: 6.0, ..BUCK };
        assert!(changed.check_applicability(&point, false, false).is_err());
        for duty in [0.0, 1.0, -0.1, f64::NAN] {
            assert!(BUCK.operating_point(duty).is_err());
            assert!(BUCK.stage(0.0, &[1.0, 12.0], duty).is_err());
        }
        assert!(BUCK.stage(0.0, &[0.0, 12.0], 0.5).is_err());
        assert!(BUCK.stage(0.0, &[1.0], 0.5).is_err());
        assert!(BuckCcm { l: 0.0, ..BUCK }.operating_point(0.5).is_err());
        assert!(
            BuckCcm {
                switching_hz: f64::NAN,
                ..BUCK
            }
            .operating_point(0.5)
            .is_err()
        );
    }
}
