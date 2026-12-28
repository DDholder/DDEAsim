//! Sequential sine injection into a caller-owned model. Keep the operating
//! point, injection port and probe polarity fixed throughout one sweep.

use crate::Result;
use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, TAU};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quantity {
    Plant,
    ClosedLoop,
    /// Probe X just downstream of the injection and Y on the signed return
    /// path: Y = -L X. This is not a conversion from closed-loop gain.
    NegativeFeedbackReturn,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct SweepConfig {
    pub quantity: Quantity,
    /// Peak perturbation, in injection-port units. The second run uses half.
    pub amplitude: f64,
    /// Required matches to a reference cycle before opening the window.
    pub stable_cycles: usize,
    /// Includes the reference cycle and any failed settling attempts.
    pub max_settle_cycles: usize,
    pub measure_cycles: usize,
    /// Bound on both DC drift and complex fundamental drift relative to AC.
    pub settle_rtol: f64,
    /// Relative complex mismatch allowed for both X/2 vs X_half and H vs H_half.
    pub linearity_rtol: f64,
    /// Minimum accepted measured input fundamental (peak).
    pub min_input: f64,
}

impl Default for SweepConfig {
    fn default() -> Self {
        Self {
            quantity: Quantity::Plant,
            amplitude: 0.01,
            stable_cycles: 2,
            max_settle_cycles: 128,
            measure_cycles: 3,
            settle_rtol: 1e-3,
            linearity_rtol: 0.02,
            min_input: 1e-9,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Stimulus {
    pub omega_rad_s: f64,
    pub amplitude: f64,
    /// Zero-based within this frequency and amplitude, not a model reset.
    pub cycle: usize,
}

impl Stimulus {
    pub fn period_s(self) -> f64 {
        TAU / self.omega_rad_s
    }

    /// Add this perturbation to the operating point at cycle-local time t_s.
    pub fn value(self, t_s: f64) -> f64 {
        self.amplitude * (self.omega_rad_s * t_s).sin()
    }
}

/// Simultaneous measured signals, not necessarily the commanded perturbation.
/// Latch events between samples, including during settling.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub t_s: f64,
    pub input: f64,
    pub output: f64,
    pub limited: bool,
    pub lost_lock: bool,
    pub mode_changed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Phasor {
    pub re: f64,
    pub im: f64,
}

impl Phasor {
    fn magnitude(self) -> f64 {
        self.re.hypot(self.im)
    }

    pub fn gain_db(self) -> f64 {
        20.0 * self.magnitude().log10()
    }

    pub fn phase_deg(self) -> f64 {
        self.im.atan2(self.re).to_degrees()
    }

    fn distance(self, other: Self) -> f64 {
        (self.re - other.re).hypot(self.im - other.im)
    }

    fn scaled(self, factor: f64) -> Self {
        Self {
            re: self.re * factor,
            im: self.im * factor,
        }
    }

    fn add(&mut self, other: Self) {
        self.re += other.re;
        self.im += other.im;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InvalidReason {
    InvalidSamples,
    Unsettled,
    InsufficientInput,
    ZeroOutput,
    Limited,
    LostLock,
    ModeChanged,
    AmplitudeMismatch,
    Nonlinear,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub start_cycle: usize,
    pub cycles: usize,
    pub input: Phasor,
    pub output: Phasor,
    /// Diagnostic signed ratio for this amplitude only, before validation.
    pub response: Option<Phasor>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trial {
    pub amplitude: f64,
    pub cycles: usize,
    pub window: Option<Window>,
    pub reasons: Vec<InvalidReason>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweepPoint {
    pub omega_rad_s: f64,
    pub quantity: Quantity,
    pub full: Trial,
    pub half: Trial,
    /// Full-amplitude response only if both trials passed all checks.
    pub response: Option<Phasor>,
    pub reasons: Vec<InvalidReason>,
}

/// Run in strictly increasing frequency order, full then half amplitude.
/// Advance the same model by one cycle per call and return accepted samples
/// covering [0, period_s()] including both endpoints, with strictly increasing
/// local times and every interval shorter than half a period. A callback
/// error aborts the run; invalid measurements leave explicit gaps, not
/// interpolated or zero-filled points.
pub fn sweep(
    grid: &[f64],
    config: SweepConfig,
    mut run_cycle: impl FnMut(Stimulus) -> Result<Vec<Sample>>,
) -> Result<Vec<SweepPoint>> {
    if grid.is_empty()
        || grid
            .iter()
            .any(|&w| !w.is_finite() || w <= 0.0 || !(TAU / w).is_finite())
        || grid.windows(2).any(|w| w[0] >= w[1])
    {
        return Err(
            "injection requires increasing positive frequencies with finite periods".into(),
        );
    }
    if !config.amplitude.is_finite()
        || config.amplitude * 0.5 <= 0.0
        || !config.min_input.is_finite()
        || config.min_input <= 0.0
        || config.stable_cycles == 0
        || config.max_settle_cycles <= config.stable_cycles
        || config.measure_cycles == 0
        || config
            .max_settle_cycles
            .checked_add(config.measure_cycles)
            .is_none()
        || ![config.settle_rtol, config.linearity_rtol]
            .iter()
            .all(|&v| v > 0.0 && v < 1.0)
    {
        return Err("invalid injection amplitude, input floor, cycle budget or tolerance".into());
    }
    let mut points = Vec::with_capacity(grid.len());
    for &omega_rad_s in grid {
        let full = measure(omega_rad_s, config.amplitude, config, &mut run_cycle)?;
        let half = measure(omega_rad_s, config.amplitude * 0.5, config, &mut run_cycle)?;
        points.push(combine(omega_rad_s, config, full, half));
    }
    Ok(points)
}

/// 现场测量和离线窗口校验共用相同的双幅一致性与无效点处理。
pub(crate) fn combine(
    omega_rad_s: f64,
    config: SweepConfig,
    full: Trial,
    half: Trial,
) -> SweepPoint {
    let mut reasons = full.reasons.clone();
    for &reason in &half.reasons {
        record(&mut reasons, reason);
    }
    let mismatch = |a: Phasor, b: Phasor| {
        a.distance(b) > config.linearity_rtol * a.magnitude().max(b.magnitude())
    };
    if let (Some(a), Some(b)) = (full.window, half.window)
        && let (Some(ha), Some(hb)) = (a.response, b.response)
    {
        if mismatch(a.input.scaled(0.5), b.input) {
            reasons.push(InvalidReason::AmplitudeMismatch);
        }
        if mismatch(ha, hb) {
            reasons.push(InvalidReason::Nonlinear);
        }
    }
    let response = full
        .window
        .and_then(|w| w.response)
        .filter(|_| reasons.is_empty());
    SweepPoint {
        omega_rad_s,
        quantity: config.quantity,
        full,
        half,
        response,
        reasons,
    }
}

fn record(reasons: &mut Vec<InvalidReason>, reason: InvalidReason) {
    if !reasons.contains(&reason) {
        reasons.push(reason);
    }
}

#[derive(Clone, Copy, Default)]
struct Signal {
    mean: f64,
    ac: Phasor,
}

impl Signal {
    fn stable(self, anchor: Self, config: SweepConfig) -> bool {
        let tolerance = config.settle_rtol
            * anchor
                .ac
                .magnitude()
                .max(self.ac.magnitude())
                .max(config.min_input);
        (self.mean - anchor.mean).abs() <= tolerance && self.ac.distance(anchor.ac) <= tolerance
    }
}

/// Exact fundamental of the piecewise-linear interpolant. Integrating by
/// parts gives i/π Σ Δx [1 - sinc(ωΔt/2) exp(-iωt_mid)]. Using differences
/// avoids leakage from a large DC offset on an uneven grid.
fn integrate(samples: &[Sample], period: f64) -> Option<[Signal; 2]> {
    if samples.first()?.t_s != 0.0 || (samples.last()?.t_s - period).abs() > 1e-12 * period {
        return None;
    }
    let mut signals = [Signal::default(); 2];
    for pair in samples.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let weight = (b.t_s - a.t_s) / period;
        if !(weight > 0.0 && weight < 0.5) {
            return None;
        }
        let h = PI * weight;
        let sinc = h.sin() / h;
        let (sin, cos) = (TAU * (a.t_s / period) + h).sin_cos();
        for (signal, (left, right)) in signals
            .iter_mut()
            .zip([(a.input, b.input), (a.output, b.output)])
        {
            let delta = (right - left) / PI;
            signal.mean += (0.5 * left + 0.5 * right) * weight;
            signal.ac.re -= delta * sinc * sin;
            signal.ac.im += delta * (1.0 - sinc * cos);
        }
    }
    signals
        .iter()
        .all(|s| s.mean.is_finite() && s.ac.magnitude().is_finite())
        .then_some(signals)
}

fn measure(
    omega_rad_s: f64,
    amplitude: f64,
    config: SweepConfig,
    run_cycle: &mut impl FnMut(Stimulus) -> Result<Vec<Sample>>,
) -> Result<Trial> {
    let mut trial = Trial {
        amplitude,
        cycles: 0,
        window: None,
        reasons: Vec::new(),
    };
    let mut anchor: Option<[Signal; 2]> = None;
    let mut matches = 0;
    let mut input = Phasor::default();
    let mut output = Phasor::default();
    for cycle in 0..config.max_settle_cycles + config.measure_cycles {
        let stimulus = Stimulus {
            omega_rad_s,
            amplitude,
            cycle,
        };
        let samples = run_cycle(stimulus)?;
        trial.cycles += 1;
        for sample in &samples {
            if sample.limited {
                record(&mut trial.reasons, InvalidReason::Limited);
            }
            if sample.lost_lock {
                record(&mut trial.reasons, InvalidReason::LostLock);
            }
            if sample.mode_changed {
                record(&mut trial.reasons, InvalidReason::ModeChanged);
            }
        }
        let Some([x, y]) = integrate(&samples, stimulus.period_s()) else {
            trial.reasons.push(InvalidReason::InvalidSamples);
            return Ok(trial);
        };
        // A moving reference would accept a slow ramp. Keep the same anchor
        // through settling and measurement; on drift discard the entire window.
        if !anchor.is_some_and(|[a, b]| x.stable(a, config) && y.stable(b, config)) {
            anchor = Some([x, y]);
            matches = 0;
            input = Phasor::default();
            output = Phasor::default();
            continue;
        }
        matches += 1;
        if matches <= config.stable_cycles {
            continue;
        }
        let weight = 1.0 / config.measure_cycles as f64;
        input.add(x.ac.scaled(weight));
        output.add(y.ac.scaled(weight));
        if matches == config.stable_cycles + config.measure_cycles {
            let response = ratio(input, output, config)
                .map_err(|reason| trial.reasons.push(reason))
                .ok();
            trial.window = Some(Window {
                start_cycle: trial.cycles - config.measure_cycles,
                cycles: config.measure_cycles,
                input,
                output,
                response,
            });
            return Ok(trial);
        }
    }
    trial.reasons.push(InvalidReason::Unsettled);
    Ok(trial)
}

pub(crate) fn ratio(
    x: Phasor,
    y: Phasor,
    config: SweepConfig,
) -> std::result::Result<Phasor, InvalidReason> {
    let magnitude = x.magnitude();
    if magnitude < config.min_input {
        return Err(InvalidReason::InsufficientInput);
    }
    let sign = if config.quantity == Quantity::NegativeFeedbackReturn {
        -1.0
    } else {
        1.0
    };
    // Rotate by -arg(X) rather than forming |X|², which can overflow.
    let (cos, sin) = (x.re / magnitude, x.im / magnitude);
    let response = Phasor {
        re: sign * (y.re * cos + y.im * sin) / magnitude,
        im: sign * (y.im * cos - y.re * sin) / magnitude,
    };
    if !response.magnitude().is_finite() {
        Err(InvalidReason::InvalidSamples)
    } else if response.magnitude() == 0.0 {
        Err(InvalidReason::ZeroOutput)
    } else {
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(s: Stimulus, output: impl Fn(f64, f64) -> f64) -> Vec<Sample> {
        (0..=512)
            .map(|i| {
                let t_s = s.period_s() * (i as f64 / 512.0).powi(2);
                let input = s.value(t_s);
                Sample {
                    t_s,
                    input,
                    output: output(t_s, input),
                    ..Sample::default()
                }
            })
            .collect()
    }

    #[test]
    fn v11_first_order_from_rest_settles_before_both_measurements() {
        let cfg = SweepConfig::default();
        let mut starts = Vec::new();
        let points = sweep(&[100.0, 1000.0, 10_000.0], cfg, |s| {
            if s.cycle == 0 {
                starts.push((s.omega_rad_s, s.amplitude));
            }
            // Exact zero-state trajectory of 1/(1 + τs), with DC probe bias.
            let tau = 1e-3;
            let q = tau * s.omega_rad_s;
            let mut samples = trace(s, |t, x| {
                let elapsed = s.cycle as f64 * s.period_s() + t;
                400.0
                    + (x + s.amplitude * q * ((-elapsed / tau).exp() - (s.omega_rad_s * t).cos()))
                        / (1.0 + q * q)
            });
            for sample in &mut samples {
                sample.input += 48.0;
            }
            Ok(samples)
        })
        .unwrap();
        assert_eq!(
            starts,
            [
                (100.0, 0.01),
                (100.0, 0.005),
                (1000.0, 0.01),
                (1000.0, 0.005),
                (10_000.0, 0.01),
                (10_000.0, 0.005)
            ]
        );
        for point in &points {
            let q = 1e-3 * point.omega_rad_s;
            assert!(point.reasons.is_empty(), "{point:?}");
            for trial in [&point.full, &point.half] {
                let w = trial.window.unwrap();
                assert!(w.start_cycle > cfg.stable_cycles);
                assert_eq!(w.cycles, cfg.measure_cycles);
                assert!((w.input.im / trial.amplitude + 1.0).abs() < 5e-5);
                let h = w.response.unwrap();
                assert!((h.gain_db() + 10.0 * (1.0 + q * q).log10()).abs() < 0.01);
                assert!((h.phase_deg() + q.atan().to_degrees()).abs() < 0.02);
            }
            assert_eq!(point.response, point.full.window.unwrap().response);
        }
        assert!(points[2].full.cycles > points[0].full.cycles);
        serde_json::to_string(&(cfg, points)).unwrap();
    }

    #[test]
    fn uneven_piecewise_linear_triangle_has_exact_fundamental() {
        let samples = [
            (0.0, 0.0),
            (0.25, 1.0),
            (0.375, 0.5),
            (0.75, -1.0),
            (1.0, 0.0),
        ]
        .map(|(t_s, x)| Sample {
            t_s,
            input: 1e6 + x,
            output: -x,
            ..Sample::default()
        });
        let [x, y] = integrate(&samples, 1.0).unwrap();
        assert!(x.ac.re.abs() < 1e-14);
        assert!((x.ac.im + 8.0 / PI.powi(2)).abs() < 1e-14);
        assert_eq!(x.ac.im, -y.ac.im);
    }

    #[test]
    fn only_signed_return_inverts_and_drift_discards_the_open_window() {
        for quantity in [
            Quantity::Plant,
            Quantity::ClosedLoop,
            Quantity::NegativeFeedbackReturn,
        ] {
            let cfg = SweepConfig {
                quantity,
                ..SweepConfig::default()
            };
            let points = sweep(&[TAU], cfg, |s| {
                Ok(trace(s, |_, x| if s.cycle < 4 { -x } else { -3.0 * x }))
            })
            .unwrap();
            let point = &points[0];
            assert_eq!(point.full.window.unwrap().start_cycle, 7);
            let expected = if quantity == Quantity::NegativeFeedbackReturn {
                3.0
            } else {
                -3.0
            };
            assert!((point.response.unwrap().re - expected).abs() < 1e-12);
        }
    }

    #[test]
    fn invalid_trials_leave_gaps_and_preserve_faults_during_settling() {
        let cfg = SweepConfig {
            max_settle_cycles: 8,
            ..SweepConfig::default()
        };
        let points = sweep(&[1., 2., 3., 4., 5., 6., 7., 8.], cfg, |s| {
            let n = s.omega_rad_s as usize;
            let mut samples = trace(s, |_, x| match n {
                1 => x + 10000.0 * x.powi(3),
                2 => x + s.cycle as f64,
                3 if s.amplitude < cfg.amplitude => -x, // same magnitude, different phase
                4 => 0.0,
                _ => x,
            });
            match n {
                5 if s.cycle == 0 => {
                    samples[1].limited = s.amplitude == cfg.amplitude;
                    samples[2].lost_lock = s.amplitude < cfg.amplitude;
                    samples[3].mode_changed = true;
                }
                6 => samples.iter_mut().for_each(|p| p.input = 1.0),
                7 => samples
                    .iter_mut()
                    .for_each(|p| p.input = p.output / s.amplitude),
                _ => (),
            }
            Ok(samples)
        })
        .unwrap();
        use InvalidReason::*;
        for (point, reason) in points.iter().zip([
            Nonlinear,
            Unsettled,
            Nonlinear,
            ZeroOutput,
            Limited,
            InsufficientInput,
            AmplitudeMismatch,
        ]) {
            assert!(
                point.response.is_none() && point.reasons.contains(&reason),
                "{point:?}"
            );
        }
        assert_eq!(points[4].reasons, [Limited, ModeChanged, LostLock]);
        assert_eq!(
            points[1].full.cycles,
            cfg.max_settle_cycles + cfg.measure_cycles
        );
        assert!(points[1].full.window.is_none());
        assert!(points[7].response.is_some());
    }

    #[test]
    fn preflight_before_callback_and_reject_bad_time_series() {
        let cfg = SweepConfig::default();
        for grid in [&[][..], &[1., 0.], &[1., 1.], &[f64::NAN], &[f64::INFINITY]] {
            assert!(sweep(grid, cfg, |_| panic!()).is_err());
        }
        assert!(
            sweep(
                &[1.0],
                SweepConfig {
                    measure_cycles: 0,
                    ..cfg
                },
                |_| panic!()
            )
            .is_err()
        );
        assert_eq!(
            sweep(&[1.0], cfg, |_| Err("model failed".into())).unwrap_err(),
            "model failed"
        );
        let points = sweep(&[1., 2., 3., 4.], cfg, |s| {
            let mut samples = trace(s, |_, x| x);
            match s.omega_rad_s as usize {
                1 => samples.truncate(512),
                2 => samples[2].t_s = samples[1].t_s,
                3 => samples[3].output = f64::NAN,
                _ => samples.clear(),
            }
            Ok(samples)
        })
        .unwrap();
        for point in points {
            assert!(point.response.is_none());
            assert_eq!(point.reasons, [InvalidReason::InvalidSamples]);
        }
    }
}
