//! Read-only frequency reports. Separate a reproducible software benchmark
//! from importing an external run: an injection model is not a measurement.
use crate::Result;
use crate::bode::{self, Timing};
use crate::continuous::StateSpace;
use crate::injection::{self, Stimulus, SweepConfig};
use crate::measurement::{
    self, Curve, FrequencyUnit, GainUnit, PhaseUnit, Quantity, Sample, Source,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "format", deny_unknown_fields)]
enum Request {
    #[serde(rename = "ddea.sweep/1")]
    Reference {
        omega_rad_s: Vec<f64>,
        amplitude: f64,
        output_limit: Option<f64>,
    },
    #[serde(rename = "ddea.response/1")]
    Import {
        software: Curve,
        hardware: Option<Box<Curve>>,
    },
}

/// Independent time-domain model of the signed return path. Keep the state
/// between frequencies and amplitudes. The limiter affects the probe, not x.
fn cycle(s: Stimulus, x: &mut f64, limit: f64) -> Vec<injection::Sample> {
    const STEPS: usize = 256;
    let mut samples = Vec::with_capacity(STEPS + 1);
    let mut previous = 0.;
    for i in 0..=STEPS {
        // Alternating short and long steps; hit the exact period boundary.
        let t = s.period_s() * (i as f64 + 0.25 * (i % 2) as f64) / STEPS as f64;
        let h = t - previous;
        let dx = |time, state| (2. * s.value(time) - state) / 0.001;
        let mid = previous.midpoint(t);
        let a = dx(previous, *x);
        let b = dx(mid, *x + h * a / 2.);
        let c = dx(mid, *x + h * b / 2.);
        let d = dx(t, *x + h * c);
        *x += h * (a + 2. * b + 2. * c + d) / 6.;
        samples.push(injection::Sample {
            t_s: t,
            input: s.value(t),
            output: -x.clamp(-limit, limit),
            limited: x.abs() > limit,
            ..Default::default()
        });
        previous = t;
    }
    samples
}

fn reference(grid: &[f64], amplitude: f64, output_limit: Option<f64>) -> Result<Value> {
    // Bound both RK4 step size relative to tau and time spent settling.
    if grid.len() > 256
        || grid.iter().any(|w| !(50.0..=20_000.0).contains(w))
        || !(0.0 < amplitude && amplitude <= 1.0)
        || output_limit.is_some_and(|v| v <= 0.)
    {
        return Err("Expected up to 256 frequencies (50–20000 rad/s), amplitude in (0,1] and positive probe limit".into());
    }
    let model = StateSpace::from_transfer(&[2.], &[0.001, 1.])?;
    let analytical = bode::continuous(&model, grid, Timing::default())?;
    let config = SweepConfig {
        quantity: injection::Quantity::NegativeFeedbackReturn,
        amplitude,
        settle_rtol: 1e-7,
        ..Default::default()
    };
    let mut state = 0.;
    let trials = injection::sweep(grid, config, |s| {
        Ok(cycle(s, &mut state, output_limit.unwrap_or(f64::INFINITY)))
    })?;
    let curve = |name: &str, points| Curve {
        source: Source::Software,
        source_id: name.into(),
        operating_point: "L=2/(1+0.001s); zero bias".into(),
        injection: "loop.input".into(),
        response: "loop.return".into(),
        quantity: Quantity::LoopGain,
        frequency_unit: FrequencyUnit::RadPerSec,
        gain_unit: GainUnit::Db,
        phase_unit: PhaseUnit::Deg,
        points,
    };
    let l0 = curve(
        "L0 analytic",
        analytical
            .points
            .iter()
            .map(|p| Sample {
                frequency: p.omega_rad_s,
                gain: Some(p.gain_db),
                phase: Some(p.phase_deg),
                gap: None,
            })
            .collect(),
    )
    .analyze()?;
    let injected = curve(
        "software injection, RK4",
        trials
            .iter()
            .map(|p| Sample {
                frequency: p.omega_rad_s,
                gain: p.response.map(|z| z.gain_db()),
                phase: p.response.map(|z| z.phase_deg()),
                gap: p.response.is_none().then(|| format!("{:?}", p.reasons)),
            })
            .collect(),
    )
    .analyze()?;
    let differences: Vec<_> = injected
        .points
        .iter()
        .zip(&analytical.points)
        .map(|(point, reference)| {
            point.value.map(|v| measurement::Response {
                gain_db: v.gain_db - reference.gain_db,
                phase_deg: v.phase_deg - reference.phase_deg,
            })
        })
        .collect();
    Ok(json!({
        "ok": true, "scope": "first-order-negative-feedback-reference",
        "config": config, "output_limit": output_limit, "trials": trials,
        "l0": l0, "injected": injected, "injected_minus_l0": differences,
        "hardware_status": "pending"
    }))
}

/// Use `injected.original` as `software` for a later like-for-like comparison.
pub fn analyze(input: Value) -> Result<Value> {
    match serde_json::from_value(input).map_err(|e| e.to_string())? {
        Request::Reference {
            omega_rad_s,
            amplitude,
            output_limit,
        } => reference(&omega_rad_s, amplitude, output_limit),
        Request::Import { software, hardware } => {
            if software.source != Source::Software {
                return Err("Expected an explicitly identified software curve".into());
            }
            if let Some(hardware) = hardware {
                let comparison = measurement::compare(&software, &hardware)?;
                Ok(json!({"ok": true, "hardware_status": "imported", "comparison": comparison}))
            } else {
                Ok(
                    json!({"ok": true, "hardware_status": "pending", "software": software.analyze()?}),
                )
            }
        }
    }
}
