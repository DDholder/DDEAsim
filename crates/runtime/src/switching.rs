//! Switching metrics on accepted, nonuniform L2 samples. No extrapolation or gate inference.

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
struct Sample {
    t: f64,
    v: f64,
    i: f64,
}

impl Sample {
    fn interpolate(self, next: Self, t: f64) -> Self {
        if t == self.t {
            return self;
        }
        if t == next.t {
            return next;
        }
        let fraction = (t - self.t) / (next.t - self.t);
        Self {
            t,
            v: self.v + fraction * (next.v - self.v),
            i: self.i + fraction * (next.i - self.i),
        }
    }
}

struct Peaks {
    vds: f64,
    dv_dt: f64,
    di_dt: f64,
}

impl Peaks {
    fn new() -> Self {
        Self {
            vds: f64::NEG_INFINITY,
            dv_dt: 0.0,
            di_dt: 0.0,
        }
    }

    fn observe(&mut self, a: Sample, b: Sample, dv_dt: f64, di_dt: f64) {
        self.vds = self.vds.max(a.v).max(b.v);
        self.dv_dt = self.dv_dt.max(dv_dt.abs());
        self.di_dt = self.di_dt.max(di_dt.abs());
    }

    fn report(&self) -> Value {
        json!({
            "vdsPeakV": self.vds,
            "maxAbsDvDtVPerS": self.dv_dt,
            "maxAbsDiDtAPerS": self.di_dt,
        })
    }
}

struct Window<'a> {
    index: usize,
    kind: &'a str,
    start: f64,
    end: f64,
    peaks: Peaks,
    energy: f64,
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}

fn parse_windows(input: &Value, first: f64, last: f64) -> Result<Vec<Window<'_>>> {
    let mut windows = Vec::new();
    for (index, w) in input
        .as_array()
        .context("windows must be an array")?
        .iter()
        .enumerate()
    {
        let kind = w["kind"]
            .as_str()
            .filter(|s| matches!(*s, "on" | "off"))
            .with_context(|| format!("windows[{index}].kind must be on or off"))?;
        let start =
            number(&w["startS"]).with_context(|| format!("Invalid windows[{index}].startS"))?;
        let end = number(&w["endS"]).with_context(|| format!("Invalid windows[{index}].endS"))?;
        ensure!(
            first <= start && start < end && end <= last,
            "windows[{index}] must have positive duration within [{first}, {last}] s"
        );
        windows.push(Window {
            index,
            kind,
            start,
            end,
            peaks: Peaks::new(),
            energy: 0.0,
        });
    }
    windows.sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
    for pair in windows.windows(2) {
        ensure!(
            pair[0].end <= pair[1].start,
            "Overlapping windows[{}] and windows[{}]",
            pair[0].index,
            pair[1].index
        );
    }
    Ok(windows)
}

/// Report the full trace's signed maximum Vds and maximum absolute segment slopes,
/// plus per-window values and signed on/off energies (null for an absent kind).
/// Supply `timeS`, `vdsV`, `idsA`, `vgsV` arrays and disjoint `{kind,startS,endS}`
/// windows on the same time axis. An empty window list measures peaks only.
pub fn measure(wave: &Value, windows: &Value) -> Result<Value> {
    let channel = |name: &str| {
        wave[name]
            .as_array()
            .with_context(|| format!("Missing or invalid {name} array"))
    };
    let time = channel("timeS")?;
    ensure!(time.len() >= 2, "timeS requires at least two samples");
    let signal = |name: &str| -> Result<_> {
        let values = channel(name)?;
        ensure!(
            values.len() == time.len(),
            "{name} length differs from timeS"
        );
        Ok(values)
    };
    let (vds, ids, vgs) = (signal("vdsV")?, signal("idsA")?, signal("vgsV")?);
    let sample = |k: usize| -> Result<Sample> {
        ensure!(number(&vgs[k]).is_some(), "Invalid vgsV[{k}]");
        Ok(Sample {
            t: number(&time[k]).with_context(|| format!("Invalid timeS[{k}]"))?,
            v: number(&vds[k]).with_context(|| format!("Invalid vdsV[{k}]"))?,
            i: number(&ids[k]).with_context(|| format!("Invalid idsA[{k}]"))?,
        })
    };
    let mut a = sample(0)?;
    let mut windows = parse_windows(windows, a.t, sample(time.len() - 1)?.t)?;
    let mut peaks = Peaks::new();
    let mut current = 0;
    for k in 1..time.len() {
        let b = sample(k)?;
        let dt = b.t - a.t;
        ensure!(
            dt.is_finite() && dt > 0.0,
            "Invalid time step at timeS[{k}]"
        );
        let dv_dt = (b.v - a.v) / dt;
        let di_dt = (b.i - a.i) / dt;
        ensure!(
            dv_dt.is_finite() && di_dt.is_finite(),
            "Slope overflow at timeS[{k}]"
        );
        peaks.observe(a, b, dv_dt, di_dt);

        // A single solver step can contain several complete windows. Its original
        // slopes apply throughout, even when clipped endpoints nearly coincide.
        while let Some(w) = windows.get_mut(current) {
            if w.start >= b.t {
                break;
            }
            let left = a.interpolate(b, a.t.max(w.start));
            let right = a.interpolate(b, b.t.min(w.end));
            w.peaks.observe(left, right, dv_dt, di_dt);
            let mean_power = 0.5 * (left.v * left.i) + 0.5 * (right.v * right.i);
            w.energy += mean_power * (right.t - left.t);
            ensure!(
                w.energy.is_finite(),
                "Energy overflow in windows[{}]",
                w.index
            );
            if w.end > b.t {
                break;
            }
            current += 1;
        }
        a = b;
    }

    windows.sort_unstable_by_key(|w| w.index);
    let (mut on, mut off): (Option<f64>, Option<f64>) = (None, None);
    let mut details = Vec::with_capacity(windows.len());
    for w in windows {
        let total = if w.kind == "on" { &mut on } else { &mut off };
        let sum = total.get_or_insert(0.0);
        *sum += w.energy;
        ensure!(sum.is_finite(), "Total {} energy overflow", w.kind);
        let mut detail = w.peaks.report();
        detail["kind"] = json!(w.kind);
        detail["startS"] = json!(w.start);
        detail["endS"] = json!(w.end);
        detail["energyJ"] = json!(w.energy);
        details.push(detail);
    }
    let mut report = peaks.report();
    report["windows"] = Value::Array(details);
    report["eOnJ"] = json!(on);
    report["eOffJ"] = json!(off);
    report["units"] = json!({
        "time":"s", "vds":"V", "ids":"A", "vgs":"V", "dvDt":"V/s", "diDt":"A/s", "energy":"J"
    });
    report["convention"] = json!({
        "vds":"V(D)-V(S)", "ids":"D->S", "vgs":"V(G)-V(S)",
        "energy":"signed trapezoids of Vds*Ids; interpolate Vds and Ids at window boundaries",
        "peaks":"maximum Vds and absolute segment slopes; full trace and each window"
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace() -> Value {
        json!({"timeS":[0,1,4,6], "vdsV":[10,2,8,4], "idsA":[0,6,0,-2], "vgsV":[0,6,6,0]})
    }

    #[test]
    fn recompute_clipped_nonuniform_power_and_slopes() {
        let result = measure(
            &trace(),
            &json!([
                {"kind":"off", "startS":4, "endS":5.5},
                {"kind":"on", "startS":0.5, "endS":2.5}
            ]),
        )
        .unwrap();
        assert_eq!(result["vdsPeakV"], 10.0);
        assert_eq!(result["maxAbsDvDtVPerS"], 8.0);
        assert_eq!(result["maxAbsDiDtAPerS"], 6.0);
        // At 0.5, 1, 2.5 s: (V,A) = (6,3), (2,6), (5,3).
        let on = (18.0 + 12.0) * 0.25 + (12.0 + 15.0) * 0.75;
        // At 4 and 5.5 s: (8,0), (5,-1.5). Reverse current returns energy.
        let off = -7.5 * 0.75;
        assert_eq!(result["eOnJ"], on);
        assert_eq!(result["eOffJ"], off);
        let details = &result["windows"];
        assert_eq!(details[0]["kind"], "off");
        assert_eq!(details[0]["energyJ"], off);
        assert_eq!(details[0]["maxAbsDvDtVPerS"], 2.0);
        assert_eq!(details[0]["maxAbsDiDtAPerS"], 1.0);
        assert_eq!(details[1]["vdsPeakV"], 6.0);
        assert_eq!(details[1]["energyJ"], on);
    }

    #[test]
    fn adjacent_windows_inside_one_step_and_unmeasured_kinds() {
        let wave = json!({"timeS":[1,5], "vdsV":[-6,-2], "idsA":[2,2], "vgsV":[0,0]});
        let result = measure(
            &wave,
            &json!([
                {"kind":"on", "startS":1, "endS":2},
                {"kind":"on", "startS":2, "endS":4},
                {"kind":"on", "startS":4, "endS":5}
            ]),
        )
        .unwrap();
        assert_eq!(result["windows"][1]["energyJ"], -16.0);
        assert_eq!(result["eOnJ"], -32.0);
        assert!(result["eOffJ"].is_null());
        let peaks = measure(&wave, &json!([])).unwrap();
        assert_eq!(peaks["vdsPeakV"], -2.0);
        assert_eq!(peaks["windows"], json!([]));
        assert!(peaks["eOnJ"].is_null() && peaks["eOffJ"].is_null());
    }

    #[test]
    fn invalid_signals_and_nonfinite_calculations_are_errors() {
        for (name, values) in [
            ("timeS", json!([0])),
            ("timeS", json!([0, 1, 1, 2])),
            ("timeS", json!([0, 2, 1, 3])),
            ("vgsV", json!([1, 2, null, 4])),
            ("vdsV", json!([1, 2, 3])),
            ("idsA", json!([0, "1", 2, 3])),
            ("idsA", json!([1e308, -1e308, 0, 0])),
            ("vdsV", Value::Null),
        ] {
            let mut wave = trace();
            wave[name] = values;
            assert!(measure(&wave, &json!([])).is_err(), "{wave}");
        }
        let mut wave = trace();
        wave["idsA"] = json!([1e308, 1e308, 1e308, 1e308]);
        assert!(measure(&wave, &json!([{"kind":"off","startS":0,"endS":1}])).is_err());
    }

    #[test]
    fn reject_malformed_uncovered_and_overlapping_windows() {
        for windows in [
            Value::Null,
            json!([{"kind":"rising","startS":0,"endS":1}]),
            json!([{"kind":"on","startS":0}]),
            json!([{"kind":"on","startS":"0","endS":1}]),
            json!([{"kind":"off","startS":1,"endS":1}]),
            json!([{"kind":"on","startS":-1,"endS":3}]),
            json!([{"kind":"off","startS":1,"endS":7}]),
            json!([{"kind":"on","startS":2,"endS":3},{"kind":"off","startS":1,"endS":4}]),
        ] {
            assert!(measure(&trace(), &windows).is_err(), "{windows}");
        }
    }
}
