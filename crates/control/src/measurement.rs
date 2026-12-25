//! Imported SISO sweeps. Deserialize a [`Curve`] with serde, then call
//! [`Curve::analyze`]. Each missing/invalid measurement needs its own row:
//! a frequency omitted altogether cannot be distinguished from a coarse grid.
//! Sample densely enough for phase to move by <180° between valid neighbors.
//! Interpolation is linear in dB and unwrapped degrees versus log frequency.

use crate::Result;
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Software,
    Hardware,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quantity {
    Plant,
    ClosedLoop,
    /// Input ratio is already L for the negative-feedback denominator 1 + L.
    LoopGain,
    /// Input ratio is -L (includes the summing junction's negative sign).
    NegatedLoopGain,
}

impl Quantity {
    fn normalized(self) -> Self {
        match self {
            Self::NegatedLoopGain => Self::LoopGain,
            other => other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrequencyUnit {
    #[serde(alias = "Hz")]
    Hz,
    #[serde(alias = "rad/s")]
    RadPerSec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GainUnit {
    #[serde(alias = "dB")]
    Db,
    /// Positive amplitude ratio, not power.
    Linear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseUnit {
    Deg,
    Rad,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Curve {
    pub source: Source,
    /// Model/run or instrument/record identifier; never inferred from the data.
    pub source_id: String,
    pub operating_point: String,
    pub injection: String,
    pub response: String,
    pub quantity: Quantity,
    pub frequency_unit: FrequencyUnit,
    pub gain_unit: GainUnit,
    pub phase_unit: PhaseUnit,
    pub points: Vec<Sample>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub frequency: f64,
    pub gain: Option<f64>,
    pub phase: Option<f64>,
    /// Explicit rejection (e.g. saturation) overrides even a complete pair.
    pub gap: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Analysis {
    pub original: Curve,
    /// Same order and length as the input, including gaps.
    pub points: Vec<Point>,
    /// Empty if every sample is missing or rejected.
    pub bands: Vec<Band>,
    /// Only for negative-feedback loop data; empty lists do not imply stability.
    pub margins: Option<Margins>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Point {
    pub frequency_hz: f64,
    pub omega_rad_s: f64,
    pub value: Option<Response>,
    pub gap: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Response {
    pub gain_db: f64,
    pub phase_deg: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Band {
    /// Inclusive input row indices, zero based.
    pub first: usize,
    pub last: usize,
    pub lower_rad_s: f64,
    pub upper_rad_s: f64,
}

/// Exact threshold samples are reported once each, including on plateaus.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Margins {
    pub gain_crossings: Vec<GainCrossing>,
    pub phase_crossings: Vec<PhaseCrossing>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GainCrossing {
    pub frequency_hz: f64,
    pub omega_rad_s: f64,
    pub phase_deg: f64,
    /// Signed distance from the nearest odd multiple of 180°, in (-180, 180].
    pub phase_margin_deg: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PhaseCrossing {
    pub frequency_hz: f64,
    pub omega_rad_s: f64,
    pub phase_deg: f64,
    pub gain_db: f64,
    pub gain_margin_db: f64,
}

fn signed_angle(deg: f64) -> f64 {
    let angle = deg % 360.0;
    if angle > 180.0 {
        angle - 360.0
    } else if angle <= -180.0 {
        angle + 360.0
    } else {
        angle
    }
}

impl Curve {
    pub fn analyze(&self) -> Result<Analysis> {
        if [
            &self.source_id,
            &self.operating_point,
            &self.injection,
            &self.response,
        ]
        .iter()
        .any(|s| s.trim().is_empty())
        {
            return Err(
                "expected source ID, operating point, injection and response locations".into(),
            );
        }
        if self.points.is_empty() {
            return Err("empty frequency grid".into());
        }
        let mut points = Vec::with_capacity(self.points.len());
        let mut bands: Vec<Band> = Vec::new();
        let mut previous_phase: Option<f64> = None;
        let mut previous_omega = 0.0;
        for (i, sample) in self.points.iter().enumerate() {
            let f = sample.frequency;
            let (hz, omega) = match self.frequency_unit {
                FrequencyUnit::Hz => (f, TAU * f),
                FrequencyUnit::RadPerSec => (f / TAU, f),
            };
            if !omega.is_finite() || hz <= 0.0 || omega <= previous_omega {
                return Err(format!(
                    "sample {i}: expected positive, finite and increasing frequencies"
                ));
            }
            previous_omega = omega;
            if sample.gain.is_some_and(|g| !g.is_finite())
                || sample.phase.is_some_and(|p| !p.is_finite())
            {
                return Err(format!("sample {i}: use null for missing values"));
            }
            let mut point = Point {
                frequency_hz: hz,
                omega_rad_s: omega,
                value: None,
                gap: sample.gap.clone(),
            };
            if let (Some(gain), Some(phase), None) = (sample.gain, sample.phase, &sample.gap) {
                let gain_db = match self.gain_unit {
                    GainUnit::Db => gain,
                    GainUnit::Linear if gain > 0.0 => 20.0 * gain.log10(),
                    GainUnit::Linear => {
                        return Err(format!("sample {i}: expected positive amplitude ratio"));
                    }
                };
                let mut phase_deg = match self.phase_unit {
                    PhaseUnit::Deg => phase,
                    PhaseUnit::Rad => phase.to_degrees(),
                };
                if !phase_deg.is_finite() {
                    return Err(format!("sample {i}: phase in degrees is not representable"));
                }
                if self.quantity == Quantity::NegatedLoopGain {
                    phase_deg -= 180.0;
                }
                // Shift by whole turns rather than accumulating differences:
                // an exact critical phase must remain exact even after a long run.
                phase_deg %= 360.0;
                if let Some(last) = previous_phase {
                    phase_deg += 360.0 * ((last - phase_deg) / 360.0).round();
                    let band = bands.last_mut().unwrap();
                    band.last = i;
                    band.upper_rad_s = omega;
                } else {
                    phase_deg = signed_angle(phase_deg);
                    bands.push(Band {
                        first: i,
                        last: i,
                        lower_rad_s: omega,
                        upper_rad_s: omega,
                    });
                }
                point.value = Some(Response { gain_db, phase_deg });
                previous_phase = Some(phase_deg);
            } else {
                point
                    .gap
                    .get_or_insert_with(|| "missing gain or phase".into());
                previous_phase = None;
            }
            points.push(point);
        }
        let margins =
            (self.quantity.normalized() == Quantity::LoopGain).then(|| crossings(&points));
        Ok(Analysis {
            original: self.clone(),
            points,
            bands,
            margins,
        })
    }

    pub fn margins(&self) -> Result<Margins> {
        self.analyze()?.margins.ok_or_else(|| {
            "margins require negative-feedback loop gain, not plant or closed-loop response".into()
        })
    }
}

fn interpolate(a: f64, b: f64, t: f64) -> f64 {
    if a.is_sign_positive() == b.is_sign_positive() {
        a + t * (b - a)
    } else {
        (1.0 - t) * a + t * b
    }
}

fn log_frequency(a: f64, b: f64, t: f64) -> f64 {
    interpolate(a.ln(), b.ln(), t).exp().clamp(a, b)
}

impl Margins {
    fn gain_crossing(&mut self, omega_rad_s: f64, phase_deg: f64) {
        self.gain_crossings.push(GainCrossing {
            frequency_hz: omega_rad_s / TAU,
            omega_rad_s,
            phase_deg,
            phase_margin_deg: signed_angle(phase_deg + 180.0),
        });
    }

    fn phase_crossing(&mut self, omega_rad_s: f64, phase_deg: f64, gain_db: f64) {
        self.phase_crossings.push(PhaseCrossing {
            frequency_hz: omega_rad_s / TAU,
            omega_rad_s,
            phase_deg,
            gain_db,
            gain_margin_db: -gain_db,
        });
    }
}

fn crossings(points: &[Point]) -> Margins {
    let mut result = Margins::default();
    let mut previous: Option<(f64, Response)> = None;
    for point in points {
        let Some(b) = point.value else {
            previous = None;
            continue;
        };
        let hi = point.omega_rad_s;
        if let Some((lo, a)) = previous {
            if (a.gain_db < 0.0 && b.gain_db > 0.0) || (a.gain_db > 0.0 && b.gain_db < 0.0) {
                // Scale first to avoid overflowing the difference of opposite signs.
                let scale = a.gain_db.abs().max(b.gain_db.abs());
                let t = (a.gain_db / scale) / (a.gain_db / scale - b.gain_db / scale);
                result.gain_crossing(
                    log_frequency(lo, hi, t),
                    interpolate(a.phase_deg, b.phase_deg, t),
                );
            }
            // Unwrapping limits the span to 180°, so at most one odd multiple
            // can lie strictly inside. Endpoints are handled separately below.
            let mid = a.phase_deg.midpoint(b.phase_deg);
            let target = 180.0 + 360.0 * ((mid - 180.0) / 360.0).round();
            if a.phase_deg.min(b.phase_deg) < target && target < a.phase_deg.max(b.phase_deg) {
                let t = (target - a.phase_deg) / (b.phase_deg - a.phase_deg);
                result.phase_crossing(
                    log_frequency(lo, hi, t),
                    target,
                    interpolate(a.gain_db, b.gain_db, t),
                );
            }
        }
        if b.gain_db == 0.0 {
            result.gain_crossing(hi, b.phase_deg);
        }
        if b.phase_deg.rem_euclid(360.0) == 180.0 {
            result.phase_crossing(hi, b.phase_deg, b.gain_db);
        }
        previous = Some((hi, b));
    }
    result
}

#[derive(Debug, Clone, Serialize)]
pub struct Comparison {
    pub software: Analysis,
    pub hardware: Analysis,
    /// One row per hardware frequency, including gaps and non-overlapping rows.
    pub differences: Vec<Difference>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Difference {
    pub omega_rad_s: f64,
    pub software: Option<Response>,
    pub hardware: Option<Response>,
    /// Hardware minus software. Phase is the shortest signed difference.
    pub delta: Option<Response>,
}

fn sample_at(points: &[Point], omega: f64, cross_unit: bool) -> Option<Response> {
    let index = points.partition_point(|p| p.omega_rad_s < omega);
    let left = points[..index].last();
    let right = points.get(index);
    if let Some(right) = right
        && right.omega_rad_s == omega
    {
        return right.value;
    }
    // A round trip (ω / 2π) * 2π can move an endpoint by one ULP. Snap
    // before checking bounds or interpolating, including when the match is
    // a gap. Never choose between two equally close rows on a dense grid.
    if cross_unit {
        match (
            left.filter(|p| p.omega_rad_s == omega.next_down()),
            right.filter(|p| p.omega_rad_s == omega.next_up()),
        ) {
            (Some(p), None) | (None, Some(p)) => return p.value,
            (Some(_), Some(_)) => return None,
            (None, None) => {}
        }
    }
    let (left, right) = (left?, right?);
    let (a, b) = (left.value?, right.value?);
    let lo = left.omega_rad_s.ln();
    let hi = right.omega_rad_s.ln();
    if lo == hi {
        return None;
    }
    let t = (omega.ln() - lo) / (hi - lo);
    Some(Response {
        gain_db: interpolate(a.gain_db, b.gain_db, t),
        phase_deg: interpolate(a.phase_deg, b.phase_deg, t),
    })
}

/// Compare like-for-like definitions, restoring L before comparison. Never
/// extrapolates, bridges a gap, or interprets agreement as a hardware pass.
pub fn compare(software: &Curve, hardware: &Curve) -> Result<Comparison> {
    if software.source != Source::Software || hardware.source != Source::Hardware {
        return Err("expected a software curve and a hardware measurement".into());
    }
    if software.operating_point != hardware.operating_point
        || software.injection != hardware.injection
        || software.response != hardware.response
        || software.quantity.normalized() != hardware.quantity.normalized()
    {
        return Err("operating point, ports or measured quantity differ".into());
    }
    let cross_unit = software.frequency_unit != hardware.frequency_unit;
    let software = software.analyze()?;
    let hardware = hardware.analyze()?;
    let mut differences = Vec::with_capacity(hardware.points.len());
    for point in &hardware.points {
        let omega_rad_s = point.omega_rad_s;
        let predicted = sample_at(&software.points, omega_rad_s, cross_unit);
        let delta = match (predicted, point.value) {
            (Some(a), Some(b)) => {
                let gain_db = b.gain_db - a.gain_db;
                if !gain_db.is_finite() {
                    return Err("gain difference is not representable".into());
                }
                Some(Response {
                    gain_db,
                    phase_deg: signed_angle(b.phase_deg - a.phase_deg),
                })
            }
            _ => None,
        };
        differences.push(Difference {
            omega_rad_s,
            software: predicted,
            hardware: point.value,
            delta,
        });
    }
    if differences.iter().all(|row| row.delta.is_none()) {
        return Err("no comparable valid measurements on the hardware grid".into());
    }
    Ok(Comparison {
        software,
        hardware,
        differences,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(data: &[(f64, f64, f64)]) -> Curve {
        Curve {
            source: Source::Software,
            source_id: "fixture-model".into(),
            operating_point: "48 V, 5 A".into(),
            injection: "error".into(),
            response: "feedback".into(),
            quantity: Quantity::LoopGain,
            frequency_unit: FrequencyUnit::Hz,
            gain_unit: GainUnit::Db,
            phase_unit: PhaseUnit::Deg,
            points: data
                .iter()
                .map(|&(frequency, gain, phase)| Sample {
                    frequency,
                    gain: Some(gain),
                    phase: Some(phase),
                    gap: None,
                })
                .collect(),
        }
    }

    fn close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-10, "{actual} != {expected}");
    }

    #[test]
    fn import_preserves_source_and_units_and_restores_negative_return_ratio() {
        // Synthetic instrument-shaped input, not hardware evidence.
        let raw = r#"{
            "source":"hardware", "source_id":"synthetic-fixture",
            "operating_point":"48 V, 5 A", "injection":"error", "response":"feedback",
            "quantity":"negated_loop_gain", "frequency_unit":"rad/s",
            "gain_unit":"linear", "phase_unit":"rad",
            "points":[
                {"frequency":6.283185307179586, "gain":10, "phase":0.17453292519943295},
                {"frequency":25.132741228718345, "gain":1, "phase":-0.17453292519943295},
                {"frequency":30, "gain":null, "phase":0.5}
            ]
        }"#;
        let input: Curve = serde_json::from_str(raw).unwrap();
        let output = input.analyze().unwrap();
        let report = serde_json::to_value(&output).unwrap();
        assert_eq!(
            serde_json::from_value::<Curve>(report["original"].clone()).unwrap(),
            input
        );
        assert_eq!(output.original.source, Source::Hardware);
        assert!(output.points[2].value.is_none());
        close(output.points[1].frequency_hz, 4.0);
        close(output.points[0].value.unwrap().gain_db, 20.0);
        close(output.points[0].value.unwrap().phase_deg, -170.0);
        close(output.points[1].value.unwrap().phase_deg, -190.0);
        let margins = output.margins.unwrap();
        close(margins.gain_crossings[0].phase_margin_deg, -10.0);
        close(margins.phase_crossings[0].frequency_hz, 2.0);
        close(margins.phase_crossings[0].gain_margin_db, -10.0);
        assert!(serde_json::from_str::<Curve>(&raw.replace("rad/s", "rpm")).is_err());
        assert!(serde_json::from_str::<Curve>(&raw.replace("hardware", "unknown")).is_err());
    }

    #[test]
    fn all_crossings_in_both_directions_include_higher_phase_turns() {
        // Phase is -120, -240, -360, -480, -600, -720; log spacing is uniform.
        let m = curve(&[
            (1., 6., -120.),
            (4., -2., 120.),
            (16., 2., 0.),
            (64., 0., -120.),
            (256., -6., 120.),
            (1024., -10., 0.),
        ])
        .margins()
        .unwrap();
        assert_eq!(m.gain_crossings.len(), 3);
        for (point, (hz, pm)) in
            m.gain_crossings
                .iter()
                .zip([(8f64.sqrt(), -30.), (8., -120.), (64., 60.)])
        {
            close(point.frequency_hz, hz);
            close(point.phase_margin_deg, pm);
        }
        assert_eq!(m.phase_crossings.len(), 2);
        for (point, (hz, phase, gm)) in m
            .phase_crossings
            .iter()
            .zip([(2., -180., -2.), (128., -540., 3.)])
        {
            close(point.frequency_hz, hz);
            close(point.phase_deg, phase);
            close(point.gain_margin_db, gm);
        }
    }

    #[test]
    fn missing_and_explicitly_rejected_rows_break_both_unwrap_and_crossings() {
        let mut input = curve(&[
            (1., 2., -170.),
            (2., 0., 180.),
            (3., -2., 170.),
            (4., -1., 180.),
            (5., -1., -170.),
            (6., 0., 180.),
            (7., 1., -170.),
        ]);
        input.points[1].phase = None;
        input.points[5].gap = Some("saturated".into());
        let a = input.analyze().unwrap();
        assert_eq!(
            a.bands
                .iter()
                .map(|b| (b.first, b.last))
                .collect::<Vec<_>>(),
            [(0, 0), (2, 4), (6, 6)]
        );
        close(a.bands[1].lower_rad_s, 3. * TAU);
        close(a.bands[1].upper_rad_s, 5. * TAU);
        assert!(a.points[1].gap.is_some());
        assert_eq!(a.points[5].gap.as_deref(), Some("saturated"));
        close(a.points[2].value.unwrap().phase_deg, 170.);
        close(a.points[4].value.unwrap().phase_deg, 190.);
        close(a.points[6].value.unwrap().phase_deg, -170.);
        let m = a.margins.unwrap();
        assert!(m.gain_crossings.is_empty());
        assert_eq!(m.phase_crossings.len(), 1);
        close(m.phase_crossings[0].frequency_hz, 4.);
        close(m.phase_crossings[0].phase_deg, 180.);
    }

    #[test]
    fn non_loop_ratios_have_no_margins_and_invalid_grids_fail() {
        let mut input = curve(&[(1., 1., -160.), (2., -1., 160.)]);
        for quantity in [Quantity::Plant, Quantity::ClosedLoop] {
            input.quantity = quantity;
            assert!(input.analyze().unwrap().margins.is_none());
            assert!(input.margins().is_err());
        }
        for frequency in [0., -1., 0.5, 1., f64::NAN, f64::MAX] {
            input.points[1].frequency = frequency;
            assert!(input.analyze().is_err());
        }
        input.points[1].frequency = 2.;
        input.gain_unit = GainUnit::Linear;
        assert!(input.analyze().is_err());
        input.points[1].gain = Some(0.);
        assert!(input.analyze().is_err());
        input.points[1].gain = Some(1.);
        input.points[1].phase = Some(f64::INFINITY);
        assert!(input.analyze().is_err());
        input.points[1].phase = Some(0.);
        input.source_id.clear();
        assert!(input.analyze().is_err());
    }

    #[test]
    fn compare_on_hardware_grid_does_not_extrapolate_or_bridge_gaps() {
        let mut model = curve(&[
            (1., 8., -170.),
            (4., 0., 170.),
            (16., 0., 160.),
            (64., 0., 110.),
        ]);
        model.points[2].gap = Some("mode change".into());
        let mut observed = curve(&[
            (0.5, 1., 0.),
            (1., 8., -12.),
            (2., 5., 2.),
            (4., 1., 0.),
            (8., 1., 0.),
            (16., 1., 0.),
            (32., 1., 0.),
            (65., 1., 0.),
        ]);
        observed.quantity = Quantity::NegatedLoopGain;
        observed.source = Source::Hardware;
        observed.source_id = "synthetic-fixture".into();
        observed.points[3].gain = None;
        observed.frequency_unit = FrequencyUnit::RadPerSec;
        for p in &mut observed.points {
            p.frequency *= TAU;
        }
        let comparison = compare(&model, &observed).unwrap();
        let rows = &comparison.differences;
        assert_eq!(rows.len(), 8);
        close(rows[1].delta.unwrap().phase_deg, -22.);
        close(rows[2].delta.unwrap().gain_db, 1.);
        close(rows[2].delta.unwrap().phase_deg, 2.);
        for i in [0, 3, 4, 5, 6, 7] {
            assert!(rows[i].delta.is_none());
        }
        let report = serde_json::to_value(comparison).unwrap();
        assert_eq!(report["software"]["original"]["source"], "software");
        assert_eq!(report["hardware"]["original"]["source"], "hardware");
    }

    #[test]
    fn one_ulp_unit_round_trip_keeps_band_ends_singletons_and_gaps() {
        let mut model = curve(&[
            (13., 1., 0.),
            (14., 2., 0.),
            (26., 3., 0.),
            (27., 4., 0.),
            (28., 5., 0.),
        ]);
        model.frequency_unit = FrequencyUnit::RadPerSec;
        let mut observed = model.clone();
        observed.source = Source::Hardware;
        observed.source_id = "synthetic-fixture".into();
        observed.frequency_unit = FrequencyUnit::Hz;
        for p in &mut observed.points {
            p.frequency /= TAU;
        }
        model.points[1].gap = Some("unsettled".into());
        model.points[3].gain = None;
        let result = compare(&model, &observed).unwrap();
        assert_eq!(result.differences[0].omega_rad_s, 13f64.next_down());
        assert_eq!(result.differences[4].omega_rad_s, 28f64.next_up());
        for (i, row) in result.differences.iter().enumerate() {
            if i % 2 == 0 {
                close(row.delta.unwrap().gain_db, 0.);
            } else {
                assert!(row.software.is_none() && row.delta.is_none());
            }
        }
        let points = &result.software.points;
        assert!(sample_at(points, 13f64.next_down(), false).is_none());
        assert!(sample_at(points, 28f64.next_up().next_up(), true).is_none());
        let mid = 13f64.next_up();
        let mut dense = points[..2].to_vec();
        dense[1].omega_rad_s = mid.next_up();
        assert!(sample_at(&dense, mid, true).is_none());
        assert!(sample_at(&dense, 13., true).is_some());
    }

    #[test]
    fn no_substituted_sources_mismatched_conditions_or_vacuous_comparisons() {
        let model = curve(&[(1., 2., 0.)]);
        let mut observed = model.clone();
        assert!(compare(&model, &observed).is_err());
        observed.source = Source::Hardware;
        observed.source_id = "synthetic-fixture".into();
        assert!(compare(&observed, &model).is_err());
        for mismatch in [
            Curve {
                operating_point: "12 V, 1 A".into(),
                ..observed.clone()
            },
            Curve {
                injection: "other".into(),
                ..observed.clone()
            },
            Curve {
                response: "other".into(),
                ..observed.clone()
            },
            Curve {
                quantity: Quantity::ClosedLoop,
                ..observed.clone()
            },
        ] {
            assert!(compare(&model, &mismatch).is_err());
        }
        observed.points[0].frequency = 2.;
        assert!(compare(&model, &observed).is_err());
        observed.points[0].frequency = 1.;
        observed.points[0].gap = Some("not settled".into());
        let a = observed.analyze().unwrap();
        assert!(a.bands.is_empty());
        assert!(a.margins.unwrap().gain_crossings.is_empty());
        assert!(compare(&model, &observed).is_err());
    }
}
