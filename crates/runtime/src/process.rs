use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(not(windows))]
use crate::portable::Child;
#[cfg(windows)]
use crate::windows::Child;

#[path = "step_pipe.rs"]
mod step_pipe;

pub(crate) const MAX_LINE: usize = 64 * 1024 * 1024;

fn envelope(run: &str, seq: u64, command: &str) -> Value {
    json!({"protocolVersion":1, "runId":run, "seq":seq, "command":command})
}

fn valid_header(msg: &Value) -> bool {
    msg["protocolVersion"].as_u64() == Some(1)
        && msg["runId"].as_str().is_some_and(|id| !id.is_empty())
        && msg["seq"].is_u64()
        && msg["command"].is_string()
}

fn terminal(command: &str) -> bool {
    matches!(command, "finish" | "cancel")
}

fn response(run: &str, seq: u64, command: &str, bytes: &[u8]) -> Result<Value> {
    let msg: Value = serde_json::from_slice(bytes).context("工作进程响应格式错误。")?;
    ensure!(
        valid_header(&msg)
            && msg["runId"] == run
            && msg["seq"] == seq
            && msg["command"] == command
            && msg["ok"].is_boolean(),
        "工作进程响应封装（envelope）字段不匹配。"
    );
    if msg["ok"] == true {
        ensure!(msg.get("result").is_some(), "工作进程未返回结果。");
    } else {
        let message = msg["error"].as_str().context("工作进程错误信息无效。")?;
        ensure!(msg["fatal"] == false, "工作进程执行失败，{message}");
    }
    Ok(msg)
}

fn unpack(mut msg: Value) -> Result<Value> {
    // 常规请求可以纠正状态或序号后重试，此类错误不消耗序号。
    if msg["ok"] == false {
        bail!("工作进程拒绝请求，{}", msg["error"].as_str().unwrap());
    }
    Ok(msg["result"].take())
}

/// A serialized v1 command stream. Only `terminate` bypasses the request lock.
pub struct WorkerProcess {
    run: String,
    timeout: Duration,
    child: Child,
    final_reply: Mutex<Option<(Vec<u8>, Value)>>,
}

impl WorkerProcess {
    pub fn new(executable: &Path, run_id: &str, timeout: Duration) -> Result<Self> {
        ensure!(
            !run_id.is_empty()
                && !timeout.is_zero()
                && timeout < Duration::from_millis(u32::MAX as u64),
            "Invalid worker run ID or timeout"
        );
        let worker = Self {
            run: run_id.into(),
            timeout,
            child: Child::launch(&std::path::absolute(executable)?).context("Create worker")?,
            final_reply: Mutex::new(None),
        };
        worker.request(0, "hello", &Value::Null)?;
        Ok(worker)
    }

    pub fn terminate(&self) {
        self.child.stop();
    }

    pub fn request(&self, seq: u64, command: &str, payload: &Value) -> Result<Value> {
        let mut cached = self.final_reply.lock().unwrap_or_else(|e| e.into_inner());
        self.request_locked(&mut cached, seq, command, payload)
    }

    fn request_locked(
        &self,
        cached: &mut Option<(Vec<u8>, Value)>,
        seq: u64,
        command: &str,
        payload: &Value,
    ) -> Result<Value> {
        let mut request = envelope(&self.run, seq, command);
        request["payload"] = payload.clone();
        let mut line = serde_json::to_vec(&request)?;
        ensure!(line.len() <= MAX_LINE, "Worker request too large");
        line.push(b'\n');
        if let Some((previous, result)) = cached.as_ref() {
            ensure!(*previous == line, "Worker already finished");
            return Ok(result.clone());
        }

        let deadline = Instant::now() + self.timeout;
        let mut exchange = || -> Result<Value> {
            let bytes = self.child.exchange(&mut line, deadline)?;
            let msg = response(&self.run, seq, command, &bytes)?;
            if msg["ok"] == true && terminal(command) {
                self.child.wait_success(deadline)?;
            }
            Ok(msg)
        };
        let result = unpack(exchange().inspect_err(|_| self.terminate())?)?;
        if terminal(command) {
            *cached = Some((line, result.clone()));
        }
        Ok(result)
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}

enum State {
    Ready,
    Running,
    Paused,
}

impl State {
    fn allows(&self, command: &str) -> bool {
        match self {
            Self::Ready => command == "start",
            Self::Running => matches!(command, "step" | "pause" | "finish" | "cancel"),
            Self::Paused => matches!(command, "resume" | "cancel"),
        }
    }
}

fn reply(output: &mut impl Write, msg: &Value) -> Result<()> {
    let mut line = serde_json::to_vec(msg)?;
    ensure!(line.len() <= MAX_LINE, "Worker response too large");
    line.push(b'\n');
    output.write_all(&line)?;
    output.flush()?;
    Ok(())
}

/// Reserve stdin/stdout for JSON lines. Propagate the returned exit code from main.
pub fn serve_worker(handler: impl FnMut(&str, &Value) -> Result<Value>) -> i32 {
    i32::from(serve(io::stdin().lock(), io::stdout().lock(), handler).is_err())
}

fn serve(
    mut input: impl BufRead,
    mut output: impl Write,
    mut handler: impl FnMut(&str, &Value) -> Result<Value>,
) -> Result<()> {
    let mut run = String::new();
    let mut state = State::Ready;
    let mut last = 0u64;
    let mut previous = Value::Null;
    let mut cached = Value::Null;
    let mut line = Vec::new();
    loop {
        line.clear();
        input
            .by_ref()
            .take((MAX_LINE + 2) as u64)
            .read_until(b'\n', &mut line)?;
        ensure!(line.pop() == Some(b'\n'), "Truncated worker frame");
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        ensure!(line.len() <= MAX_LINE, "Oversized worker frame");
        let msg: Value = serde_json::from_slice(&line)?;
        ensure!(
            valid_header(&msg)
                && msg.get("payload").is_some()
                && msg.as_object().unwrap().len() == 5,
            "Invalid request envelope"
        );
        let seq = msg["seq"].as_u64().unwrap();
        let command = msg["command"].as_str().unwrap();
        let id = msg["runId"].as_str().unwrap();
        let mut response = envelope(id, seq, command);
        if run.is_empty() {
            ensure!(
                seq == 0 && command == "hello" && msg["payload"].is_null(),
                "Invalid handshake"
            );
            run = id.into();
            response["ok"] = true.into();
            response["result"] = Value::Null;
            reply(&mut output, &response)?;
            continue;
        }
        ensure!(id == run, "Run ID changed");
        if last != 0 && seq == last && msg == previous {
            reply(&mut output, &cached)?;
            continue;
        }
        let bad_sequence = last.checked_add(1) != Some(seq);
        if bad_sequence || !state.allows(command) {
            response["ok"] = false.into();
            response["fatal"] = false.into();
            response["error"] = if bad_sequence {
                "invalid sequence or replay"
            } else {
                "invalid state or command"
            }
            .into();
            reply(&mut output, &response)?;
            continue;
        }
        match catch_unwind(AssertUnwindSafe(|| handler(command, &msg["payload"])))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("unknown handler exception")))
        {
            Ok(value) => {
                response["ok"] = true.into();
                response["result"] = value;
            }
            Err(e) => {
                response["ok"] = false.into();
                response["fatal"] = true.into();
                response["error"] = e.to_string().into();
                reply(&mut output, &response)?;
                return Err(e);
            }
        }
        reply(&mut output, &response)?;
        if terminal(command) {
            return Ok(());
        }
        state = if command == "pause" {
            State::Paused
        } else {
            State::Running
        };
        last = seq;
        previous = msg;
        cached = response;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_frames_never_reach_handler() {
        let mut hello = envelope("test", 0, "hello");
        hello["payload"] = Value::Null;
        let mut start = envelope("test", 1, "start");
        start["payload"] = Value::Null;
        let mut changed = start.clone();
        changed["runId"] = "other".into();
        let mut extra = start.clone();
        extra["extra"] = true.into();
        for (frame, count) in [
            (format!("{start}\n"), 0),
            (format!("{hello}\r\n{start}"), 1),
            (format!("{hello}\n{changed}\n"), 1),
            (format!("{hello}\n{extra}\n"), 1),
            (format!("{hello}\n{{broken\n"), 1),
        ] {
            let mut calls = 0;
            let mut output = Vec::new();
            assert!(
                serve(frame.as_bytes(), &mut output, |_, _| {
                    calls += 1;
                    Ok(Value::Null)
                })
                .is_err()
            );
            assert_eq!(calls, 0);
            assert_eq!(output.iter().filter(|&&b| b == b'\n').count(), count);
        }
    }
}
