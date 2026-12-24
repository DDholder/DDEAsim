use super::*;
use std::{collections::BTreeSet, fmt::Write};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffOptions {
    pub time_tol: f64,
    pub rtol: f64,
    pub voltage_atol: f64,
    pub current_atol: f64,
    pub default_atol: f64,
    pub register_rtol: f64,
}
impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            time_tol: 1e-12,
            rtol: 1e-5,
            voltage_atol: 1e-6,
            current_atol: 1e-6,
            default_atol: 1e-9,
            register_rtol: 1e-12,
        }
    }
}
#[derive(Debug, Clone, Default, Serialize)]
pub struct FieldDiff {
    pub field: String,
    pub baseline: Value,
    pub candidate: Value,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FirstDivergence {
    pub found: bool,
    pub beat_index: usize,
    pub category: String,
    pub message: String,
    pub baseline_event: Option<DiscreteEventRecord>,
    pub candidate_event: Option<DiscreteEventRecord>,
    pub field_diffs: Vec<FieldDiff>,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalDiffSummary {
    pub signal_id: String,
    pub status: String,
    pub quantity: String,
    pub unit: String,
    pub within_tolerance: bool,
    pub max_abs_error: f64,
    pub max_rel_error: f64,
    pub rms_error: f64,
    pub first_exceed_time: Option<f64>,
    pub compared_points: usize,
}
#[derive(Debug, Clone, Default)]
pub struct DiffReport {
    pub equivalent: bool,
    pub same_timescale: bool,
    pub baseline_event_count: usize,
    pub candidate_event_count: usize,
    pub first_divergence: FirstDivergence,
    pub waveform_summary: Vec<SignalDiffSummary>,
}
impl Serialize for DiffReport {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        json!({
            "ok": true, "equivalent": self.equivalent, "sameTimescale": self.same_timescale,
            "eventCount": {"baseline": self.baseline_event_count, "candidate": self.candidate_event_count},
            "firstDivergence": self.first_divergence, "waveformSummary": self.waveform_summary
        }).serialize(s)
    }
}

fn map_diffs(
    prefix: &str,
    a: &BTreeMap<String, Value>,
    b: &BTreeMap<String, Value>,
    rtol: f64,
    out: &mut Vec<FieldDiff>,
) {
    for key in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        let (l, r) = (a.get(key), b.get(key));
        if let (Some(x), Some(y)) = (l, r) {
            if x == y {
                continue;
            }
            // Compare integers exactly, including counters beyond the f64 integer range.
            if (x.is_f64() || y.is_f64())
                && let (Some(u), Some(v)) = (x.as_f64(), y.as_f64())
                && (u - v).abs() <= rtol * u.abs().max(v.abs()).max(1.)
            {
                continue;
            }
        }
        out.push(FieldDiff {
            field: format!("{prefix}.{key}"),
            baseline: l.cloned().unwrap_or_default(),
            candidate: r.cloned().unwrap_or_default(),
        });
    }
}
fn first_difference(
    a: &WaveformDataset,
    b: &WaveformDataset,
    same: bool,
    o: &DiffOptions,
) -> FirstDivergence {
    let cmp = |l: &EventKey, r: &EventKey, tol| {
        if same {
            compare_same_timescale(l, r)
        } else {
            compare_physical_time(l, r, tol)
        }
    };
    let mut left = a.events.iter().collect::<Vec<_>>();
    let mut right = b.events.iter().collect::<Vec<_>>();
    for list in [&mut left, &mut right] {
        list.sort_by(|a, b| cmp(&a.key, &b.key, 0.));
    }
    for i in 0..left.len().max(right.len()) {
        let (l, r) = (left.get(i).copied(), right.get(i).copied());
        let mut fields = vec![];
        let category = match (l, r) {
            (None, _) => "event.unexpected",
            (_, None) => "event.missing",
            (Some(x), Some(y)) => {
                let ord = cmp(&x.key, &y.key, o.time_tol);
                if !ord.is_eq() {
                    if x.key.stable_id == y.key.stable_id && x.key.sequence == y.key.sequence {
                        "event.timing_or_order_mismatch"
                    } else if ord.is_lt() {
                        "event.missing"
                    } else {
                        "event.unexpected"
                    }
                } else if x.source != y.source {
                    fields.push(FieldDiff {
                        field: "source".into(),
                        baseline: json!(x.source),
                        candidate: json!(y.source),
                    });
                    "event.source_mismatch"
                } else {
                    map_diffs(
                        "registers",
                        &x.registers,
                        &y.registers,
                        o.register_rtol,
                        &mut fields,
                    );
                    let regs = !fields.is_empty();
                    map_diffs(
                        "stateChanges",
                        &x.state_changes,
                        &y.state_changes,
                        o.register_rtol,
                        &mut fields,
                    );
                    if fields.is_empty() {
                        continue;
                    }
                    if regs {
                        "event.register_mismatch"
                    } else {
                        "event.state_mismatch"
                    }
                }
            }
        };
        let key = |e: Option<&DiscreteEventRecord>| {
            e.map(|e| {
                format!(
                    "{} tick={} microstep={} priority={} seq={}",
                    e.key.stable_id, e.key.tick, e.key.microstep, e.key.priority, e.key.sequence
                )
            })
            .unwrap_or_else(|| "<absent>".into())
        };
        return FirstDivergence {
            found: true,
            beat_index: i,
            category: category.into(),
            message: format!(
                "{category} at beat {i}: baseline {} vs candidate {}",
                key(l),
                key(r)
            ),
            baseline_event: l.cloned(),
            candidate_event: r.cloned(),
            field_diffs: fields,
        };
    }
    FirstDivergence::default()
}

// Return incoming and (if discontinuous) outgoing values at the merged grid time.
fn at(s: &SignalSeries, t: f64, index: &mut usize) -> Option<(f64, Option<f64>)> {
    let samples = &s.samples;
    while samples.get(*index).is_some_and(|p| p.time < t) {
        *index += 1;
    }
    let p = *samples.get(*index)?;
    if p.time == t {
        let jump = samples
            .get(*index + 1)
            .filter(|q| p.side == SampleSide::Left && q.side == SampleSide::Right && q.time == t)
            .map(|q| q.value);
        Some((p.value, jump))
    } else {
        let prev = samples.get(index.checked_sub(1)?)?;
        Some((
            interpolate(*prev, p, t, s.descriptor.kind == "analog"),
            None,
        ))
    }
}
fn summary(s: &SignalSeries, status: &str) -> SignalDiffSummary {
    SignalDiffSummary {
        signal_id: s.descriptor.id.clone(),
        quantity: s.descriptor.quantity.as_str().into(),
        unit: s.descriptor.unit.clone(),
        status: status.into(),
        ..Default::default()
    }
}
fn compare_signal(a: &SignalSeries, b: &SignalSeries, o: &DiffOptions) -> SignalDiffSummary {
    if a.descriptor.quantity != b.descriptor.quantity {
        return summary(a, "quantity_mismatch");
    }
    if a.descriptor.unit != b.descriptor.unit {
        return summary(a, "unit_mismatch");
    }
    let mut r = summary(a, "matched");
    let atol = match a.descriptor.quantity {
        SignalQuantity::Voltage => o.voltage_atol,
        SignalQuantity::Current => o.current_atol,
        _ => o.default_atol,
    };
    let analog = a.descriptor.kind == "analog" && b.descriptor.kind == "analog";
    let mut grid = a
        .samples
        .iter()
        .chain(&b.samples)
        .map(|s| s.time)
        .collect::<Vec<_>>();
    grid.sort_unstable_by(f64::total_cmp);
    grid.dedup();
    let (mut ia, mut ib) = (0, 0);
    let (mut integral, mut span, mut sum) = (0.0_f64, 0., 0.0_f64);
    let mut previous = None;
    for t in grid {
        let (Some((x, xr)), Some((y, yr))) = (at(a, t, &mut ia), at(b, t, &mut ib)) else {
            r.first_exceed_time.get_or_insert(t);
            continue;
        };
        if xr.is_some() != yr.is_some() {
            r.first_exceed_time.get_or_insert(t);
        }
        let mut record = |x: f64, y: f64| {
            let err = (y - x).abs();
            r.compared_points += 1;
            r.max_abs_error = r.max_abs_error.max(err);
            r.max_rel_error = r.max_rel_error.max(err / x.abs().max(1e-30));
            if err > atol + o.rtol * x.abs() {
                r.first_exceed_time.get_or_insert(t);
            }
            sum += err * err;
            err * err
        };
        let left = record(x, y);
        if let Some((prev_t, prev_sq)) = previous {
            let dt = t - prev_t;
            integral += if analog {
                0.5 * (prev_sq + left) * dt
            } else {
                prev_sq * dt
            };
            span += dt;
        }
        let right = if xr.is_some() || yr.is_some() {
            record(xr.unwrap_or(x), yr.unwrap_or(y))
        } else {
            left
        };
        previous = Some((t, right));
    }
    r.rms_error = if span > 0. {
        (integral / span).sqrt()
    } else {
        (sum / r.compared_points.max(1) as f64).sqrt()
    };
    r.within_tolerance = r.first_exceed_time.is_none();
    if !r.within_tolerance {
        r.status = "exceeded".into();
    }
    r
}
pub fn compare_runs(a: &WaveformDataset, b: &WaveformDataset, o: &DiffOptions) -> DiffReport {
    let same_timescale = (a.timescale.tick_seconds - b.timescale.tick_seconds).abs() <= 1e-15;
    let first_divergence = first_difference(a, b, same_timescale, o);
    let mut waveform_summary = vec![];
    for x in &a.signals {
        waveform_summary.push(match b.find_signal(&x.descriptor.id) {
            Some(y) => compare_signal(x, y, o),
            None => summary(x, "missing_in_candidate"),
        });
    }
    for y in &b.signals {
        if a.find_signal(&y.descriptor.id).is_none() {
            waveform_summary.push(summary(y, "missing_in_baseline"));
        }
    }
    DiffReport {
        equivalent: !first_divergence.found && waveform_summary.iter().all(|s| s.within_tolerance),
        same_timescale,
        baseline_event_count: a.events.len(),
        candidate_event_count: b.events.len(),
        first_divergence,
        waveform_summary,
    }
}
pub fn format_diff_report_text(r: &DiffReport) -> String {
    let d = &r.first_divergence;
    let mut out = format!(
        "FIRST DIVERGENCE\n{}\n",
        if d.found { &d.message } else { "none" }
    );
    for f in &d.field_diffs {
        let _ = writeln!(out, "  {}: {} -> {}", f.field, f.baseline, f.candidate);
    }
    out.push_str("WAVEFORM SUMMARY\n");
    for s in &r.waveform_summary {
        let _ = writeln!(
            out,
            "  {} [{}] {} maxAbs={} maxRel={} rms={} points={}",
            s.signal_id,
            s.unit,
            s.status,
            s.max_abs_error,
            s.max_rel_error,
            s.rms_error,
            s.compared_points
        );
    }
    let _ = writeln!(out, "EQUIVALENT: {}", r.equivalent);
    out
}
