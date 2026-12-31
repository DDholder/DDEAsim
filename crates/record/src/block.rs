//! P2 block codec. Both publication and recovery derive the canonical index
//! and event bytes from the frames, never trusting offsets from the disk.
use anyhow::{Context, Result, ensure};
use ddea_project::canonical_json;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

fn check_commit(frame: &Value, previous: u64) -> Result<()> {
    ensure!(
        previous != u64::MAX && frame["s"].as_u64() == Some(previous + 1),
        "recorder: non-contiguous commit"
    );
    Ok(())
}

pub(crate) fn validate(frame: &Value, previous: u64) -> Result<()> {
    check_commit(frame, previous)?;
    // serde_json::Value cannot hold NaN or infinity: conversion from an
    // invalid float yields null. Do not record that as a valid signal.
    ensure!(
        frame["time"].is_number()
            && frame["microstep"].is_u64()
            && frame["values"]
                .as_object()
                .is_some_and(|values| values.values().all(|v| !v.is_null()))
            && frame["events"].is_array(),
        "recorder: invalid frame"
    );
    for event in frame["events"].as_array().unwrap() {
        ensure!(
            event.get("left").is_some()
                && event.get("right").is_some()
                && event["source"].is_string(),
            "recorder: invalid event"
        );
    }
    Ok(())
}

// FNV-1a detects corruption, not malicious re-signing of the entire record.
fn checksum(data: &[u8]) -> u64 {
    data.iter().fold(14695981039346656037, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(1099511628211)
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Cursor {
    block: u64,
    pub(crate) last: u64,
    event_offset: u64,
}

impl Default for Cursor {
    fn default() -> Self {
        Self {
            block: 1,
            last: 0,
            event_offset: 0,
        }
    }
}

struct Encoded {
    wave: String,
    events: String,
    index: String,
    next: Cursor,
}

// Keep the trace arrays borrowed and use nlohmann's sorted key order.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Wave<'a> {
    block: u64,
    dictionary_version: u32,
    frames: &'a [Value],
    signals: BTreeMap<&'a str, Option<&'a Value>>,
    time_unit: &'static str,
    version: u32,
}

fn encode(
    frames: &[Value],
    start: Cursor,
    check: impl Fn(&Value, u64) -> Result<()>,
) -> Result<Encoded> {
    ensure!(!frames.is_empty(), "recorder: empty block");
    let mut signals = BTreeMap::new();
    let mut events = String::new();
    let mut last = start.last;
    let mut count = 0_u64;
    for frame in frames {
        check(frame, last)?;
        last += 1;
        let units = &frame["units"];
        for name in frame["values"].as_object().unwrap().keys() {
            // 借用帧内的名称和单位。显式单位覆盖旧值，缺失时沿用，首次缺失记为 null。
            if let Some(unit) = units.get(name) {
                signals.insert(name.as_str(), Some(unit));
            } else {
                signals.entry(name.as_str()).or_default();
            }
        }
        for (ordinal, event) in frame["events"].as_array().unwrap().iter().enumerate() {
            // 事件可能携带大块控制状态。保留原字段的排序，只覆盖记录层的关联字段。
            let mut row = BTreeMap::new();
            for (key, value) in event.as_object().unwrap() {
                row.insert(key.as_str(), value);
            }
            for key in ["s", "time"] {
                row.insert(key, &frame[key]);
            }
            // 统一控制任务带独立微步，不能用承载事件的采样帧微步覆盖。
            if !(event["microstep"].is_u64()
                && event["tick"].is_u64()
                && event["clockId"].is_string()
                && event["sequence"].is_u64()
                && event["inputs"].is_object()
                && event["state"].is_object())
            {
                row.insert("microstep", &frame["microstep"]);
            }
            let index = Value::from(ordinal);
            row.insert("eventIndex", &index);
            events.push_str(&canonical_json(&row));
            events.push('\n');
            count += 1;
        }
    }
    let wave = canonical_json(&Wave {
        block: start.block,
        dictionary_version: 1,
        frames,
        signals,
        time_unit: "s",
        version: 1,
    });
    let first = start.last + 1;
    let index = canonical_json(&json!({
        "version": 1, "block": start.block, "first": first, "last": last,
        "waveBytes": wave.len(), "waveFnv1a64": checksum(wave.as_bytes()),
        "events": {"first": first, "last": last, "count": count,
                   "offset": start.event_offset, "bytes": events.len(), "fnv1a64": checksum(events.as_bytes())}
    }));
    let next = Cursor {
        block: start
            .block
            .checked_add(1)
            .context("recorder: block overflow")?,
        last,
        event_offset: start
            .event_offset
            .checked_add(events.len() as u64)
            .context("recorder: offset overflow")?,
    };
    Ok(Encoded {
        wave,
        events,
        index,
        next,
    })
}

struct Paths {
    wave: PathBuf,
    index: PathBuf,
    events: PathBuf,
}

impl Paths {
    fn new(dir: &Path, block: u64) -> Self {
        let waves = dir.join("waves");
        Self {
            wave: waves.join(format!("{block}.json")),
            index: waves.join(format!("{block}.index.json")),
            events: dir.join("events.jsonl"),
        }
    }
}

fn absent(path: &Path) -> bool {
    matches!(path.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound)
}

pub(crate) fn initialize(dir: &Path) -> Result<()> {
    let events = dir.join("events.jsonl");
    ensure!(
        dir.is_dir() && absent(&events),
        "recorder: expected a fresh run directory"
    );
    fs::create_dir(dir.join("waves")).context("recorder: expected a fresh run directory")?;
    write_new(&events, b"")
}

pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file =
        File::create_new(path).with_context(|| format!("Cannot create {}", path.display()))?;
    file.write_all(bytes)?;
    file.flush()?;
    Ok(())
}

pub(crate) fn publish_file(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    write_new(&tmp, data)?;
    verify_bytes(&tmp, data, 0, false)?;
    ensure!(absent(path), "recorder: output path occupied");
    fs::rename(tmp, path)?;
    Ok(())
}

fn regular_len(path: &Path) -> Result<u64> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file(), "recorder: missing data");
    Ok(meta.len())
}

fn verify_bytes(path: &Path, expected: &[u8], offset: u64, allow_suffix: bool) -> Result<()> {
    let len = regular_len(path)?;
    let end = offset
        .checked_add(expected.len() as u64)
        .context("recorder: offset overflow")?;
    ensure!(
        len == end || (allow_suffix && len >= end),
        "recorder: incorrect size"
    );
    let mut file = File::open(path)?;
    if expected.is_empty() {
        return Ok(());
    }
    if offset != 0 {
        file.seek(SeekFrom::Start(offset))?;
    }
    let mut buf = [0_u8; 16384];
    for part in expected.chunks(buf.len()) {
        file.read_exact(&mut buf[..part.len()])?;
        ensure!(
            &buf[..part.len()] == part,
            "recorder: data verification failed"
        );
    }
    Ok(())
}

pub(crate) fn publish(dir: &Path, start: Cursor, frames: Vec<Value>) -> Result<Cursor> {
    let paths = Paths::new(dir, start.block);
    // Recorder::admit 已完整校验，值移交写线程后不再修改。仍核对块间序号。
    let data = encode(&frames, start, check_commit)?;
    ensure!(
        regular_len(&paths.events)? == start.event_offset,
        "recorder: event log changed"
    );
    write_new(&paths.wave, data.wave.as_bytes())?;
    if !data.events.is_empty() {
        let mut log = OpenOptions::new().append(true).open(&paths.events)?;
        log.write_all(data.events.as_bytes())?;
        log.flush()?;
    }
    verify_bytes(&paths.wave, data.wave.as_bytes(), 0, false)?;
    if data.events.is_empty() {
        // 空块没有事件字节可比。仍需确认日志长度未变且可读可追加，不能吞掉写入故障。
        ensure!(
            regular_len(&paths.events)? == start.event_offset,
            "recorder: event log changed"
        );
        OpenOptions::new()
            .read(true)
            .append(true)
            .open(&paths.events)?;
    } else {
        verify_bytes(
            &paths.events,
            data.events.as_bytes(),
            start.event_offset,
            false,
        )?;
    }
    // Unindexed crash debris is deliberately invisible to prefix readers.
    publish_file(&paths.index, data.index.as_bytes())?;
    Ok(data.next)
}

fn read_block(dir: &Path, start: Cursor) -> Result<(Cursor, Vec<Value>)> {
    let paths = Paths::new(dir, start.block);
    // 先读索引，避免触碰未发布的波形。v1 索引只有固定键、版本号和 11 个
    // 至多 20 位的非负整数，512 字节能容纳所有合法取值，不按磁盘声明分配。
    let mut index = [0_u8; 512];
    let len = regular_len(&paths.index)?;
    ensure!(len <= index.len() as u64, "recorder: incorrect size");
    let index = &mut index[..len as usize];
    File::open(&paths.index)?.read_exact(index)?;
    regular_len(&paths.wave)?;
    let bytes = fs::read(&paths.wave)?;
    let mut wave: Value = serde_json::from_slice(&bytes)?;
    let frames = wave
        .get_mut("frames")
        .and_then(Value::as_array_mut)
        .context("recorder: missing frames")?;
    let data = encode(frames, start, validate)?;
    ensure!(
        index == data.index.as_bytes(),
        "recorder: data verification failed"
    );
    ensure!(bytes == data.wave.as_bytes(), "recorder: noncanonical wave");
    verify_bytes(
        &paths.events,
        data.events.as_bytes(),
        start.event_offset,
        true,
    )?;
    Ok((data.next, std::mem::take(frames)))
}

pub(crate) fn verified_blocks(dir: &Path) -> impl Iterator<Item = Vec<Value>> {
    let mut cursor = Cursor::default();
    std::iter::from_fn(move || {
        let (next, frames) = read_block(dir, cursor).ok()?;
        cursor = next;
        Some(frames)
    })
    .fuse()
}
