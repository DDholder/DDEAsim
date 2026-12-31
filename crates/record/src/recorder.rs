//! Single-producer, bounded asynchronous publication. A block still being
//! written consumes one queue slot until its final index becomes visible.
use crate::block::{self, Cursor};
use anyhow::{Result, bail, ensure};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Default)]
struct State {
    queue: VecDeque<Vec<Value>>,
    in_flight: usize,
    merge_size: Option<usize>,
    published: u64,
    error: Option<String>,
    closing: bool,
}

impl State {
    fn check(&self, stop: Option<&AtomicBool>) -> Result<()> {
        if let Some(message) = &self.error {
            bail!("{message}");
        }
        ensure!(
            !stop.is_some_and(|s| s.load(Ordering::Acquire)),
            "recorder: cancelled"
        );
        Ok(())
    }

    fn full(&self, capacity: usize) -> bool {
        self.queue.len() + self.in_flight >= capacity
    }

    fn take_block(&mut self) -> Option<Vec<Value>> {
        let mut frames = self.queue.pop_front()?;
        self.in_flight = 1;
        // 首块和短尾独立提交。只合并此刻已在队列中的完整块，不等待凑满。
        // 合并期间仍按原来的块数占用槽位，至少为下一块留出一个生产槽。
        if let Some(size) = self.merge_size
            && self.published > 0
            && frames.len() == size
        {
            while self.in_flight < 3 && self.queue.front().is_some_and(|b| b.len() == size) {
                frames.append(&mut self.queue.pop_front().unwrap());
                self.in_flight += 1;
            }
        }
        Some(frames)
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait<'a>(&self, guard: MutexGuard<'a, State>, cancellable: bool) -> MutexGuard<'a, State> {
        // A caller-owned cancellation flag cannot notify this condvar. Bound
        // the interval only for interruptible waits; idle writers never poll.
        if cancellable {
            self.changed
                .wait_timeout(guard, Duration::from_millis(5))
                .unwrap_or_else(|e| e.into_inner())
                .0
        } else {
            self.changed.wait(guard).unwrap_or_else(|e| e.into_inner())
        }
    }

    fn consume(&self, dir: &Path) -> Result<()> {
        let mut cursor = Cursor::default();
        loop {
            let mut state = self.lock();
            while state.queue.is_empty() && !state.closing {
                state = self.wait(state, false);
            }
            let Some(frames) = state.take_block() else {
                return Ok(());
            };
            drop(state);
            cursor = block::publish(dir, cursor, frames)?;
            let mut state = self.lock();
            state.published = cursor.last;
            state.in_flight = 0;
            self.changed.notify_all();
        }
    }

    fn run(&self, dir: PathBuf) {
        // Unblock the producer even if a serializer unexpectedly panics.
        let message = match std::panic::catch_unwind(|| self.consume(&dir)) {
            Ok(Ok(())) => return,
            Ok(Err(error)) => format!("{error:#}"),
            Err(_) => "recorder: writer panicked".to_owned(),
        };
        self.lock().error = Some(message);
        self.changed.notify_all();
    }
}

/// The producer owns the uncommitted tail. Dropping performs a best-effort
/// flush and joins the writer; call `flush` explicitly to observe I/O errors.
pub struct Recorder {
    shared: Arc<Shared>,
    writer: Option<JoinHandle<()>>,
    block_size: usize,
    capacity: usize,
    tail: Vec<Value>,
    accepted: u64,
    backpressure: u64,
}

impl Recorder {
    /// `dir` must exist without `waves/` or `events.jsonl`. The standard P2
    /// configuration is 64 frames per block with four queued blocks.
    pub fn new(dir: &Path, block_size: usize, queue_capacity: usize) -> Result<Self> {
        ensure!(
            block_size > 0 && queue_capacity > 0,
            "recorder: sizes must be positive"
        );
        let dir = std::path::absolute(dir)?;
        block::initialize(&dir)?;
        let shared = Arc::new(Shared::default());
        let consumer = Arc::clone(&shared);
        let writer = thread::Builder::new()
            .name("ddea-record".into())
            .spawn(move || consumer.run(dir))?;
        Ok(Self {
            shared,
            writer: Some(writer),
            block_size,
            capacity: queue_capacity,
            tail: Vec::new(),
            accepted: 0,
            backpressure: 0,
        })
    }

    pub fn durable(&self) -> u64 {
        self.shared.lock().published
    }

    /// 常规电路允许合并已经排队的波形，保留首块、刷新边界及原队列容量。
    pub fn coalesce_pending(&mut self) {
        if self.block_size == 64 && self.capacity == 4 {
            self.shared.lock().merge_size = Some(self.block_size);
        }
    }

    pub fn backpressure_count(&self) -> u64 {
        self.backpressure
    }

    pub fn push(&mut self, frame: Value) -> Result<()> {
        self.admit(Some(frame), None)
    }

    /// Cancellation is checked before accepting the frame, so its commit
    /// number can be retried without a gap.
    pub fn push_until(&mut self, frame: Value, stop: &AtomicBool) -> Result<()> {
        self.admit(Some(frame), Some(stop))
    }

    pub fn flush(&mut self) -> Result<()> {
        self.admit(None, None)
    }

    /// Interrupting a flush never retracts previously accepted frames.
    pub fn flush_until(&mut self, stop: &AtomicBool) -> Result<()> {
        self.admit(None, Some(stop))
    }

    // None is a flush barrier: submit even a short tail, then await its index.
    fn admit(&mut self, frame: Option<Value>, stop: Option<&AtomicBool>) -> Result<()> {
        let submit = if let Some(frame) = &frame {
            block::validate(frame, self.accepted)?;
            self.tail.len() + 1 == self.block_size
        } else {
            !self.tail.is_empty()
        };
        let mut state = self.shared.lock();
        state.check(stop)?;
        if submit && state.full(self.capacity) {
            self.backpressure += 1;
            while state.full(self.capacity) {
                state = self.shared.wait(state, stop.is_some());
                state.check(stop)?;
            }
        }
        let flush = frame.is_none();
        if let Some(frame) = frame {
            self.tail.push(frame);
            self.accepted += 1;
        }
        if submit {
            state.queue.push_back(std::mem::take(&mut self.tail));
            self.shared.changed.notify_one();
        }
        while flush && state.published != self.accepted {
            state = self.shared.wait(state, stop.is_some());
            state.check(stop)?;
        }
        Ok(())
    }

    /// Stop at the first missing or invalid block, without retaining frames.
    pub fn recover(dir: &Path) -> u64 {
        block::verified_blocks(dir).map(|b| b.len() as u64).sum()
    }

    /// 按块校验并依次移交帧。遇缺块或坏块即止，不跨越缺口，也不保留已消费的块。
    pub fn verified_frames(dir: &Path) -> impl Iterator<Item = Value> {
        block::verified_blocks(dir).flatten()
    }

    /// Only the contiguous verified prefix; compare its length against S
    /// before treating this as a complete replay.
    pub fn read_verified(dir: &Path) -> Vec<Value> {
        Self::verified_frames(dir).collect()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.flush();
        self.shared.lock().closing = true;
        self.shared.changed.notify_all();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalescing_preserves_prefix_tail_order_and_backpressure() {
        let mut state = State {
            merge_size: Some(2),
            queue: (1..=8)
                .map(Value::from)
                .collect::<Vec<_>>()
                .chunks(2)
                .map(<[Value]>::to_vec)
                .collect(),
            ..State::default()
        };
        assert_eq!(state.take_block().unwrap(), [1, 2]);
        assert_eq!(state.in_flight, 1);
        assert!(state.full(4));
        state.published = 2;
        state.in_flight = 0;
        state.queue.push_back(vec![9.into()]);
        assert_eq!(state.take_block().unwrap(), [3, 4, 5, 6, 7, 8]);
        assert!(state.full(4));
        assert_eq!(state.in_flight, 3);
        assert_eq!(state.queue.len(), 1);
        state.in_flight = 0;
        state.published = 8;
        assert_eq!(state.take_block().unwrap(), [9]);
        assert!(!state.full(4));
    }
}
