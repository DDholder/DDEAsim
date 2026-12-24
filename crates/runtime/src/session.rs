use crate::{RunResult, WorkerProcess};
use anyhow::{Result, ensure};
use ddea_record::Recorder;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU8, Ordering::SeqCst},
    },
    time::Duration,
};

const ACTIVE: u8 = 0;
const INTERRUPTED: u8 = 1;
const CLOSING: u8 = 2;

struct Control {
    decision: AtomicU8,
    stop: AtomicBool,
    worker: WorkerProcess,
}

/// May be sent to a second thread. Does not keep a dropped session alive.
#[derive(Clone)]
pub struct InterruptHandle(Weak<Control>);

impl InterruptHandle {
    pub fn interrupt(&self) -> bool {
        let Some(control) = self.0.upgrade() else {
            return false;
        };
        if control
            .decision
            .compare_exchange(ACTIVE, INTERRUPTED, SeqCst, SeqCst)
            .is_err()
        {
            return false;
        }
        control.stop.store(true, SeqCst);
        control.worker.terminate();
        true
    }
}

#[derive(PartialEq)]
enum Phase {
    Ready,
    Running,
    Paused,
}

/// One owner issues all commands; a separate interrupt handle may abort a
/// blocked request. Ordering errors return `Err`, operational failures instead
/// leave a terminal `result()` with the recoverable prefix of the recording.
pub struct RunSession {
    dir: PathBuf,
    control: Arc<Control>,
    recorder: Recorder,
    phase: Phase,
    sequence: u64,
    started: Value,
    result: RunResult,
    transitions: Vec<String>,
}

impl RunSession {
    pub fn new(
        worker: &Path,
        run_id: &str,
        dir: &Path,
        timeout: Duration,
        block_size: usize,
    ) -> Result<Self> {
        Ok(Self {
            dir: dir.into(),
            control: Arc::new(Control {
                decision: AtomicU8::new(ACTIVE),
                stop: AtomicBool::new(false),
                worker: WorkerProcess::new(worker, run_id, timeout)?,
            }),
            recorder: Recorder::new(dir, block_size, 4)?,
            phase: Phase::Ready,
            sequence: 0,
            started: Value::Null,
            result: RunResult::default(),
            transitions: Vec::new(),
        })
    }

    pub fn interrupt_handle(&self) -> InterruptHandle {
        InterruptHandle(Arc::downgrade(&self.control))
    }
    pub fn interrupt(&self) -> bool {
        self.interrupt_handle().interrupt()
    }
    pub fn result(&self) -> &RunResult {
        &self.result
    }
    pub fn started(&self) -> &Value {
        &self.started
    }
    pub fn transitions(&self) -> &[String] {
        &self.transitions
    }

    fn flush(&mut self, require_all: bool, interruptible: bool) -> Result<()> {
        if interruptible {
            self.recorder.flush_until(&self.control.stop)?;
        } else {
            self.recorder.flush()?;
        }
        self.result.durable = Recorder::recover(&self.dir);
        ensure!(
            self.recorder.durable() == self.result.durable
                && self.result.durable <= self.result.last_seen
                && (!require_all || self.result.durable == self.result.last_seen),
            "Incomplete recording at commit boundary"
        );
        Ok(())
    }

    fn finalize(&mut self, mut status: &str, mut error: String, mut known: bool) {
        if !self.result.status.is_empty() {
            return;
        }
        if self.control.decision.swap(CLOSING, SeqCst) == INTERRUPTED {
            status = "cancelled";
            error = "Forced worker cancellation".into();
            known = false;
        }
        self.control.worker.terminate();
        // A force stop can interrupt a push before ownership passes to the
        // writer. Drain its accepted prefix even when no final commit is known.
        match self.flush(known, false) {
            Ok(()) => self.result.complete = known,
            Err(e) => {
                status = "failed";
                error = e.to_string();
                self.result.durable = Recorder::recover(&self.dir);
            }
        }
        self.result.final_commit_known = known;
        self.result.error = error;
        self.result.status = status.into();
        self.transitions.push(status.into());
    }

    fn dispatch(&mut self, command: &str, payload: &Value) -> bool {
        if matches!(command, "cancel" | "finish") {
            let _ = self
                .control
                .decision
                .compare_exchange(ACTIVE, CLOSING, SeqCst, SeqCst);
        }
        if self.control.decision.load(SeqCst) == INTERRUPTED {
            self.finalize("cancelled", String::new(), false);
            return false;
        }
        let mut known = false;
        self.sequence += 1;
        let request = self.control.worker.request(self.sequence, command, payload);
        let outcome = request.and_then(|reply| {
            match command {
                "start" => {
                    ensure!(
                        reply["steps"].as_u64().is_some_and(|s| s > 0),
                        "Missing sample count"
                    );
                    self.started = reply;
                }
                "step" => {
                    ensure!(
                        reply["s"].as_u64() == Some(self.result.last_seen + 1),
                        "Non-contiguous worker commit"
                    );
                    self.result.last_seen += 1;
                    known = true;
                    self.recorder.push_until(reply, &self.control.stop)?;
                    self.result.durable = self.recorder.durable();
                }
                _ => {
                    ensure!(
                        reply["s"].as_u64() == Some(self.result.last_seen),
                        "Worker changed commit at a control boundary"
                    );
                    known = true;
                    if command == "pause" {
                        self.flush(true, true)?;
                    }
                }
            }
            Ok(())
        });
        if let Err(e) = outcome {
            self.finalize("failed", e.to_string(), known);
            return false;
        }
        if self.control.decision.load(SeqCst) == INTERRUPTED {
            self.finalize("cancelled", String::new(), false);
            return false;
        }
        true
    }

    /// The host must first prepare and authorize the model.
    pub fn start(&mut self, model: &Value) -> Result<()> {
        ensure!(
            self.phase == Phase::Ready && self.result.status.is_empty(),
            "Already started"
        );
        self.transitions.push("accepted".into());
        if self.dispatch("start", model) {
            self.phase = Phase::Running;
        }
        Ok(())
    }

    pub fn step(&mut self) -> Result<()> {
        ensure!(
            self.phase == Phase::Running
                && self.result.status.is_empty()
                && self.started["steps"] != self.result.last_seen,
            "Not ready to step"
        );
        self.dispatch("step", &Value::Null);
        Ok(())
    }

    pub fn pause(&mut self) -> Result<()> {
        ensure!(
            self.phase == Phase::Running && self.result.status.is_empty(),
            "Not running"
        );
        if self.dispatch("pause", &Value::Null) {
            self.phase = Phase::Paused;
            self.transitions.push("paused".into());
        }
        Ok(())
    }

    pub fn resume(&mut self) -> Result<()> {
        ensure!(
            self.phase == Phase::Paused && self.result.status.is_empty(),
            "Not paused"
        );
        if self.dispatch("resume", &Value::Null) {
            self.phase = Phase::Running;
            self.transitions.push("resumed".into());
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<&RunResult> {
        if self.result.status.is_empty() {
            ensure!(
                self.phase == Phase::Running && self.started["steps"] == self.result.last_seen,
                "Run has not reached its end"
            );
            if self.dispatch("finish", &Value::Null) {
                self.finalize("completed", String::new(), true);
            }
        }
        Ok(&self.result)
    }

    pub fn cancel(&mut self) -> Result<&RunResult> {
        if self.result.status.is_empty() {
            ensure!(self.phase != Phase::Ready, "Not started");
            self.transitions.push("cancel-requested".into());
            if self.dispatch("cancel", &Value::Null) {
                self.finalize("cancelled", String::new(), true);
            }
        }
        Ok(&self.result)
    }
}
