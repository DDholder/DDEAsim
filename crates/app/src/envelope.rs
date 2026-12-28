use super::*;

const LEVELS: [usize; 3] = [16, 256, 4096];
#[derive(Debug, Default, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeBucket {
    pub t_start: f64,
    pub t_end: f64,
    pub v_min: f64,
    pub v_max: f64,
    pub v_entry: f64,
    pub v_exit: f64,
}
impl EnvelopeBucket {
    fn point(s: WaveformSample) -> Self {
        Self {
            t_start: s.time,
            t_end: s.time,
            v_min: s.value,
            v_max: s.value,
            v_entry: s.value,
            v_exit: s.value,
        }
    }
    fn extend(&mut self, other: Self) {
        self.t_end = other.t_end;
        self.v_min = self.v_min.min(other.v_min);
        self.v_max = self.v_max.max(other.v_max);
        self.v_exit = other.v_exit;
    }
}
#[derive(Debug, Default, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct JumpMarker {
    pub time: f64,
    pub left_value: f64,
    pub right_value: f64,
}
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeSignalFrame {
    pub descriptor: SignalDescriptor,
    pub buckets: Vec<EnvelopeBucket>,
    pub jump_markers: Vec<JumpMarker>,
}
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeFrame {
    pub view_start: f64,
    pub view_end: f64,
    pub verified_prefix_d: u64,
    pub last_commit_s: u64,
    pub is_complete: bool,
    pub has_gap: bool,
    pub has_partial_tail: bool,
    pub signals: Vec<EnvelopeSignalFrame>,
}
#[derive(Debug, Default)]
struct SignalCache {
    samples: Vec<WaveformSample>,
    jumps: Vec<JumpMarker>,
    levels: [Vec<EnvelopeBucket>; 3],
}
impl SignalCache {
    fn append(&mut self, s: WaveformSample) {
        if !s.time.is_finite() || !s.value.is_finite() {
            return;
        }
        if let Some(prev) = self.samples.last() {
            if s.time < prev.time {
                return;
            }
            if prev.time == s.time && prev.side == SampleSide::Left && s.side == SampleSide::Right {
                self.jumps.push(JumpMarker {
                    time: s.time,
                    left_value: prev.value,
                    right_value: s.value,
                });
            }
        }
        let i = self.samples.len();
        self.samples.push(s);
        for (level, factor) in self.levels.iter_mut().zip(LEVELS) {
            if i.is_multiple_of(factor) {
                level.push(EnvelopeBucket::point(s))
            } else {
                level[i / factor].extend(EnvelopeBucket::point(s))
            }
        }
    }
    fn range(&self, mut i: usize, end: usize) -> EnvelopeBucket {
        let mut bucket = EnvelopeBucket::point(self.samples[i]);
        while i < end {
            let level = LEVELS
                .iter()
                .rposition(|&n| i.is_multiple_of(n) && end - i >= n);
            if let Some(l) = level {
                let n = LEVELS[l];
                bucket.extend(self.levels[l][i / n]);
                i += n;
            } else {
                bucket.extend(EnvelopeBucket::point(self.samples[i]));
                i += 1;
            }
        }
        bucket
    }
    fn view(
        &self,
        descriptor: &SignalDescriptor,
        start: f64,
        end: f64,
        width: usize,
    ) -> EnvelopeSignalFrame {
        let mut out = EnvelopeSignalFrame {
            descriptor: descriptor.clone(),
            ..Default::default()
        };
        if !(start.is_finite() && end.is_finite() && end > start) {
            return out;
        }
        let a = self.jumps.partition_point(|j| j.time < start);
        let b = self.jumps.partition_point(|j| j.time <= end);
        out.jump_markers.extend_from_slice(&self.jumps[a..b]);
        let samples = &self.samples;
        let mut i = samples.partition_point(|s| s.time < start);
        let stop = samples.partition_point(|s| s.time <= end);
        if i == stop {
            if i > 0 && i < samples.len() {
                let (a, b) = (samples[i - 1], samples[i]);
                let eval = |t| {
                    if descriptor.kind == "analog" {
                        a.value + (t - a.time) / (b.time - a.time) * (b.value - a.value)
                    } else {
                        a.value
                    }
                };
                let (x, y) = (eval(start), eval(end));
                out.buckets.push(EnvelopeBucket {
                    t_start: start,
                    t_end: end,
                    v_min: x.min(y),
                    v_max: x.max(y),
                    v_entry: x,
                    v_exit: y,
                });
            }
        } else if stop - i <= 4096 || width > stop - i {
            let scale = width as f64 / (end - start);
            let mut col = usize::MAX;
            for &s in &samples[i..stop] {
                let c = (((s.time - start) * scale) as usize).min(width - 1);
                let point = EnvelopeBucket::point(s);
                if c != col {
                    out.buckets.push(point);
                    col = c;
                } else {
                    out.buckets.last_mut().unwrap().extend(point);
                }
            }
        } else {
            let dt = (end - start) / width as f64;
            for c in 1..=width {
                let next = if c == width {
                    stop
                } else {
                    i + samples[i..stop].partition_point(|s| s.time < start + c as f64 * dt)
                };
                if next > i {
                    out.buckets.push(self.range(i, next));
                    i = next;
                }
                if i == stop {
                    break;
                }
            }
        }
        out
    }
}
#[derive(Debug, Default)]
pub struct MultiResEnvelopeCache {
    timescale: Timescale,
    descriptors: Vec<SignalDescriptor>,
    signals: Vec<SignalCache>,
    status: EnvelopeFrame,
}
impl MultiResEnvelopeCache {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn configure(&mut self, ts: &Timescale, descriptors: &[SignalDescriptor]) {
        self.clear();
        self.timescale = ts.clone();
        self.descriptors = descriptors.to_vec();
        self.signals
            .resize_with(descriptors.len(), Default::default);
    }
    pub fn ingest_dataset(&mut self, ds: &WaveformDataset) {
        self.clear();
        self.timescale = ds.timescale.clone();
        for series in &ds.signals {
            self.ingest_signal(series)
        }
    }
    pub fn ingest_signal(&mut self, series: &SignalSeries) {
        let i = self
            .descriptors
            .iter()
            .position(|d| d.id == series.descriptor.id)
            .unwrap_or_else(|| {
                self.descriptors.push(series.descriptor.clone());
                self.signals.push(Default::default());
                self.signals.len() - 1
            });
        self.append_samples(i, &series.samples);
    }
    pub fn append_sample(&mut self, i: usize, s: WaveformSample) {
        self.signals[i].append(s);
    }
    pub fn append_samples(&mut self, i: usize, samples: &[WaveformSample]) {
        let sig = &mut self.signals[i];
        sig.samples.reserve(samples.len());
        for &s in samples {
            sig.append(s)
        }
    }
    pub fn set_run_status(&mut self, d: u64, s: u64, complete: bool, gap: bool, partial: bool) {
        self.status = EnvelopeFrame {
            verified_prefix_d: d,
            last_commit_s: s,
            is_complete: complete,
            has_gap: gap,
            has_partial_tail: partial,
            ..Default::default()
        };
    }
    pub fn build_screen_envelope(
        &self,
        view_start: f64,
        view_end: f64,
        width: usize,
    ) -> EnvelopeFrame {
        self.build_screen_envelope_for(view_start, view_end, width, |_| true)
    }
    /// 筛选在生成像素桶之前完成。多台示波器共用金字塔缓存，各自只读取已接线的信号。
    pub fn build_screen_envelope_for(
        &self,
        view_start: f64,
        view_end: f64,
        width: usize,
        include: impl Fn(&str) -> bool,
    ) -> EnvelopeFrame {
        EnvelopeFrame {
            view_start,
            view_end,
            signals: self
                .signals
                .iter()
                .zip(&self.descriptors)
                .filter(|(_, d)| include(&d.id))
                .map(|(s, d)| s.view(d, view_start, view_end, width.max(1)))
                .collect(),
            ..self.status.clone()
        }
    }
    pub fn raw_samples(&self, i: usize) -> &[WaveformSample] {
        &self.signals[i].samples
    }
    pub fn jump_markers(&self, i: usize) -> &[JumpMarker] {
        &self.signals[i].jumps
    }
    pub fn pyramid_level_size(&self, i: usize, n: usize) -> usize {
        self.signals[i].levels[LEVELS
            .iter()
            .position(|&x| x == n)
            .expect("invalid pyramid bin factor")]
        .len()
    }
    pub fn signal_count(&self) -> usize {
        self.signals.len()
    }
    pub fn descriptors(&self) -> &[SignalDescriptor] {
        &self.descriptors
    }
    pub fn timescale(&self) -> &Timescale {
        &self.timescale
    }
    pub fn time_bounds(&self) -> Option<(f64, f64)> {
        self.signals
            .iter()
            .filter_map(|s| Some((s.samples.first()?.time, s.samples.last()?.time)))
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    }
}

// Explicit little-endian sections; no assumptions about Rust struct padding or alignment.
pub fn serialize_envelope_buffer(f: &EnvelopeFrame) -> Vec<u8> {
    let count = |n: usize| u32::try_from(n).expect("DDEAENV1 count overflow");
    let mut out = Vec::new();
    out.extend_from_slice(b"DDEAENV1");
    out.extend(1u32.to_le_bytes());
    out.extend(count(f.signals.len()).to_le_bytes());
    out.extend(f.view_start.to_le_bytes());
    out.extend(f.view_end.to_le_bytes());
    out.extend(f.verified_prefix_d.to_le_bytes());
    out.extend(f.last_commit_s.to_le_bytes());
    let flags = f.is_complete as u32 | (f.has_gap as u32) << 1 | (f.has_partial_tail as u32) << 2;
    for n in [
        flags,
        count(f.signals.iter().map(|s| s.buckets.len()).sum()),
        count(f.signals.iter().map(|s| s.jump_markers.len()).sum()),
        0,
    ] {
        out.extend(n.to_le_bytes());
    }
    let (mut b, mut j) = (0, 0);
    for s in &f.signals {
        for (v, n) in [(&s.descriptor.id, 64), (&s.descriptor.unit, 16)] {
            let len = v.len().min(n - 1);
            out.extend_from_slice(&v.as_bytes()[..len]);
            out.resize(out.len() + n - len, 0);
        }
        out.extend([
            encode_signal_kind(&s.descriptor.kind),
            s.descriptor.quantity as u8,
            0,
            0,
        ]);
        let nb = count(s.buckets.len());
        let nj = count(s.jump_markers.len());
        for n in [b, nb, j, nj, 0] {
            out.extend(n.to_le_bytes());
        }
        b += nb;
        j += nj;
    }
    for p in f.signals.iter().flat_map(|s| &s.buckets) {
        for x in [p.t_start, p.t_end, p.v_min, p.v_max, p.v_entry, p.v_exit] {
            out.extend(x.to_le_bytes());
        }
    }
    for p in f.signals.iter().flat_map(|s| &s.jump_markers) {
        for x in [p.time, p.left_value, p.right_value] {
            out.extend(x.to_le_bytes());
        }
    }
    out
}
pub fn deserialize_envelope_buffer(data: &[u8]) -> Result<EnvelopeFrame> {
    let err = |s: &str| Diagnostic::new(&format!("envelope.{s}"), format!("DDEAENV1: {s}"));
    if data.len() < 64 {
        return Err(err("truncated_header"));
    }
    if &data[..8] != b"DDEAENV1" {
        return Err(err("invalid_magic"));
    }
    if u32_at(data, 8) != 1 {
        return Err(err("unsupported_version"));
    }
    let n = u32_at(data, 12) as usize;
    let flags = u32_at(data, 48);
    let nb = u32_at(data, 52) as usize;
    let nj = u32_at(data, 56) as usize;
    let size = |start: usize, count: usize, stride: usize| {
        count
            .checked_mul(stride)
            .and_then(|x| x.checked_add(start))
            .ok_or_else(|| err("size_overflow"))
    };
    let bo = size(64, n, 104)?;
    let jo = size(bo, nb, 48)?;
    if size(jo, nj, 24)? > data.len() {
        return Err(err("truncated_payload"));
    }
    let mut out = EnvelopeFrame {
        view_start: f64_at(data, 16),
        view_end: f64_at(data, 24),
        verified_prefix_d: u64_at(data, 32),
        last_commit_s: u64_at(data, 40),
        is_complete: flags & 1 != 0,
        has_gap: flags & 2 != 0,
        has_partial_tail: flags & 4 != 0,
        signals: vec![],
    };
    for row in data[64..bo].chunks_exact(104) {
        let id = cstr(&row[..64]);
        let kind = decode_signal_kind(row[80]);
        let quantity = SignalQuantity::decode(row[81])
            .filter(|_| !kind.is_empty())
            .ok_or_else(|| err("invalid_descriptor"))?;
        let mut sig = EnvelopeSignalFrame {
            descriptor: SignalDescriptor {
                name: id.clone(),
                id,
                kind: kind.into(),
                quantity,
                unit: cstr(&row[64..80]),
            },
            ..Default::default()
        };
        let slice = |offset, limit| {
            let a = u32_at(row, offset) as usize;
            let b = size(a, u32_at(row, offset + 4) as usize, 1)?;
            if b > limit {
                Err(err("invalid_slice"))
            } else {
                Ok(a..b)
            }
        };
        for i in slice(84, nb)? {
            let x = &data[bo + 48 * i..];
            sig.buckets.push(EnvelopeBucket {
                t_start: f64_at(x, 0),
                t_end: f64_at(x, 8),
                v_min: f64_at(x, 16),
                v_max: f64_at(x, 24),
                v_entry: f64_at(x, 32),
                v_exit: f64_at(x, 40),
            });
        }
        for i in slice(92, nj)? {
            let x = &data[jo + 24 * i..];
            sig.jump_markers.push(JumpMarker {
                time: f64_at(x, 0),
                left_value: f64_at(x, 8),
                right_value: f64_at(x, 16),
            });
        }
        out.signals.push(sig);
    }
    Ok(out)
}
