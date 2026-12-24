//! Read-only DDEA shared-memory preview. Header, signal, slot and sample
//! lengths are wire constants, not the sizes of Rust's decoded structures.
#![allow(clippy::result_large_err)] // The public API returns one full RunDiagnosticEntry.
use crate::{
    MultiResEnvelopeCache, RunDiagnosticEntry, SampleSide, SignalDescriptor, SignalQuantity,
    Timescale, WaveformSample, compute_crc32, cstr, decode_signal_kind, f64_at,
    is_canonical_si_unit, is_quantity_unit_compatible, normalize_si_unit, u32_at, u64_at,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering, fence},
    },
};

pub const SHM_MAGIC: u32 = 0x41454444;
pub const SHM_VERSION_MAJOR: u16 = 1;
pub const SHM_VERSION_MINOR: u16 = 0;
pub const SHM_HEADER_SIZE: usize = 128;
pub const SHM_SIGNAL_SIZE: usize = 88;
pub const SHM_BLOCK_HEADER_SIZE: usize = 64;
pub const SHM_SAMPLE_SIZE: usize = 24;
pub const SHM_FLAG_BACKPRESSURE: u32 = 1;
pub const SHM_FLAG_TAIL_FLUSHED: u32 = 2;
pub const BLOCK_FLAG_PARTIAL_TAIL: u32 = 1;
const FLAGS: usize = 24;
const COMMITTED: usize = 40;
const VERIFIED: usize = 48;
const WRITE_INDEX: usize = 56;
const PRODUCER: usize = 64;

type ShmResult<T> = Result<T, RunDiagnosticEntry>;
fn error(code: &str, message: impl Into<String>) -> RunDiagnosticEntry {
    RunDiagnosticEntry::new("error", code, message)
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[repr(u64)]
pub enum ShmProducerStatus {
    #[default]
    Running = 0,
    Paused = 1,
    Completed = 2,
    Failed = 3,
    Cancelled = 4,
}
impl ShmProducerStatus {
    fn decode(raw: u64) -> Self {
        match raw {
            0 => Self::Running,
            1 => Self::Paused,
            2 => Self::Completed,
            4 => Self::Cancelled,
            _ => Self::Failed,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}
impl fmt::Display for ShmProducerStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ShmSample {
    pub time_s: f64,
    pub value: f64,
    pub signal_index: u32,
    pub side: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShmConsumedBlock {
    pub block_seq: u64,
    pub commit_seq_start: u64,
    pub commit_seq_end: u64,
    pub flags: u32,
    pub min_time: f64,
    pub max_time: f64,
    pub samples: Vec<ShmSample>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShmStatusSnapshot {
    pub connected: bool,
    pub mapping_name: String,
    pub producer_status: ShmProducerStatus,
    pub committed_seq: u64,
    pub verified_prefix_seq: u64,
    pub write_block_index: u64,
    pub last_consumed_block_seq: u64,
    pub preview_skipped_frames: u64,
    pub has_gap: bool,
    pub first_gap_block_seq: Option<u64>,
    pub is_complete: bool,
    pub has_partial_tail: bool,
    pub backpressure_active: bool,
    pub tail_flushed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShmPollResult {
    pub status: ShmStatusSnapshot,
    pub blocks: Vec<ShmConsumedBlock>,
    pub diagnostics: Vec<RunDiagnosticEntry>,
}

#[cfg(windows)]
mod win32 {
    use super::{SHM_HEADER_SIZE, ShmResult, error};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{Foundation::GetLastError, System::Memory::*};

    pub(super) struct Mapping {
        view: MEMORY_MAPPED_VIEW_ADDRESS,
        _handle: OwnedHandle,
        pub(super) len: usize,
    }

    impl Mapping {
        pub(super) fn open(name: &str) -> ShmResult<Self> {
            if name.is_empty() {
                return Err(error(
                    "shm.empty_name",
                    "Shared memory mapping name must not be empty",
                ));
            }
            if name.contains('\0') {
                return Err(error(
                    "shm.invalid_name_utf8",
                    "Shared memory mapping name contains NUL",
                ));
            }
            let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
            // SAFETY: wide is terminated, and both requests use only FILE_MAP_READ.
            let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr()) };
            if handle.is_null() {
                let code = unsafe { GetLastError() };
                return Err(error(
                    "shm.open_failed",
                    format!(
                        "OpenFileMappingW(FILE_MAP_READ) failed for '{name}' (Win32 error {code})"
                    ),
                ));
            }
            // SAFETY: ownership transfers exactly once after the null check.
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            let view = unsafe { MapViewOfFile(handle.as_raw_handle(), FILE_MAP_READ, 0, 0, 0) };
            if view.Value.is_null() {
                let code = unsafe { GetLastError() };
                return Err(error(
                    "shm.map_failed",
                    format!(
                        "MapViewOfFile(FILE_MAP_READ) failed for '{name}' (Win32 error {code})"
                    ),
                ));
            }
            let mut mapping = Self {
                view,
                _handle: handle,
                len: 0,
            };
            let mut info = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: mapping owns the live view, info is a full writable MBI.
            let n = unsafe {
                VirtualQuery(view.Value, &mut info, size_of::<MEMORY_BASIC_INFORMATION>())
            };
            if n == 0
                || info.RegionSize < SHM_HEADER_SIZE
                || info.State != MEM_COMMIT
                || info.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0
            {
                return Err(error(
                    "shm.query_failed",
                    "VirtualQuery failed or mapped region smaller than ShmHeader",
                ));
            }
            mapping.len = info.RegionSize;
            Ok(mapping)
        }
        #[cfg(test)]
        pub(super) fn assert_read_only(&self) {
            let mut info = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: query the actual live consumer view, not the producer view.
            let n = unsafe {
                VirtualQuery(
                    self.view.Value,
                    &mut info,
                    size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            assert_ne!(n, 0);
            assert_eq!(info.Protect & 0xff, PAGE_READONLY);
        }
        pub(super) fn word(&self, offset: usize) -> u64 {
            assert!(offset.is_multiple_of(8) && offset <= self.len - 8);
            // SAFETY: The view remains mapped, is page-aligned and the checked
            // offset is within its committed extent. An aligned 64-bit load on
            // Win64 is indivisible. Do not create references or writable atomic
            // objects over another process's read-only mapped pages.
            unsafe {
                self.view
                    .Value
                    .cast::<u8>()
                    .add(offset)
                    .cast::<u64>()
                    .read_volatile()
            }
        }
    }
    impl Drop for Mapping {
        fn drop(&mut self) {
            // SAFETY: the view was acquired by MapViewOfFile and is owned here.
            unsafe {
                UnmapViewOfFile(self.view);
            }
        }
    }
}

// Only copy aligned words out of the producer's storage. All parsing, CRC and
// conversion happens on local bytes, never on references into a changing slot.
enum Region {
    Memory(Arc<[AtomicU64]>),
    #[cfg(windows)]
    Named(win32::Mapping),
}
impl Region {
    fn len(&self) -> usize {
        match self {
            Self::Memory(words) => words.len() * 8,
            #[cfg(windows)]
            Self::Named(mapping) => mapping.len,
        }
    }
    fn word(&self, offset: usize) -> u64 {
        match self {
            Self::Memory(words) => words[offset / 8].load(Ordering::Relaxed),
            #[cfg(windows)]
            Self::Named(mapping) => mapping.word(offset),
        }
    }
    fn acquire(&self, offset: usize) -> u64 {
        let word = self.word(offset);
        fence(Ordering::Acquire);
        word
    }
    fn copy(&self, offset: usize, bytes: &mut [u8]) {
        debug_assert!(bytes.len().is_multiple_of(8));
        for (i, part) in bytes.chunks_exact_mut(8).enumerate() {
            part.copy_from_slice(&self.word(offset + i * 8).to_le_bytes());
        }
    }
}

#[derive(Default)]
struct Layout {
    timescale: Timescale,
    signals: Vec<SignalDescriptor>,
    slot_capacity: u32,
    max_samples_per_block: u32,
    slots_offset: usize,
    slot_stride: usize,
}
impl Layout {
    fn parse(source: &Region) -> ShmResult<Self> {
        if source.len() < SHM_HEADER_SIZE {
            return Err(error(
                "shm.buffer_too_small",
                "Shared memory buffer is smaller than 128-byte ShmHeader",
            ));
        }
        let mut hdr = [0; 24];
        source.copy(0, &mut hdr);
        if u32_at(&hdr, 0) != SHM_MAGIC {
            return Err(error(
                "shm.invalid_magic",
                "Shared memory magic mismatch (expected 'DDEA')",
            ));
        }
        let major = u32_at(&hdr, 4) as u16;
        if major != SHM_VERSION_MAJOR {
            return Err(error(
                "shm.unsupported_version",
                format!("Unsupported shared memory major version {major}"),
            ));
        }
        let header_size = u32_at(&hdr, 8) as usize;
        if header_size != SHM_HEADER_SIZE {
            return Err(error(
                "shm.invalid_header_size",
                format!("Unexpected ShmHeader size {header_size}"),
            ));
        }
        let signal_count = u32_at(&hdr, 12) as usize;
        let slot_capacity = u32_at(&hdr, 16);
        let max_samples_per_block = u32_at(&hdr, 20);
        let tick_seconds = f64::from_bits(source.word(32));
        if slot_capacity < 2 {
            return Err(error(
                "shm.invalid_slot_capacity",
                "Shared memory slot_capacity must be >= 2",
            ));
        }
        if max_samples_per_block == 0 {
            return Err(error(
                "shm.invalid_max_samples",
                "Shared memory max_samples_per_block must be >= 1",
            ));
        }
        if !tick_seconds.is_finite() || tick_seconds <= 0.0 {
            return Err(error(
                "shm.invalid_tick_seconds",
                "Shared memory tick_seconds must be finite and > 0",
            ));
        }
        let section = |base: usize, count: usize, stride: usize| {
            count
                .checked_mul(stride)
                .and_then(|n| base.checked_add(n))
                .ok_or_else(|| error("shm.size_overflow", "Shared memory layout size overflow"))
        };
        let slots_offset = section(SHM_HEADER_SIZE, signal_count, SHM_SIGNAL_SIZE)?;
        let slot_stride = section(
            SHM_BLOCK_HEADER_SIZE,
            max_samples_per_block as usize,
            SHM_SAMPLE_SIZE,
        )?;
        let required = section(slots_offset, slot_capacity as usize, slot_stride)?;
        if source.len() < required {
            return Err(error(
                "shm.buffer_too_small",
                format!(
                    "Mapped shared memory size ({} B) is smaller than required layout size ({required} B)",
                    source.len()
                ),
            ));
        }
        let mut signals = Vec::new();
        let mut seen = HashSet::new();
        for i in 0..signal_count {
            let mut entry = [0; SHM_SIGNAL_SIZE];
            source.copy(SHM_HEADER_SIZE + i * SHM_SIGNAL_SIZE, &mut entry);
            let id = cstr(&entry[..64]);
            if id.is_empty() || !seen.insert(id.clone()) {
                return Err(error(
                    "shm.invalid_signal_id",
                    format!("Empty or duplicate signal ID at index {i}"),
                ));
            }
            let quantity = SignalQuantity::decode(entry[80]).ok_or_else(|| {
                error(
                    "shm.invalid_signal_quantity",
                    format!("Invalid SignalQuantity enum value for signal '{id}'"),
                )
            })?;
            let kind = decode_signal_kind(entry[81]);
            if kind.is_empty() {
                return Err(error(
                    "shm.invalid_signal_kind",
                    format!("Invalid signal kind code for signal '{id}'"),
                ));
            }
            let unit = normalize_si_unit(&cstr(&entry[64..80])).to_owned();
            if !is_canonical_si_unit(&unit) || !is_quantity_unit_compatible(quantity, &unit) {
                return Err(error(
                    "shm.invalid_signal_unit",
                    format!("Incompatible unit '{unit}' for signal '{id}'"),
                ));
            }
            signals.push(SignalDescriptor {
                name: id.clone(),
                id,
                quantity,
                unit,
                kind: kind.into(),
            });
        }
        Ok(Self {
            timescale: Timescale {
                tick_seconds,
                ..Default::default()
            },
            signals,
            slot_capacity,
            max_samples_per_block,
            slots_offset,
            slot_stride,
        })
    }
}

/// A non-blocking cursor over a producer-owned ring. Gaps are sticky until
/// detach; overwriting old preview frames in a busy ring is not a gap.
#[derive(Default)]
pub struct ShmPreviewConsumer {
    source: Option<Region>,
    layout: Layout,
    progress: ShmStatusSnapshot,
    next_seq: u64,
    mismatch_diag_emitted: bool,
}
impl ShmPreviewConsumer {
    pub fn detach(&mut self) {
        *self = Self::default();
    }
    pub fn is_attached(&self) -> bool {
        self.source.is_some()
    }
    pub fn timescale(&self) -> &Timescale {
        &self.layout.timescale
    }
    pub fn signals(&self) -> &[SignalDescriptor] {
        &self.layout.signals
    }
    pub fn slot_capacity(&self) -> u32 {
        self.layout.slot_capacity
    }
    pub fn max_samples_per_block(&self) -> u32 {
        self.layout.max_samples_per_block
    }

    pub fn attach_named(&mut self, name: &str) -> ShmResult<()> {
        self.detach();
        #[cfg(windows)]
        {
            self.attach(Region::Named(win32::Mapping::open(name)?), name)
        }
        #[cfg(not(windows))]
        {
            let _ = name;
            Err(error(
                "shm.unsupported_platform",
                "Named Win32 shared memory mapping is only supported on Windows",
            ))
        }
    }

    /// Attach a snapshot of an aligned byte buffer. Use `attach_shared_buffer`
    /// for concurrent in-process polling without borrowing mutable memory.
    pub fn attach_buffer(&mut self, bytes: &[u8]) -> ShmResult<()> {
        self.detach();
        if bytes.len() < SHM_HEADER_SIZE {
            return Err(error(
                "shm.buffer_too_small",
                "Shared memory buffer is smaller than 128-byte ShmHeader",
            ));
        }
        if !bytes.as_ptr().addr().is_multiple_of(8) {
            return Err(error(
                "shm.unaligned_buffer",
                "Shared memory buffer base address must be 8-byte aligned",
            ));
        }
        let words = bytes
            .chunks_exact(8)
            .map(|chunk| AtomicU64::new(u64_at(chunk, 0)))
            .collect();
        self.attach(Region::Memory(words), "<memory>")
    }
    pub fn attach_shared_buffer(&mut self, words: Arc<[AtomicU64]>, label: &str) -> ShmResult<()> {
        self.detach();
        self.attach(Region::Memory(words), label)
    }
    fn attach(&mut self, source: Region, name: &str) -> ShmResult<()> {
        self.layout = Layout::parse(&source)?;
        self.source = Some(source);
        self.progress.mapping_name = name.into();
        self.progress.connected = true;
        self.next_seq = 1;
        Ok(())
    }
    pub fn status(&self) -> ShmStatusSnapshot {
        let mut snap = self.progress.clone();
        let Some(source) = &self.source else {
            return snap;
        };
        // Acquire the terminal status *before* S and D, so observing completion
        // also observes all preceding publication stores.
        snap.producer_status = ShmProducerStatus::decode(source.acquire(PRODUCER));
        snap.committed_seq = source.acquire(COMMITTED);
        snap.verified_prefix_seq = source.acquire(VERIFIED);
        snap.write_block_index = source.acquire(WRITE_INDEX);
        let flags = source.acquire(FLAGS) as u32;
        snap.backpressure_active = flags & SHM_FLAG_BACKPRESSURE != 0;
        snap.tail_flushed = flags & SHM_FLAG_TAIL_FLUSHED != 0;
        snap.has_gap |= snap.producer_status != ShmProducerStatus::Running
            && snap.verified_prefix_seq < snap.committed_seq;
        snap.is_complete = !snap.has_gap
            && snap.producer_status == ShmProducerStatus::Completed
            && snap.verified_prefix_seq == snap.committed_seq
            && snap.last_consumed_block_seq >= snap.write_block_index;
        snap
    }

    pub fn poll(&mut self) -> ShmPollResult {
        let mut result = ShmPollResult::default();
        let Some(source) = &self.source else {
            result.diagnostics.push(error(
                "shm.not_attached",
                "ShmPreviewConsumer::poll() called while detached",
            ));
            return result;
        };
        let capacity = u64::from(self.layout.slot_capacity);
        let mut write = source.acquire(WRITE_INDEX);
        let mut scratch = Vec::new();
        // Bound each poll to one ring of work even if a producer continuously laps us.
        for _ in 0..capacity {
            if self.progress.has_gap || self.next_seq > write {
                break;
            }
            write = write.max(source.acquire(WRITE_INDEX));
            let start = write.saturating_sub(capacity) + 1;
            if self.next_seq < start {
                self.progress.preview_skipped_frames += start - self.next_seq;
                self.next_seq = start;
            }
            let cursor = self.next_seq;
            match self.layout.read_slot(source, cursor, write, &mut scratch) {
                Ok(Some(block)) => {
                    self.progress.preview_skipped_frames += block.block_seq - cursor;
                    self.progress.has_partial_tail |= block.flags & BLOCK_FLAG_PARTIAL_TAIL != 0;
                    self.progress.last_consumed_block_seq = block.block_seq;
                    self.next_seq = block.block_seq + 1;
                    result.blocks.push(block);
                }
                Ok(None) => {
                    let latest = source.acquire(WRITE_INDEX);
                    if latest.saturating_sub(cursor) < capacity {
                        break;
                    }
                    write = latest;
                }
                Err(diag) => {
                    self.progress.has_gap = true;
                    self.progress.first_gap_block_seq = Some(cursor);
                    result.diagnostics.push(diag);
                    break;
                }
            }
        }
        let status = self.status();
        if status.producer_status != ShmProducerStatus::Running
            && status.verified_prefix_seq < status.committed_seq
            && !self.mismatch_diag_emitted
        {
            self.progress.has_gap = true;
            self.mismatch_diag_emitted = true;
            result.diagnostics.push(error(
                "shm.incomplete_prefix",
                format!(
                    "Producer stopped in state '{}' with verified_prefix_seq ({}) < committed_seq ({})",
                    status.producer_status, status.verified_prefix_seq, status.committed_seq
                ),
            ));
        }
        result.status = status;
        result
    }
}

impl Layout {
    fn read_slot(
        &self,
        source: &Region,
        cursor: u64,
        write: u64,
        payload: &mut Vec<u8>,
    ) -> ShmResult<Option<ShmConsumedBlock>> {
        let capacity = u64::from(self.slot_capacity);
        let slot = self.slots_offset + ((cursor - 1) % capacity) as usize * self.slot_stride;
        for _ in 0..3 {
            let generation = source.acquire(slot);
            if generation & 1 != 0 {
                return Ok(None);
            }
            if generation == 0 {
                return Err(error(
                    "shm.missing_slot",
                    format!(
                        "Shared memory slot for block_seq {cursor} is empty while write_block_index is {write}"
                    ),
                ));
            }
            let mut header = [0; SHM_BLOCK_HEADER_SIZE];
            source.copy(slot + 8, &mut header[8..]);
            let count = u32_at(&header, 32);
            // Never copy beyond this slot, even when racing a partial write.
            if count <= self.max_samples_per_block {
                payload.resize(count as usize * SHM_SAMPLE_SIZE, 0);
                source.copy(slot + SHM_BLOCK_HEADER_SIZE, payload);
            }
            fence(Ordering::SeqCst);
            if generation != source.word(slot) {
                if source.acquire(WRITE_INDEX).saturating_sub(cursor) >= capacity {
                    return Ok(None);
                }
                continue;
            }
            let seq = u64_at(&header, 8);
            if count > self.max_samples_per_block {
                return Err(error(
                    "shm.invalid_sample_count",
                    format!(
                        "Block {seq} sample_count {count} exceeds max_samples_per_block {}",
                        self.max_samples_per_block
                    ),
                ));
            }
            if compute_crc32(payload) != u32_at(&header, 56) {
                return Err(error(
                    "shm.crc_mismatch",
                    format!("Stable-read CRC-32 mismatch in shared memory block_seq {seq}"),
                ));
            }
            if seq != cursor {
                let running = ShmProducerStatus::decode(source.acquire(PRODUCER))
                    == ShmProducerStatus::Running;
                // A writer may commit a wrapped slot just before publishing its
                // write index, or complete between the two observations.
                if seq < cursor
                    || !(seq - cursor).is_multiple_of(capacity)
                    || (!running && source.acquire(WRITE_INDEX) < seq)
                {
                    return Err(error(
                        "shm.block_seq_gap",
                        format!(
                            "Non-contiguous block_seq in shared memory ring: expected {cursor}, found {seq}"
                        ),
                    ));
                }
            }
            if seq.checked_mul(2) != Some(generation) {
                return Err(error(
                    "shm.seq_gen_mismatch",
                    format!("seq_gen ({generation}) does not match 2 * block_seq ({seq})"),
                ));
            }
            let mut samples = Vec::with_capacity(count as usize);
            for row in payload.chunks_exact(SHM_SAMPLE_SIZE) {
                let sample = ShmSample {
                    time_s: f64_at(row, 0),
                    value: f64_at(row, 8),
                    signal_index: u32_at(row, 16),
                    side: row[20],
                };
                if sample.signal_index as usize >= self.signals.len()
                    || sample.side > 2
                    || !sample.time_s.is_finite()
                    || !sample.value.is_finite()
                {
                    return Err(error(
                        "shm.sample_invalid",
                        format!("Out-of-bounds or non-finite sample in block_seq {seq}"),
                    ));
                }
                samples.push(sample);
            }
            return Ok(Some(ShmConsumedBlock {
                block_seq: seq,
                commit_seq_start: u64_at(&header, 16),
                commit_seq_end: u64_at(&header, 24),
                flags: u32_at(&header, 36),
                min_time: f64_at(&header, 40),
                max_time: f64_at(&header, 48),
                samples,
            }));
        }
        Ok(None)
    }
}

impl MultiResEnvelopeCache {
    pub fn ingest_shm_blocks(&mut self, blocks: &[ShmConsumedBlock]) {
        for sample in blocks.iter().flat_map(|b| &b.samples) {
            let index = sample.signal_index as usize;
            if index < self.signal_count() {
                self.append_sample(
                    index,
                    WaveformSample {
                        time: sample.time_s,
                        side: SampleSide::decode(sample.side),
                        value: sample.value,
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOTS: usize = 128 + 2 * 88;
    const STRIDE: usize = 64 + 8 * 24;
    const LENGTH: usize = SLOTS + 4 * STRIDE;
    type Words = Arc<[AtomicU64]>;

    fn put(words: &[AtomicU64], offset: usize, value: u64) {
        words[offset / 8].store(value, Ordering::Release);
    }
    fn ring() -> Words {
        let words: Words = (0..LENGTH / 8).map(|_| AtomicU64::new(0)).collect();
        put(&words, 0, 0x0000_0001_4145_4444);
        put(&words, 8, 128 | 2 << 32);
        put(&words, 16, 4 | 8 << 32);
        put(&words, 32, 1e-8_f64.to_bits());
        put(&words, 128, u64::from_le_bytes(*b"v_out\0\0\0"));
        put(&words, 128 + 64, b'V' as u64);
        put(&words, 216, u64::from_le_bytes(*b"i_l\0\0\0\0\0"));
        put(&words, 216 + 64, b'A' as u64);
        put(&words, 216 + 80, 1);
        words
    }
    fn consumer(words: &Words) -> ShmPreviewConsumer {
        let mut c = ShmPreviewConsumer::default();
        c.attach_shared_buffer(words.clone(), "fixture").unwrap();
        c
    }
    fn commit(words: &[AtomicU64], seq: u64, flags: u32, rows: &[(f64, f64, u32, u8)]) {
        let offset = SLOTS + ((seq - 1) % 4) as usize * STRIDE;
        put(words, offset, seq * 2 - 1);
        fence(Ordering::SeqCst);
        put(words, offset + 8, seq);
        put(words, offset + 16, (seq - 1) * 10 + 1);
        put(words, offset + 24, seq * 10);
        put(words, offset + 32, rows.len() as u64 | (flags as u64) << 32);
        put(
            words,
            offset + 40,
            rows.first().map_or(0, |row| row.0.to_bits()),
        );
        put(
            words,
            offset + 48,
            rows.last().map_or(0, |row| row.0.to_bits()),
        );
        let mut payload = Vec::new();
        for &(time, value, signal, side) in rows {
            payload.extend(time.to_le_bytes());
            payload.extend(value.to_le_bytes());
            payload.extend(signal.to_le_bytes());
            payload.extend([side, 0, 0, 0]);
        }
        for (i, part) in payload.chunks_exact(8).enumerate() {
            put(words, offset + 64 + i * 8, u64_at(part, 0));
        }
        put(words, offset + 56, compute_crc32(&payload) as u64);
        fence(Ordering::SeqCst);
        put(words, offset, seq * 2);
        put(words, COMMITTED, seq * 10);
        put(words, WRITE_INDEX, seq);
    }

    #[test]
    fn validates_layout_and_signal_dictionary_before_polling() {
        #[repr(align(8))]
        struct Aligned([u8; LENGTH + 8]);
        let data = Aligned([0; LENGTH + 8]);
        let mut c = ShmPreviewConsumer::default();
        assert_eq!(c.poll().diagnostics[0].code, "shm.not_attached");
        assert_eq!(
            c.attach_buffer(&data.0[..127]).unwrap_err().code,
            "shm.buffer_too_small"
        );
        assert_eq!(
            c.attach_buffer(&data.0[1..]).unwrap_err().code,
            "shm.unaligned_buffer"
        );
        assert_eq!(
            c.attach_buffer(&data.0).unwrap_err().code,
            "shm.invalid_magic"
        );
        for (offset, word, code) in [
            (0, 0x0000_0002_4145_4444, "shm.unsupported_version"),
            (8, 122, "shm.invalid_header_size"),
            (16, 1 | 8 << 32, "shm.invalid_slot_capacity"),
            (16, 4, "shm.invalid_max_samples"),
            (16, u64::MAX, "shm.size_overflow"),
            (16, 5 | 8 << 32, "shm.buffer_too_small"),
            (32, f64::NAN.to_bits(), "shm.invalid_tick_seconds"),
            (128, 0, "shm.invalid_signal_id"),
            (
                128,
                u64::from_le_bytes(*b"i_l\0\0\0\0\0"),
                "shm.invalid_signal_id",
            ),
            (192, b'A' as u64, "shm.invalid_signal_unit"),
            (208, 10, "shm.invalid_signal_quantity"),
            (208, 3 << 8, "shm.invalid_signal_kind"),
        ] {
            let words = ring();
            put(&words, offset, word);
            assert_eq!(c.attach_shared_buffer(words, "bad").unwrap_err().code, code);
            assert!(!c.is_attached());
        }
    }

    #[cfg(windows)]
    #[test]
    fn win32_named_mapping_is_read_only_and_receives_live_updates() {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::{Foundation::INVALID_HANDLE_VALUE, System::Memory::*};
        struct Producer(MEMORY_MAPPED_VIEW_ADDRESS);
        impl Drop for Producer {
            fn drop(&mut self) {
                // SAFETY: this guard exclusively owns the test producer's view.
                unsafe {
                    UnmapViewOfFile(self.0);
                }
            }
        }
        let name = format!("Local\\DDEA_Rust_预览_{}", std::process::id());
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut c = ShmPreviewConsumer::default();
        assert_eq!(c.attach_named("").unwrap_err().code, "shm.empty_name");
        assert_eq!(c.attach_named(&name).unwrap_err().code, "shm.open_failed");
        // SAFETY: this test alone creates and writes the pagefile-backed mapping.
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                LENGTH as u32,
                wide.as_ptr(),
            )
        };
        assert!(!handle.is_null());
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let view = unsafe { MapViewOfFile(handle.as_raw_handle(), FILE_MAP_WRITE, 0, 0, LENGTH) };
        assert!(!view.Value.is_null());
        let producer = Producer(view);
        assert_eq!(c.attach_named(&name).unwrap_err().code, "shm.invalid_magic");
        assert!(!c.is_attached());
        let words = ring();
        let publish = || {
            for (i, word) in words.iter().enumerate() {
                // SAFETY: the mapped LENGTH equals words.len() * 8. The copy
                // happens before polling and has no concurrent readers.
                unsafe {
                    producer
                        .0
                        .Value
                        .cast::<u64>()
                        .add(i)
                        .write_volatile(word.load(Ordering::Acquire));
                }
            }
        };
        publish();
        c.attach_named(&name).unwrap();
        let Some(Region::Named(mapping)) = &c.source else {
            panic!("expected a Win32 view")
        };
        mapping.assert_read_only();
        assert_eq!(c.signals().len(), 2);
        assert_eq!((c.slot_capacity(), c.max_samples_per_block()), (4, 8));
        assert!(c.poll().blocks.is_empty());
        for i in 1..=3 {
            let t = i as f64 * 1e-4;
            commit(
                &words,
                i,
                0,
                &[
                    (t, 12.0 + i as f64 * 0.1, 0, 0),
                    (t, 2.0 + i as f64 * 0.05, 1, 0),
                ],
            );
        }
        put(&words, VERIFIED, 30);
        put(&words, PRODUCER, 2);
        publish();
        let result = c.poll();
        assert!(result.diagnostics.is_empty());
        assert_eq!(result.blocks.len(), 3);
        assert_eq!(result.blocks[2].samples[0].value, 12.3);
        assert!(result.status.is_complete);
        assert_eq!(result.status.mapping_name, name);
        assert_eq!(result.status.committed_seq, 30);
        assert_eq!(result.status.verified_prefix_seq, 30);
        c.detach();
        drop(producer);
        drop(handle);
        assert_eq!(c.attach_named(&name).unwrap_err().code, "shm.open_failed");
    }

    #[test]
    fn live_lag_partial_tail_and_incremental_jump_markers() {
        let words = ring();
        let mut c = consumer(&words);
        assert_eq!(c.timescale().tick_seconds, 1e-8);
        assert_eq!(c.signals()[0].id, "v_out");
        assert_eq!(c.signals()[1].quantity, SignalQuantity::Current);
        let mut cache = MultiResEnvelopeCache::default();
        cache.configure(c.timescale(), c.signals());
        commit(&words, 1, 0, &[(1e-6, 12.0, 0, 1), (1e-6, 1.0, 1, 0)]);
        put(&words, VERIFIED, 5);
        let live = c.poll();
        assert!(!live.status.has_gap && !live.status.is_complete);
        assert_eq!(live.blocks.len(), 1);
        cache.ingest_shm_blocks(&live.blocks);
        assert!(c.poll().blocks.is_empty());
        commit(
            &words,
            2,
            1,
            &[(1e-6, 0.0, 0, 2), (2e-6, 0.1, 0, 0), (3e-6, 0.2, 0, 0)],
        );
        put(&words, FLAGS, 2);
        put(&words, VERIFIED, 20);
        put(&words, PRODUCER, 2);
        let tail = c.poll();
        assert!(tail.status.is_complete && !tail.status.has_gap);
        assert!(tail.status.tail_flushed && tail.status.has_partial_tail);
        assert_eq!(
            (
                tail.blocks[0].commit_seq_start,
                tail.blocks[0].commit_seq_end
            ),
            (11, 20)
        );
        cache.ingest_shm_blocks(&tail.blocks);
        assert_eq!(cache.raw_samples(0).len(), 4);
        assert_eq!(cache.raw_samples(1).len(), 1);
        assert_eq!(cache.jump_markers(0).len(), 1);
        assert_eq!(cache.jump_markers(0)[0].right_value, 0.0);
        let json = serde_json::to_value(tail).unwrap();
        assert_eq!(json["status"]["producerStatus"], "completed");
        assert_eq!(json["status"]["lastConsumedBlockSeq"], 2);
        assert_eq!(json["blocks"][0]["samples"][0]["timeS"], 1e-6);
        c.detach();
        assert!(!c.status().connected);
        assert!(c.signals().is_empty());
    }

    #[test]
    fn in_progress_slot_yields_but_corruption_stops_the_prefix() {
        let words = ring();
        let mut c = consumer(&words);
        commit(&words, 1, 0, &[(0.0, 5.0, 0, 0)]);
        put(&words, SLOTS, 1);
        let pending = c.poll();
        assert!(pending.blocks.is_empty() && !pending.status.has_gap);
        put(&words, SLOTS, 2);
        commit(&words, 3, 0, &[]);
        let gap = c.poll();
        assert_eq!(gap.blocks.len(), 1);
        assert_eq!(gap.status.first_gap_block_seq, Some(2));
        assert_eq!(gap.diagnostics[0].code, "shm.missing_slot");
        assert!(c.poll().blocks.is_empty());
        for (offset, word, code) in [
            (72, 0, "shm.crc_mismatch"),
            (32, 9, "shm.invalid_sample_count"),
            (8, 3, "shm.block_seq_gap"),
            (0, 4, "shm.seq_gen_mismatch"),
        ] {
            let words = ring();
            commit(&words, 1, 0, &[(0.0, 5.0, 0, 0)]);
            put(&words, SLOTS + offset, word);
            let result = consumer(&words).poll();
            assert!(result.blocks.is_empty());
            assert_eq!(result.status.first_gap_block_seq, Some(1));
            assert_eq!(result.diagnostics[0].code, code);
        }
        for sample in [
            (0.0, 0.0, 2, 0),
            (0.0, 0.0, 0, 3),
            (0.0, f64::NAN, 0, 0),
            (f64::INFINITY, 0.0, 0, 0),
        ] {
            let words = ring();
            commit(&words, 1, 0, &[sample]);
            assert_eq!(
                consumer(&words).poll().diagnostics[0].code,
                "shm.sample_invalid"
            );
        }
    }

    #[test]
    fn stopped_short_prefix_is_reported_once() {
        for producer in [1, 2, 3, 4, 99] {
            let words = ring();
            let mut c = consumer(&words);
            commit(&words, 1, 0, &[]);
            put(&words, VERIFIED, 9);
            put(&words, PRODUCER, producer);
            let result = c.poll();
            assert!(result.status.has_gap && !result.status.is_complete);
            assert_eq!(result.diagnostics[0].code, "shm.incomplete_prefix");
            assert!(c.poll().diagnostics.is_empty());
        }
    }

    #[test]
    fn slow_preview_skips_frames_without_mutating_producer_storage() {
        let words = ring();
        let mut c = consumer(&words);
        put(&words, FLAGS, 1);
        for b in 1..=120 {
            commit(&words, b, 0, &[(b as f64, b as f64 * 1000.0, 0, 0); 8]);
        }
        put(&words, VERIFIED, 1200);
        put(&words, PRODUCER, 2);
        let snapshot = || {
            words
                .iter()
                .map(|w| w.load(Ordering::Acquire))
                .collect::<Vec<_>>()
        };
        let before = snapshot();
        let result = c.poll();
        assert!(result.status.backpressure_active && result.status.is_complete);
        assert_eq!(result.status.preview_skipped_frames, 116);
        assert_eq!(result.blocks.len(), 4);
        for (i, b) in result.blocks.iter().enumerate() {
            assert_eq!(b.block_seq, i as u64 + 117);
            assert!(
                b.samples
                    .iter()
                    .all(|s| s.value == b.block_seq as f64 * 1000.0)
            );
        }
        assert_eq!(before, snapshot());
    }

    #[test]
    fn tight_ring_overrun_and_immediate_completion() {
        for _ in 0..5 {
            let words = ring();
            let mut c = consumer(&words);
            let writer = std::thread::spawn(move || {
                for seq in 1..=2000 {
                    let rows: [_; 4] =
                        std::array::from_fn(|i| (seq as f64, (seq * 100 + i as u64) as f64, 0, 0));
                    commit(&words, seq, 0, &rows);
                    put(&words, VERIFIED, seq * 10);
                }
                put(&words, PRODUCER, 2);
            });
            let mut consumed = 0;
            let mut previous = 0;
            let mut drain = |r: ShmPollResult| {
                assert!(!r.status.has_gap, "{:?}", r.diagnostics);
                for b in r.blocks {
                    assert!(b.block_seq > previous);
                    assert_eq!(b.samples.len(), 4);
                    for (i, s) in b.samples.iter().enumerate() {
                        assert_eq!(s.value, (b.block_seq * 100 + i as u64) as f64);
                    }
                    previous = b.block_seq;
                    consumed += 1;
                }
            };
            while !writer.is_finished() {
                drain(c.poll());
                std::thread::yield_now();
            }
            writer.join().unwrap();
            drain(c.poll());
            let status = c.status();
            assert!(status.is_complete);
            assert_eq!(status.last_consumed_block_seq, 2000);
            assert_eq!(consumed + status.preview_skipped_frames, 2000);
        }
    }
}
