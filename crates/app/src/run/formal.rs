use super::*;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexBlock {
    block_seq: u64,
    file: String,
    commit_seq_start: u64,
    commit_seq_end: u64,
    sample_count: Option<u32>,
    crc32: Option<u32>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    schema_version: String,
    published_seq: u64,
    #[serde(default)]
    blocks: Vec<IndexBlock>,
}
fn index(path: &Path) -> Option<Index> {
    let v: Index = serde_json::from_value(read_json(path).ok()?).ok()?;
    let mut seen = BTreeSet::new();
    (v.schema_version == "1.0"
        && v.blocks.iter().all(|b| {
            b.block_seq > 0
                && seen.insert(b.block_seq)
                && !b.file.trim().is_empty()
                && b.commit_seq_end >= b.commit_seq_start
        }))
    .then_some(v)
}
fn dictionary(path: &Path) -> Option<WaveformDataset> {
    let v = read_json(path).ok()?;
    if v["schemaVersion"] != "1.0" {
        return None;
    }
    let mut ds = WaveformDataset {
        timescale: timescale(&v["timescale"]).ok()?,
        ..Default::default()
    };
    let mut seen = BTreeSet::new();
    for (i, s) in v["signals"].as_array()?.iter().enumerate() {
        let descriptor = descriptor(s, i).ok()?;
        if !seen.insert(descriptor.id.clone()) {
            return None;
        }
        ds.signals.push(SignalSeries {
            descriptor,
            samples: vec![],
        });
    }
    Some(ds)
}

/// Stage one block until its entire payload and all cross-block sample pairs validate.
fn block(
    out: &mut RunDirectoryResult,
    path: &Path,
    index: Option<&IndexBlock>,
) -> Option<Vec<usize>> {
    let data = fs::read(path).ok()?;
    let d = &data[..];
    if d.len() < 64
        || &d[..8] != b"DDEAWAV1"
        || u32_at(d, 8) != 1
        || compute_crc32(&d[..60]) != u32_at(d, 60)
    {
        return None;
    }
    let start = u64_at(d, 24);
    let end = u64_at(d, 32);
    let count = u32_at(d, 44);
    let crc = u32_at(d, 48);
    if u64_at(d, 16) != out.verified_block_count + 1
        || out.verified_wave_seq.checked_add(1)? != start
        || end < start
        || u32_at(d, 40) as usize != out.dataset.signals.len()
        || d.len() != 64 + count as usize * 24
        || compute_crc32(&d[64..]) != crc
    {
        return None;
    }
    if let Some(b) = index
        && (b.file != path.file_name()?.to_str()?
            || b.commit_seq_start != start
            || b.commit_seq_end != end
            || b.sample_count.is_some_and(|v| v != count)
            || b.crc32.is_some_and(|v| v != crc))
    {
        return None;
    }
    let mut staged: Vec<Vec<WaveformSample>> = vec![vec![]; out.dataset.signals.len()];
    for row in d[64..].chunks_exact(24) {
        let i = u32_at(row, 0) as usize;
        let side = SampleSide::decode(row[4]);
        let time = f64_at(row, 8);
        let value = f64_at(row, 16);
        if row[4] > 2 || !time.is_finite() || time < 0. || !value.is_finite() {
            return None;
        }
        let dst = staged.get_mut(i)?;
        let prev = dst.last().or_else(|| out.dataset.signals[i].samples.last());
        if let Some(p) = prev.filter(|p| p.side == SampleSide::Left) {
            if side != SampleSide::Right || p.time != time {
                return None;
            }
        } else if side == SampleSide::Right || prev.is_some_and(|p| p.time >= time) {
            return None;
        }
        dst.push(WaveformSample { side, time, value });
    }
    let counts = out
        .dataset
        .signals
        .iter_mut()
        .zip(staged)
        .map(|(s, mut pts)| {
            let n = s.samples.len();
            s.samples.append(&mut pts);
            n
        })
        .collect();
    out.has_partial_tail |= u32_at(d, 12) & 2 != 0;
    out.verified_wave_seq = end;
    out.verified_block_count += 1;
    Some(counts)
}
fn gap(out: &mut RunDirectoryResult, code: &str, msg: &str) {
    out.wave_gap_detected = true;
    out.first_gap_block_seq = Some(out.verified_block_count + 1);
    out.push("error", code, msg);
}
fn blocks(
    out: &mut RunDirectoryResult,
    waves: &Path,
    index: Option<&Index>,
) -> Vec<(u64, Vec<usize>)> {
    let mut paths = fs::read_dir(waves)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let n = name
                .to_str()?
                .strip_prefix("block_")?
                .strip_suffix(".bin")?
                .parse::<u64>()
                .ok()?;
            (n > 0).then(|| (n, entry.path()))
        })
        .collect::<Vec<_>>();
    paths.sort();
    let mut saved = vec![];
    let mut indexed = BTreeMap::new();
    if let Some(ix) = index {
        for b in &ix.blocks {
            if b.commit_seq_start <= ix.published_seq {
                indexed.insert(b.block_seq, b);
            }
        }
    }
    for (seq, path) in paths {
        if seq != out.verified_block_count + 1 {
            gap(out, "run.wave_gap", "Wave block sequence gap");
            break;
        }
        let first = out.verified_wave_seq.saturating_add(1);
        let Some(counts) = block(out, &path, indexed.remove(&seq)) else {
            gap(
                out,
                "run.wave_block_corrupt",
                &format!("Invalid block {}", path.display()),
            );
            break;
        };
        saved.push((first, counts));
    }
    if !out.wave_gap_detected {
        if out
            .dataset
            .signals
            .iter()
            .any(|s| s.samples.last().is_some_and(|p| p.side == SampleSide::Left))
        {
            gap(
                out,
                "run.wave_block_corrupt",
                "Unpaired left sample at end of stream",
            );
        } else if !indexed.is_empty() {
            gap(out, "run.wave_gap", "Index references missing block");
        }
    }
    saved
}
fn event(out: &mut RunDirectoryResult, mut v: Value) -> Option<bool> {
    if !v.is_object() {
        return None;
    }
    if v["recordType"] == "coverage" {
        out.verified_event_seq = out.verified_event_seq.max(v["coveredCommitSeq"].as_u64()?);
        return Some(true);
    }
    if v.get("recordType").is_some_and(|k| k != "event") {
        return None;
    }
    let dt = out.dataset.timescale.tick_seconds;
    if v.get("time").is_none() {
        v["time"] = json!(v["tick"].as_u64()? as f64 * dt);
    }
    if v["time"].as_f64()? < 0. || v["stableId"].as_str()?.trim().is_empty() {
        return None;
    }
    if v.get("tick").is_none() {
        v["tick"] = json!((v["time"].as_f64()? / dt).round() as u64);
    }
    let marker = if let Some(seq) = v.get("commitSeq") {
        Some(seq.as_u64()?)
    } else {
        None
    };
    let rec = serde_json::from_value(v).ok()?;
    out.dataset.events.push(rec);
    if let Some(n) = marker {
        out.verified_event_seq = out.verified_event_seq.max(n);
    }
    Some(marker.is_some())
}
fn events(out: &mut RunDirectoryResult) {
    let path = out.run_dir.join("events.jsonl");
    let mut marker = false;
    if path.is_file() {
        out.events_path = Some(path.clone());
        let Ok(bytes) = fs::read(path) else {
            out.push("error", "run.events_corrupt", "Cannot read events");
            return;
        };
        let mut lines = bytes
            .split(|&b| b == b'\n')
            .filter(|l| !l.trim_ascii().is_empty())
            .peekable();
        while let Some(line) = lines.next() {
            let v = ddea_project::parse_json(line).ok();
            let unknown = v.as_ref().is_some_and(|v| {
                v["recordType"]
                    .as_str()
                    .is_some_and(|s| !matches!(s, "coverage" | "event"))
            });
            if let Some(mark) = v.and_then(|v| event(out, v)) {
                marker |= mark;
            } else {
                if !unknown && lines.peek().is_none() {
                    out.events_truncated_tail = true;
                    out.push(
                        "warning",
                        "run.events_truncated_tail",
                        "Truncated event line",
                    );
                } else {
                    out.push("error", "run.events_corrupt", "Invalid event record");
                }
                break;
            }
        }
    }
    if !marker
        && out.manifest.status == "completed"
        && !out.events_truncated_tail
        && !out.index_invalid
        && !out.wave_gap_detected
    {
        out.verified_event_seq = out.verified_wave_seq;
    }
}
pub(super) fn load(out: &mut RunDirectoryResult) {
    out.has_waveforms = true;
    let waves = out.run_dir.join("waves");
    if waves.is_dir() {
        out.waves_dir = Some(waves.clone());
    }
    if let Some(ds) = dictionary(&waves.join("dictionary.json")) {
        out.dataset = ds;
    } else {
        out.dictionary_invalid = true;
        out.push("error", "run.dictionary_invalid", "Invalid wave dictionary");
    }
    out.dataset.fixture_id = out.manifest.run_id.clone();
    let ix_path = waves.join("index.json");
    let ix = index(&ix_path);
    if ix_path.is_file() && ix.is_none() {
        out.index_invalid = true;
        out.push("error", "run.index_invalid", "Invalid wave index");
    }
    let saved = if out.dictionary_invalid {
        vec![]
    } else {
        blocks(out, &waves, ix.as_ref())
    };
    events(out);
    let metrics = out.run_dir.join("metrics.json");
    if metrics.is_file() {
        out.metrics_path = Some(metrics.clone());
        match load_metrics_json(&metrics) {
            Ok(m) => out.recorded_metrics = Some(m),
            Err(d) => out.diagnostics.push(d.into()),
        }
    }
    out.indexed_seq = if out.index_invalid {
        0
    } else {
        ix.map_or(out.verified_wave_seq, |i| i.published_seq)
    };
    let mut d = out
        .verified_wave_seq
        .min(out.verified_event_seq)
        .min(out.indexed_seq);
    if let Some(s) = out.last_commit_s
        && d > s
    {
        d = s;
        out.push(
            "error",
            "run.prefix_exceeds_s",
            "Verified prefix exceeds lastCommitSeq",
        );
    }
    out.verified_prefix_d = d;
    for (first, counts) in saved.into_iter().rev() {
        if first <= d {
            break;
        }
        for (s, n) in out.dataset.signals.iter_mut().zip(counts) {
            s.samples.truncate(n);
        }
    }
    out.is_complete = out.manifest.status == "completed"
        && !out.wave_gap_detected
        && !out.events_truncated_tail
        && !out.diagnostics_truncated_tail
        && !out.dictionary_invalid
        && !out.index_invalid
        && out.snapshot_valid
        && out.clean()
        && out.last_commit_s == Some(d)
        && out.verified_wave_seq == d;
}
