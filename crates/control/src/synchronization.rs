//! Fixed-rate resonant control and single-phase grid synchronization. Call
//! `step` once per accepted sample; a rejected sample advances no state.

use crate::Result;
use serde::Serialize;
use std::f64::consts::{FRAC_PI_2, PI, SQRT_2, TAU};

// Second-order generalized integrator (SOGI):
//   alpha' = w [k (u - alpha) - beta], beta' = w alpha.
// At resonance alpha = A sin(theta), beta = -A cos(theta). Both blocks use
// trapezoidal integration prewarped at w, with h = w / k_tustin.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Tuning {
    h: f64,
    kh: f64,
    denominator: f64,
}

impl Tuning {
    fn new(sample_hz: f64, center_hz: f64, k: f64) -> Result<Self> {
        let angle = PI * (center_hz / sample_hz);
        if !(sample_hz.is_finite() && sample_hz > 0. && angle > 0. && angle < FRAC_PI_2) {
            return Err("Resonance requires 0 < center < sample rate / 2 (Hz)".into());
        }
        let h = angle.tan();
        let kh = k * h;
        let denominator = 1. + kh + h * h;
        if !denominator.is_finite() || denominator <= 1. + h * h {
            return Err("Resonant bandwidth must be positive and representable".into());
        }
        Ok(Self { h, kh, denominator })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Quadrature {
    previous: f64,
    alpha: f64,
    beta: f64,
}

impl Quadrature {
    fn next(self, u: f64, tuning: Tuning) -> Result<Self> {
        let Tuning { h, kh, denominator } = tuning;
        // Solve the two implicit equations together, not as cascaded delays.
        let sum = (2. * (self.alpha - h * self.beta) + kh * (u + self.previous)) / denominator;
        let alpha = sum - self.alpha;
        let beta = self.beta + h * sum;
        if ![u, alpha, beta].into_iter().all(f64::is_finite) {
            return Err("Non-finite resonator input or state".into());
        }
        Ok(Self {
            previous: u,
            alpha,
            beta,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PrConfig {
    pub sample_hz: f64,
    pub center_hz: f64,
    /// Half bandwidth parameter wb/(2 pi), not the full -3 dB width.
    pub bandwidth_hz: f64,
    pub kp: f64,
    pub kr: f64,
}

impl Default for PrConfig {
    fn default() -> Self {
        Self {
            sample_hz: 50_000.,
            center_hz: 50.,
            bandwidth_hz: 5.,
            kp: 1.,
            kr: 10.,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PrOutput {
    pub resonant: f64,
    pub output: f64,
}

/// `Kp + 2 Kr wb s / (s² + 2 wb s + w0²)`, without an actuator limiter.
#[derive(Debug, Clone, PartialEq)]
pub struct PrController {
    config: PrConfig,
    tuning: Tuning,
    state: Quadrature,
}

impl PrController {
    pub fn new(config: PrConfig) -> Result<Self> {
        if !config.kp.is_finite() || !config.kr.is_finite() {
            return Err("PR gains must be finite".into());
        }
        let k = 2. * (config.bandwidth_hz / config.center_hz);
        let tuning = Tuning::new(config.sample_hz, config.center_hz, k)?;
        Ok(Self {
            config,
            tuning,
            state: Quadrature::default(),
        })
    }

    pub fn config(&self) -> PrConfig {
        self.config
    }

    /// Clear both integrators and the prior input (zero prehistory).
    pub fn reset(&mut self) {
        self.state = Quadrature::default();
    }

    pub fn step(&mut self, error: f64) -> Result<PrOutput> {
        let state = self.state.next(error, self.tuning)?;
        let resonant = self.config.kr * state.alpha;
        let output = self.config.kp * error + resonant;
        if !output.is_finite() {
            return Err("Non-finite PR output".into());
        }
        self.state = state;
        Ok(PrOutput { resonant, output })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PllConfig {
    pub sample_hz: f64,
    pub nominal_hz: f64,
    pub min_hz: f64,
    pub max_hz: f64,
    /// Natural frequency of the PI phase loop, damping 1/sqrt(2). Must not
    /// exceed half the lower tracking limit to separate loop and carrier.
    pub loop_hz: f64,
    pub min_peak_v: f64,
    pub max_phase_error_rad: f64,
    /// Maximum |sample - alpha| as a fraction of the estimated peak.
    pub max_residual_pu: f64,
    /// Uninterrupted qualification time before allowing phase use.
    pub lock_time_s: f64,
}

impl Default for PllConfig {
    fn default() -> Self {
        Self {
            sample_hz: 50_000.,
            nominal_hz: 50.,
            min_hz: 40.,
            max_hz: 65.,
            loop_hz: 10.,
            min_peak_v: 80.,
            max_phase_error_rad: 0.05,
            max_residual_pu: 0.15,
            lock_time_s: 0.020,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PllOutput {
    /// Sine phase in `[0, 2 pi)` for this voltage sample. Diagnostic only while unlocked.
    pub phase_rad: f64,
    pub frequency_hz: f64,
    pub peak_v: f64,
    /// Wrapped SOGI angle minus oscillator angle; zero when the detector is disabled.
    pub phase_error_rad: f64,
    pub locked: bool,
}

/// Adaptive SOGI-PLL. A failed amplitude, residual, phase or frequency check
/// revokes lock immediately. The loop keeps tracking during reacquisition;
/// below `min_peak_v` it clears the PI correction and coasts at nominal Hz.
#[derive(Debug, Clone, PartialEq)]
pub struct SinglePhasePll {
    config: PllConfig,
    lock_samples: u32,
    qualified: u32,
    state: Quadrature,
    phase_rad: f64,
    frequency_hz: f64,
    integral_hz: f64,
}

impl SinglePhasePll {
    pub fn new(c: PllConfig) -> Result<Self> {
        let lock_samples = (c.lock_time_s * c.sample_hz).ceil();
        if ![
            c.nominal_hz,
            c.min_hz,
            c.max_hz,
            c.loop_hz,
            c.min_peak_v,
            c.max_phase_error_rad,
            c.max_residual_pu,
        ]
        .into_iter()
        .all(|v| v.is_finite() && v > 0.)
            || c.min_hz >= c.nominal_hz
            || c.nominal_hz >= c.max_hz
            || c.loop_hz > c.min_hz / 2.
            || c.max_phase_error_rad >= FRAC_PI_2
            || c.max_residual_pu >= 1.
            || !(1.0..=f64::from(u32::MAX)).contains(&lock_samples)
        {
            return Err("Invalid PLL frequency band, loop tuning or lock criteria".into());
        }
        Tuning::new(c.sample_hz, c.min_hz, SQRT_2)?;
        Tuning::new(c.sample_hz, c.max_hz, SQRT_2)?;
        Ok(Self {
            config: c,
            lock_samples: lock_samples as u32,
            qualified: 0,
            state: Quadrature::default(),
            phase_rad: 0.,
            frequency_hz: c.nominal_hz,
            integral_hz: c.nominal_hz,
        })
    }

    pub fn config(&self) -> PllConfig {
        self.config
    }

    /// Cold start: zero SOGI, zero phase, nominal frequency, no prior lock.
    pub fn reset(&mut self) {
        self.state = Quadrature::default();
        self.qualified = 0;
        self.phase_rad = 0.;
        self.frequency_hz = self.config.nominal_hz;
        self.integral_hz = self.config.nominal_hz;
    }

    pub fn step(&mut self, voltage_v: f64) -> Result<PllOutput> {
        let c = self.config;
        let tuning = Tuning::new(c.sample_hz, self.frequency_hz, SQRT_2)?;
        let state = self.state.next(voltage_v, tuning)?;
        let peak_v = state.alpha.hypot(state.beta);
        let phase_rad = self.phase_rad;
        let present = peak_v >= c.min_peak_v;
        let phase_error_rad = if present {
            (state.alpha.atan2(-state.beta) - phase_rad + PI).rem_euclid(TAU) - PI
        } else {
            0.
        };
        // Frequency-domain PI (Hz): Kp = sqrt(2) fn, Ki = 2 pi fn².
        // Clamp both the integral and final command to the tracking band.
        let trial = if present {
            self.integral_hz + TAU * (c.loop_hz / c.sample_hz) * c.loop_hz * phase_error_rad
        } else {
            c.nominal_hz
        };
        let integral_hz = trial.clamp(c.min_hz, c.max_hz);
        let command = integral_hz + SQRT_2 * c.loop_hz * phase_error_rad;
        let frequency_hz = command.clamp(c.min_hz, c.max_hz);
        let next_phase = (phase_rad + TAU * (frequency_hz / c.sample_hz)).rem_euclid(TAU);
        let residual = (voltage_v - state.alpha).abs();
        if ![peak_v, trial, command, next_phase, residual]
            .into_iter()
            .all(f64::is_finite)
        {
            return Err("Non-finite PLL estimate".into());
        }
        let good = present
            && command > c.min_hz
            && command < c.max_hz
            && phase_error_rad.abs() <= c.max_phase_error_rad
            && residual <= c.max_residual_pu * peak_v;
        self.qualified = if good {
            self.qualified.saturating_add(1)
        } else {
            0
        };
        self.state = state;
        self.integral_hz = integral_hz;
        self.frequency_hz = frequency_hz;
        self.phase_rad = next_phase;
        Ok(PllOutput {
            phase_rad,
            frequency_hz,
            peak_v,
            phase_error_rad,
            locked: self.qualified >= self.lock_samples,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_matches_prewarped_complex_gain_on_and_off_resonance() -> Result<()> {
        let c = PrConfig {
            sample_hz: 1000.,
            ..PrConfig::default()
        };
        let mut pr = PrController::new(c)?;
        for hz in [30., 50., 80.] {
            pr.reset();
            let (mut real, mut imag) = (0., 0.);
            for n in 0..2000 {
                let theta = TAU * hz * f64::from(n) / c.sample_hz;
                let y = pr.step(theta.sin())?.output;
                if n >= 1000 {
                    real += y * theta.sin() / 500.;
                    imag += y * theta.cos() / 500.;
                }
            }
            // Evaluate the independent continuous transfer at the warped frequency.
            let ratio = (PI * hz / c.sample_hz).tan() / (PI * c.center_hz / c.sample_hz).tan();
            let x = 1. - ratio * ratio;
            let y = 2. * c.bandwidth_hz * ratio / c.center_hz;
            let scale = c.kr * y / (x * x + y * y);
            assert!((real - c.kp - scale * y).abs() < 1e-10, "{hz} Hz: {real}");
            assert!((imag - scale * x).abs() < 1e-10, "{hz} Hz: {imag}");
        }
        Ok(())
    }

    #[test]
    fn pll_tracks_current_sample_phase_peak_and_frequency() -> Result<()> {
        for (sample_hz, hz, initial) in
            [(50_000., 50., 0.), (50_000., 47., -1.2), (2_000., 60., 2.7)]
        {
            let c = PllConfig {
                sample_hz,
                ..PllConfig::default()
            };
            let mut pll = SinglePhasePll::new(c)?;
            let mut first_lock = None;
            for n in 0..sample_hz as u32 / 2 {
                let t = f64::from(n) / sample_hz;
                let theta = TAU * hz * t + initial;
                let y = pll.step(325. * theta.sin())?;
                assert!((0.0..TAU).contains(&y.phase_rad));
                if y.locked {
                    first_lock.get_or_insert(t);
                }
                if t >= 0.4 {
                    assert!(y.locked, "{t} s: {y:?}");
                    assert!((y.frequency_hz - hz).abs() < 1e-3, "{t} s: {y:?}");
                    assert!((y.peak_v - 325.).abs() < 1e-2, "{t} s: {y:?}");
                    let phase_error = (y.phase_rad - theta + PI).rem_euclid(TAU) - PI;
                    assert!(phase_error.abs() < 1e-4, "{t} s: {phase_error} rad");
                }
            }
            assert!(
                first_lock.is_some_and(|t| t < 0.25),
                "{hz} Hz: {first_lock:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn phase_jump_invalidates_a_locked_reference_even_at_full_peak() -> Result<()> {
        let c = PllConfig::default();
        let mut pll = SinglePhasePll::new(c)?;
        for n in 0..15_000 {
            pll.step(325. * (TAU * 50. * f64::from(n) / c.sample_hz).sin())?;
        }
        // Two continuations of the same locked state, with and without a phase jump.
        let mut unchanged = pll.clone();
        assert!(unchanged.step(0.)?.locked);
        let jumped = pll.step(325.)?;
        assert!(!jumped.locked && jumped.peak_v > c.min_peak_v);
        for n in 1..20_000 {
            let phase = TAU * 55. * f64::from(n) / c.sample_hz + FRAC_PI_2;
            let y = pll.step(325. * phase.sin())?;
            if n >= 19_000 {
                assert!(y.locked && (y.frequency_hz - 55.).abs() < 1e-3);
                assert!((y.phase_rad.sin() - phase.sin()).abs() < 1e-4);
            }
        }
        Ok(())
    }

    #[test]
    fn pll_rejects_dropout_then_requires_fresh_lock_at_new_frequency() -> Result<()> {
        let c = PllConfig::default();
        let mut pll = SinglePhasePll::new(c)?;
        let sine = |n: i32, hz: f64| 325. * (TAU * hz * f64::from(n) / c.sample_hz).sin();
        for n in 0..15_250 {
            pll.step(sine(n, 50.))?;
        }
        assert!(pll.step(325.)?.locked);
        // Disappearance near a crest trips the residual check even before the
        // stored SOGI energy (and thus estimated amplitude) has decayed.
        for _ in 0..2000 {
            assert!(!pll.step(0.)?.locked);
        }
        for n in 0..20_000 {
            let y = pll.step(sine(n, 53.))?;
            if n < 999 {
                assert!(!y.locked);
            }
            if n >= 19_000 {
                assert!(y.locked && (y.frequency_hz - 53.).abs() < 1e-3);
            }
        }
        Ok(())
    }

    #[test]
    fn pll_does_not_lock_to_dc_weak_or_out_of_band_sines() -> Result<()> {
        let c = PllConfig::default();
        let mut pll = SinglePhasePll::new(c)?;
        for (peak, hz) in [(325., 0.), (20., 50.), (325., 75.)] {
            pll.reset();
            for n in 0..15_000 {
                let y = pll.step(peak * (TAU * hz * f64::from(n) / c.sample_hz).cos())?;
                assert!(!y.locked, "{hz} Hz: {y:?}");
                assert!((c.min_hz..=c.max_hz).contains(&y.frequency_hz));
            }
        }
        Ok(())
    }

    #[test]
    fn invalid_settings_rejected_and_failed_steps_are_atomic() -> Result<()> {
        let pr_config = PrConfig {
            kp: 2.,
            ..PrConfig::default()
        };
        assert!(
            PrController::new(PrConfig {
                bandwidth_hz: 0.,
                ..pr_config
            })
            .is_err()
        );
        assert!(
            PrController::new(PrConfig {
                sample_hz: 100.,
                ..pr_config
            })
            .is_err()
        );
        let c = PllConfig::default();
        assert!(
            SinglePhasePll::new(PllConfig {
                sample_hz: 130.,
                ..c
            })
            .is_err()
        );
        assert!(
            SinglePhasePll::new(PllConfig {
                lock_time_s: f64::NAN,
                ..c
            })
            .is_err()
        );
        let mut pr = PrController::new(pr_config)?;
        let mut pll = SinglePhasePll::new(c)?;
        pr.step(1.)?;
        pll.step(325.)?;
        let previous_pr = pr.clone();
        let previous_pll = pll.clone();
        assert!(pr.step(f64::MAX).is_err());
        assert!(pll.step(f64::NAN).is_err());
        assert_eq!(pr, previous_pr);
        assert_eq!(pll, previous_pll);
        pr.reset();
        pll.reset();
        assert_eq!(pr, PrController::new(pr_config)?);
        assert_eq!(pll, SinglePhasePll::new(c)?);
        Ok(())
    }
}
