use crate::{RunResult, WorkerProcess};
use anyhow::{Result, ensure};
use ddea_record::{Recorder, publish_record};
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

#[derive(Clone, Copy, PartialEq)]
enum Verification {
    Pause,
    Recover,
    Publish,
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

    fn flush(&mut self, require_all: bool, verification: Verification) -> Result<()> {
        if verification == Verification::Pause {
            self.recorder.flush_until(&self.control.stop)?;
        } else {
            self.recorder.flush()?;
        }
        // 正常结束并立即发布时，publish_record 会逐块读回、重编码、核对事件和轨迹。
        // 暂停、非正常退出和单独 finish 仍在返回前独立扫描连续前缀。
        self.result.durable = if verification != Verification::Publish {
            Recorder::recover(&self.dir)
        } else {
            self.recorder.durable()
        };
        ensure!(
            self.recorder.durable() == self.result.durable
                && self.result.durable <= self.result.last_seen
                && (!require_all || self.result.durable == self.result.last_seen),
            "Incomplete recording at commit boundary"
        );
        Ok(())
    }

    fn finalize(&mut self, status: &str, error: String, known: bool) {
        self.close(status, error, known, Verification::Recover);
    }

    fn close(
        &mut self,
        mut status: &str,
        mut error: String,
        mut known: bool,
        mut verification: Verification,
    ) {
        if !self.result.status.is_empty() {
            return;
        }
        if self.control.decision.swap(CLOSING, SeqCst) == INTERRUPTED {
            status = "cancelled";
            error = "Forced worker cancellation".into();
            known = false;
            verification = Verification::Recover;
        }
        self.control.worker.terminate();
        // A force stop can interrupt a push before ownership passes to the
        // writer. Drain its accepted prefix even when no final commit is known.
        match self.flush(known, verification) {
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
                "step" => self.accept_step(reply, &mut known)?,
                _ => {
                    ensure!(
                        reply["s"].as_u64() == Some(self.result.last_seen),
                        "Worker changed commit at a control boundary"
                    );
                    known = true;
                    if command == "pause" {
                        self.flush(true, Verification::Pause)?;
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

    fn accept_step(&mut self, reply: Value, known: &mut bool) -> Result<()> {
        ensure!(
            reply["s"].as_u64() == Some(self.result.last_seen + 1),
            "工作进程提交帧序号不连续。"
        );
        self.result.last_seen += 1;
        *known = true;
        self.recorder.push_until(reply, &self.control.stop)?;
        self.result.durable = self.recorder.durable();
        Ok(())
    }

    /// The host must first prepare and authorize the model.
    pub fn start(&mut self, model: &Value) -> Result<()> {
        ensure!(
            self.phase == Phase::Ready && self.result.status.is_empty(),
            "Already started"
        );
        self.transitions.push("accepted".into());
        if self.dispatch("start", model) {
            // 仅对常规通道数量的通用电路启用；独立控制保留事件预算限定的块长。
            if self.started["workload"] == "circuit-l1"
                && self.started["channels"]
                    .as_array()
                    .is_some_and(|channels| channels.len() <= 32)
            {
                self.recorder.coalesce_pending();
            }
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

    /// 连续运行的通用电路。每条请求仍只推进一帧，每条答复都按原规则提交。
    /// 有逐帧控制边界的宿主应调用 step。
    pub fn step_window(&mut self, limit: usize) -> Result<()> {
        let remaining = self.started["steps"]
            .as_u64()
            .unwrap_or_default()
            .saturating_sub(self.result.last_seen);
        ensure!(
            self.phase == Phase::Running
                && self.result.status.is_empty()
                && self.started["workload"] == "circuit-l1"
                && remaining > 0
                && (1..=16).contains(&limit),
            "当前状态或窗口大小不允许连续推进电路。"
        );
        let count = remaining.min(limit as u64) as usize;
        if count == 1 {
            return self.step();
        }
        let control = Arc::clone(&self.control);
        if control.decision.load(SeqCst) == INTERRUPTED {
            self.finalize("cancelled", String::new(), false);
            return Ok(());
        }
        let mut known = false;
        let outcome = control
            .worker
            .request_steps(self.sequence + 1, count, |reply, drained| {
                self.sequence += 1;
                let mut committed = false;
                let accepted = self.accept_step(reply, &mut committed);
                // 逐条回退时每条都无在途命令，成批发送时仅最后一条满足此条件。
                known = accepted.is_err() && drained && committed;
                accepted
            });
        if let Err(error) = outcome {
            self.finalize("failed", error.to_string(), known);
        } else if control.decision.load(SeqCst) == INTERRUPTED {
            self.finalize("cancelled", String::new(), false);
        }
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
        self.finish_inner(Verification::Recover)?;
        Ok(&self.result)
    }

    fn finish_inner(&mut self, verification: Verification) -> Result<()> {
        if self.result.status.is_empty() {
            ensure!(
                self.phase == Phase::Running && self.started["steps"] == self.result.last_seen,
                "Run has not reached its end"
            );
            if self.dispatch("finish", &Value::Null) {
                self.close("completed", String::new(), true, verification);
            }
        }
        Ok(())
    }

    /// 结束与发布作为一个操作。完整性校验通过前不会向调用方返回成功状态。
    pub fn finish_and_publish(&mut self, id: &str, root: &str, snapshot: &Value) -> Result<Value> {
        self.finish_inner(Verification::Publish)?;
        let publish = |session: &Self| {
            publish_record(
                &session.dir,
                id,
                root,
                snapshot,
                &session.result,
                &session.started,
                &session.transitions,
            )
        };
        let result = publish(self);
        if result.is_err() && self.result.status == "completed" {
            // 写后核验与最终发布之间若有坏块，按原恢复规则降级为失败记录。
            let prefix = Recorder::recover(&self.dir);
            if prefix != self.result.durable {
                self.result.durable = prefix;
                self.result.complete = false;
                self.result.error = "结束时的连续记录前缀与已提交帧数不一致。".into();
                self.result.status = "failed".into();
                self.transitions.pop();
                self.transitions.push("failed".into());
                return publish(self);
            }
        }
        result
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
