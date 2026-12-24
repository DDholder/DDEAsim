use super::*;
use std::f64::consts::{SQRT_2, TAU};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StatisticalWindow {
    pub start_time: f64,
    pub end_time: f64,
    pub integration_method: String,
}
impl StatisticalWindow {
    pub fn new(start_time: f64, end_time: f64) -> Self {
        Self {
            start_time,
            end_time,
            integration_method: "variable_timestep_trapezoidal".into(),
        }
    }
}
impl Default for StatisticalWindow {
    fn default() -> Self {
        Self::new(0., 0.)
    }
}
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SignalMetrics {
    pub sample_count: usize,
    pub mean: f64,
    pub rms: f64,
    pub min: f64,
    pub max: f64,
    #[serde(skip)]
    pub rms_only: bool,
}
impl Serialize for SignalMetrics {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.rms_only {
            return json!({"rms": self.rms}).serialize(s);
        }
        json!({
            "sampleCount": self.sample_count,
            "mean": self.mean,
            "rms": self.rms,
            "min": self.min,
            "max": self.max
        })
        .serialize(s)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ThdConfig {
    pub fundamental_hz: f64,
    pub steady_start_time: f64,
    pub cycle_count: usize,
    pub min_harmonic: u32,
    pub max_harmonic: u32,
    pub resample_rate_hz: f64,
    pub antialias_strategy: String,
}
impl Default for ThdConfig {
    fn default() -> Self {
        Self {
            fundamental_hz: 50.,
            steady_start_time: 0.,
            cycle_count: 10,
            min_harmonic: 2,
            max_harmonic: 40,
            resample_rate_hz: 0.,
            antialias_strategy: "cell_average_boxcar".into(),
        }
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ThdResult {
    pub fundamental_hz: f64,
    pub steady_start_time: f64,
    pub window_start: f64,
    pub window_end: f64,
    pub cycle_count: usize,
    pub min_harmonic: u32,
    pub max_harmonic: u32,
    pub resample_rate_hz: f64,
    pub resample_count: usize,
    pub antialias_strategy: String,
    pub dc_offset: f64,
    pub fundamental_rms: f64,
    pub fundamental_amplitude: f64,
    pub thd_ratio: f64,
    pub thd_percent: f64,
    pub harmonic_rms: BTreeMap<u32, f64>,
}
impl From<&ThdResult> for ThdConfig {
    fn from(r: &ThdResult) -> Self {
        Self {
            fundamental_hz: r.fundamental_hz,
            steady_start_time: r.steady_start_time,
            cycle_count: r.cycle_count,
            min_harmonic: r.min_harmonic,
            max_harmonic: r.max_harmonic,
            resample_rate_hz: r.resample_rate_hz,
            antialias_strategy: if r.antialias_strategy.is_empty() {
                "cell_average_boxcar".into()
            } else {
                r.antialias_strategy.clone()
            },
        }
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PowerChannelSpec {
    pub power_signal_id: String,
    pub voltage_signal_id: String,
    pub current_signal_id: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StorageElementSpec {
    pub id: String,
    pub kind: String,
    pub signal_id: String,
    pub value: f64,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EnergyConfig {
    pub window: StatisticalWindow,
    pub inputs: Vec<PowerChannelSpec>,
    pub outputs: Vec<PowerChannelSpec>,
    pub losses: Vec<PowerChannelSpec>,
    pub storage: Vec<StorageElementSpec>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EnergyBreakdown {
    pub window_start: f64,
    pub window_end: f64,
    pub input_energy_j: f64,
    pub output_energy_j: f64,
    pub explicit_loss_energy_j: f64,
    pub stored_energy_start_j: f64,
    pub stored_energy_end_j: f64,
    pub delta_stored_energy_j: f64,
    pub balance_residual_j: f64,
    pub efficiency: f64,
}

/// Neumaier compensated summation for irregular steps and small harmonics on a DC offset.
#[derive(Default)]
struct Sum(f64, f64);
impl Sum {
    fn add(&mut self, x: f64) {
        let s = self.0;
        let t = s + x;
        self.1 += if s.abs() >= x.abs() {
            (s - t) + x
        } else {
            (x - t) + s
        };
        self.0 = t;
    }
    fn value(self) -> f64 {
        self.0 + self.1
    }
}
pub fn default_statistical_window(ds: &WaveformDataset) -> Option<StatisticalWindow> {
    if let Some(r) = &ds.analytical_reference {
        return Some(StatisticalWindow::new(r.window_start, r.window_end));
    }
    let (mut start, mut end) = (f64::NEG_INFINITY, f64::INFINITY);
    for s in &ds.signals {
        start = start.max(s.samples.first()?.time);
        end = end.min(s.samples.last()?.time);
    }
    (start.is_finite() && end.is_finite() && end > start)
        .then(|| StatisticalWindow::new(start, end))
}
pub(crate) fn interpolate(a: WaveformSample, b: WaveformSample, t: f64, analog: bool) -> f64 {
    if !analog {
        a.value
    } else if b.time <= a.time {
        b.value
    } else {
        a.value + (t - a.time) / (b.time - a.time) * (b.value - a.value)
    }
}
// A window includes the outgoing value at its start and the incoming value at its end.
fn slice(s: &SignalSeries, w: &StatisticalWindow, pointer: &str) -> Result<Vec<WaveformSample>> {
    let err = |code: &str, msg: &str| {
        Diagnostic::new(code, msg)
            .at(pointer)
            .signal(&s.descriptor.id)
    };
    let samples = &s.samples;
    if samples.is_empty() {
        return Err(err(
            "samples.empty",
            "Cannot compute metrics on an empty signal",
        ));
    }
    let (mut start, mut end) = (w.start_time, w.end_time);
    if !start.is_finite() || !end.is_finite() || start >= end {
        return Err(err(
            "window.invalid",
            "Expected a finite window with startTime < endTime",
        ));
    }
    let (lo, hi) = (samples[0].time, samples.last().unwrap().time);
    let slack = |x: f64| {
        if pointer == "/thd" {
            1e-13 * x.abs().max(1.)
        } else {
            0.
        }
    };
    if start + slack(lo) < lo || end - slack(hi) > hi {
        return Err(err(
            "window.out_of_range",
            "Window exceeds the sample domain",
        ));
    }
    start = start.max(lo);
    end = end.min(hi);
    if start >= end {
        return Err(err("window.invalid", "Zero duration"));
    }
    if !is_valid_signal_kind(&s.descriptor.kind) {
        return Err(err("kind.invalid", "Unsupported signal kind"));
    }
    let analog = s.descriptor.kind == "analog";
    let mut a = samples.partition_point(|p| p.time < start);
    let b = samples.partition_point(|p| p.time < end);
    if a > b || b >= samples.len() {
        return Err(err("window.invalid", "Unordered sample domain"));
    }
    let mut out = Vec::with_capacity(b - a + 2);
    let boundary = |t: f64, k: usize| WaveformSample {
        time: t,
        value: interpolate(samples[k.saturating_sub(1)], samples[k], t, analog),
        ..Default::default()
    };
    if samples[a].time == start {
        if samples[a].side == SampleSide::Left && a < b {
            a += 1;
        }
    } else {
        out.push(boundary(start, a));
    }
    out.extend_from_slice(&samples[a..b]);
    out.push(if samples[b].time == end {
        samples[b]
    } else {
        boundary(end, b)
    });
    Ok(out)
}
pub fn compute_signal_metrics(s: &SignalSeries, w: &StatisticalWindow) -> Result<SignalMetrics> {
    let points = slice(s, w, "/statisticalWindow")?;
    let mut y = Sum::default();
    let mut y2 = Sum::default();
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for p in &points {
        min = min.min(p.value);
        max = max.max(p.value);
    }
    for pair in points.windows(2) {
        let dt = pair[1].time - pair[0].time;
        if dt <= 0. {
            continue;
        }
        let (a, b) = (pair[0].value, pair[1].value);
        if s.descriptor.kind == "analog" {
            y.add(0.5 * (a + b) * dt);
            y2.add(0.5 * (a * a + b * b) * dt);
        } else {
            y.add(a * dt);
            y2.add(a * a * dt);
        }
    }
    let span = w.end_time - w.start_time;
    Ok(SignalMetrics {
        sample_count: points.len(),
        mean: y.value() / span,
        rms: (y2.value() / span).max(0.).sqrt(),
        min,
        max,
        rms_only: false,
    })
}
pub fn compute_dataset_metrics(
    ds: &WaveformDataset,
    w: &StatisticalWindow,
) -> Result<BTreeMap<String, SignalMetrics>> {
    ds.signals
        .iter()
        .map(|s| Ok((s.descriptor.id.clone(), compute_signal_metrics(s, w)?)))
        .collect()
}

fn bin_amplitude(cells: &[f64], bin: usize) -> f64 {
    let delta = TAU * bin as f64 / cells.len() as f64;
    let (sin, cos) = delta.sin_cos();
    let (mut u, mut v) = (1., 0.);
    let (mut re, mut im) = (Sum::default(), Sum::default());
    for (i, &x) in cells.iter().enumerate() {
        if i % 256 == 0 {
            (v, u) = (delta * i as f64).sin_cos();
        }
        re.add(x * u);
        im.add(-x * v);
        (u, v) = (u * cos - v * sin, v * cos + u * sin);
    }
    2. * re.value().hypot(im.value()) / cells.len() as f64
}
pub fn compute_thd(s: &SignalSeries, c: &ThdConfig) -> Result<ThdResult> {
    let err = |code: &str, key: &str, msg: &str| {
        Diagnostic::new(code, msg)
            .signal(&s.descriptor.id)
            .at(format!("/thd/{key}"))
    };
    let f = c.fundamental_hz;
    let rate = c.resample_rate_hz;
    let h = c.max_harmonic as usize;
    for (invalid, key) in [
        (!f.is_finite() || f <= 0., "fundamentalHz"),
        (!c.steady_start_time.is_finite(), "steadyStartTime"),
        (c.cycle_count == 0, "cycleCount"),
        (
            c.min_harmonic < 2 || c.min_harmonic > c.max_harmonic,
            "maxHarmonic",
        ),
        (!rate.is_finite() || rate < 0., "resampleRateHz"),
    ] {
        if invalid {
            return Err(err("thd.invalid_config", key, "Invalid THD configuration"));
        }
    }
    if c.antialias_strategy != "cell_average_boxcar" {
        return Err(err(
            "thd.invalid_strategy",
            "antialiasStrategy",
            "Expected cell_average_boxcar",
        ));
    }
    let spf = if rate == 0. {
        256usize.max(10 * h).max((20000. / f).ceil() as usize)
    } else {
        if rate <= 2. * h as f64 * f {
            return Err(err(
                "thd.aliasing_risk",
                "resampleRateHz",
                "Resample rate violates Nyquist margin",
            ));
        }
        (2 * h + 1).max((rate / f).round() as usize)
    };
    let points = slice(
        s,
        &StatisticalWindow::new(
            c.steady_start_time,
            c.steady_start_time + c.cycle_count as f64 / f,
        ),
        "/thd",
    )?;
    let start = points[0].time;
    let end = points.last().unwrap().time;
    let duration = end - start;
    let count = spf
        .checked_mul(c.cycle_count)
        .filter(|&n| n <= 32_000_000)
        .ok_or_else(|| {
            err(
                "thd.invalid_config",
                "resampleRateHz",
                "Resampling buffer too large",
            )
        })?;
    let mut cells = Vec::with_capacity(count);
    let mut seg = 0;
    let mut dc = Sum::default();
    let analog = s.descriptor.kind == "analog";
    for k in 0..count {
        let a = start + k as f64 * duration / count as f64;
        let b = if k + 1 == count {
            end
        } else {
            start + (k + 1) as f64 * duration / count as f64
        };
        let mut t = a;
        let mut area = Sum::default();
        while seg + 1 < points.len() && t < b {
            let (x, y) = (points[seg], points[seg + 1]);
            if y.time <= t || y.time <= x.time {
                seg += 1;
                continue;
            }
            let next = b.min(y.time);
            let value = if analog {
                0.5 * (interpolate(x, y, t, true) + interpolate(x, y, next, true))
            } else {
                x.value
            };
            area.add(value * (next - t));
            t = next;
            if y.time <= b {
                seg += 1;
            }
        }
        let avg = if b > a { area.value() / (b - a) } else { 0. };
        cells.push(avg);
        dc.add(avg);
    }
    let dc_offset = dc.value() / count as f64;
    let mut peak = dc_offset.abs();
    for x in &mut cells {
        peak = peak.max(x.abs());
        *x -= dc_offset;
    }
    let amplitude = bin_amplitude(&cells, c.cycle_count);
    let rms = amplitude / SQRT_2;
    if rms <= (1e-13 * peak).max(1e-15) {
        return Err(err(
            "thd.zero_fundamental",
            "fundamentalHz",
            "Fundamental RMS is effectively zero",
        ));
    }
    let mut power = Sum::default();
    let mut harmonic_rms = BTreeMap::new();
    for i in c.min_harmonic..=c.max_harmonic {
        let r = bin_amplitude(&cells, i as usize * c.cycle_count) / SQRT_2;
        power.add(r * r);
        harmonic_rms.insert(i, r);
    }
    let ratio = power.value().max(0.).sqrt() / rms;
    Ok(ThdResult {
        fundamental_hz: f,
        steady_start_time: start,
        window_start: start,
        window_end: end,
        cycle_count: c.cycle_count,
        min_harmonic: c.min_harmonic,
        max_harmonic: c.max_harmonic,
        resample_rate_hz: count as f64 / duration,
        resample_count: count,
        antialias_strategy: c.antialias_strategy.clone(),
        dc_offset,
        fundamental_rms: rms,
        fundamental_amplitude: amplitude,
        thd_ratio: ratio,
        thd_percent: ratio * 100.,
        harmonic_rms,
    })
}

pub fn compute_energy_breakdown(ds: &WaveformDataset, c: &EnergyConfig) -> Result<EnergyBreakdown> {
    let w = &c.window;
    let (a, b) = (w.start_time, w.end_time);
    if !a.is_finite() || !b.is_finite() || a >= b {
        return Err(Diagnostic::new("window.invalid", "Invalid energy window").at("/energy/window"));
    }
    let find = |id: &str| {
        ds.find_signal(id).ok_or_else(|| {
            Diagnostic::new("energy.missing_signal", "Missing energy signal").signal(id)
        })
    };
    let integrate = |channels: &[PowerChannelSpec]| -> Result<f64> {
        let mut total = Sum::default();
        for ch in channels {
            if !ch.power_signal_id.is_empty() {
                total.add(compute_signal_metrics(find(&ch.power_signal_id)?, w)?.mean * (b - a));
                continue;
            }
            if ch.voltage_signal_id.is_empty() || ch.current_signal_id.is_empty() {
                return Err(Diagnostic::new(
                    "energy.invalid_channel",
                    "Expected power or voltage/current pair",
                ));
            }
            let voltage = find(&ch.voltage_signal_id)?;
            let current = find(&ch.current_signal_id)?;
            let v = slice(voltage, w, "/energy/window")?;
            let i = slice(current, w, "/energy/window")?;
            // Walk both grids together; integrate the product of the two affine segments exactly.
            let (mut vi, mut ii) = (0, 0);
            let mut t = a;
            let mut sum = Sum::default();
            while t < b {
                while vi + 1 < v.len() && v[vi + 1].time <= t {
                    vi += 1;
                }
                while ii + 1 < i.len() && i[ii + 1].time <= t {
                    ii += 1;
                }
                if vi + 1 >= v.len() || ii + 1 >= i.len() {
                    break;
                }
                let end = v[vi + 1].time.min(i[ii + 1].time);
                let val = |x: &[WaveformSample], k: usize, analog: bool| {
                    let first = interpolate(x[k], x[k + 1], t, analog);
                    (first, interpolate(x[k], x[k + 1], end, analog) - first)
                };
                let (v0, dv) = val(&v, vi, voltage.descriptor.kind == "analog");
                let (i0, di) = val(&i, ii, current.descriptor.kind == "analog");
                sum.add((end - t) * (v0 * i0 + 0.5 * (v0 * di + i0 * dv) + (1. / 3.) * dv * di));
                t = end;
            }
            total.add(sum.value());
        }
        Ok(total.value())
    };
    let input = integrate(&c.inputs)?;
    let output = integrate(&c.outputs)?;
    let loss = integrate(&c.losses)?;
    let (mut initial, mut final_energy) = (Sum::default(), Sum::default());
    for st in &c.storage {
        let err = |code: &str| {
            Diagnostic::new(code, "Invalid storage element")
                .signal(&st.signal_id)
                .at("/energy/storage")
        };
        if !matches!(st.kind.as_str(), "capacitor" | "inductor") {
            return Err(err("energy.invalid_storage_kind"));
        }
        if !st.value.is_finite() || st.value < 0. {
            return Err(err("energy.invalid_storage_value"));
        }
        let points = slice(find(&st.signal_id)?, w, "/energy/window")?;
        let energy = |x: f64| 0.5 * st.value * x * x;
        initial.add(energy(points[0].value));
        final_energy.add(energy(points.last().unwrap().value));
    }
    let (start, end) = (initial.value(), final_energy.value());
    let delta = end - start;
    Ok(EnergyBreakdown {
        window_start: a,
        window_end: b,
        input_energy_j: input,
        output_energy_j: output,
        explicit_loss_energy_j: loss,
        stored_energy_start_j: start,
        stored_energy_end_j: end,
        delta_stored_energy_j: delta,
        balance_residual_j: input - output - loss - delta,
        efficiency: if input > 0. { output / input } else { 0. },
    })
}
