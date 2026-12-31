//! 将少量连续的 v1 单步请求一同写入。响应仍按原序号逐帧校验和交付。
use super::{MAX_LINE, WorkerProcess, envelope, response, unpack};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::time::{Duration, Instant};

// 请求必须能在读取首个响应前完整发出。预留足够管道空间，不限制单帧响应的合法长度。
const REQUEST_LIMIT: usize = 4096;

fn requests(run: &str, first: u64, count: usize) -> Result<Option<Vec<u8>>> {
    ensure!((1..=16).contains(&count), "连续步数必须在 1 到 16 之间。");
    ensure!(
        first.checked_add(count as u64 - 1).is_some(),
        "工作进程请求序号溢出。"
    );
    if run.len() > REQUEST_LIMIT / count {
        return Ok(None);
    }
    let mut msg = envelope(run, first, "step");
    msg["payload"] = Value::Null;
    let mut bytes = Vec::with_capacity(REQUEST_LIMIT);
    for i in 0..count {
        msg["seq"] = (first + i as u64).into();
        serde_json::to_writer(&mut bytes, &msg)?;
        bytes.push(b'\n');
        if bytes.len() > REQUEST_LIMIT {
            return Ok(None);
        }
    }
    Ok(Some(bytes))
}

// 只缓存跨读取的当前行。超时覆盖完整的一行，收到部分数据不能重置时限。
fn read_lines<const LIMIT: usize>(
    count: usize,
    timeout: Duration,
    mut deadline: Instant,
    mut read: impl FnMut(&mut [u8], Instant) -> Result<usize>,
    mut accept: impl FnMut(usize, &[u8]) -> Result<()>,
) -> Result<()> {
    let mut buf = [0; 16384];
    let mut partial = Vec::new();
    let mut index = 0;
    while index < count {
        let n = read(&mut buf, deadline)?;
        ensure!(n != 0, "工作进程响应提前结束。");
        let mut rest = &buf[..n];
        while !rest.is_empty() {
            let Some(end) = rest.iter().position(|&b| b == b'\n') else {
                ensure!(partial.len() + rest.len() <= LIMIT + 1, "响应行过长。");
                partial.extend_from_slice(rest);
                break;
            };
            let (part, next) = rest.split_at(end + 1);
            ensure!(
                index + 1 < count || next.is_empty(),
                "工作进程返回了额外数据。"
            );
            let line = if partial.is_empty() {
                part
            } else {
                partial.extend_from_slice(part);
                &partial[..]
            };
            ensure!(
                line.len() <= LIMIT + 1 + usize::from(line.ends_with(b"\r\n")),
                "响应行过长。"
            );
            accept(index, line)?;
            index += 1;
            partial.clear();
            rest = next;
            deadline = Instant::now() + timeout;
        }
    }
    Ok(())
}

impl WorkerProcess {
    pub(crate) fn request_steps(
        &self,
        first_seq: u64,
        count: usize,
        mut accept: impl FnMut(Value, bool) -> Result<()>,
    ) -> Result<()> {
        let mut cached = self.final_reply.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(cached.is_none(), "工作进程已经结束。");
        let lines = requests(&self.run, first_seq, count)?;
        let exchange = || -> Result<()> {
            let Some(mut bytes) = lines else {
                // 仅在任何请求发出之前回退。长标识沿用普通逐条交换的上限。
                for i in 0..count {
                    let seq = first_seq + i as u64;
                    accept(
                        self.request_locked(&mut cached, seq, "step", &Value::Null)?,
                        true,
                    )?;
                }
                return Ok(());
            };
            let deadline = Instant::now() + self.timeout;
            self.child.write_request(&mut bytes, deadline)?;
            read_lines::<MAX_LINE>(
                count,
                self.timeout,
                deadline,
                |buf, until| self.child.read_response(buf, until),
                |i, line| {
                    let msg = response(&self.run, first_seq + i as u64, "step", line)?;
                    accept(unpack(msg)?, i + 1 == count)
                },
            )
        };
        // 还有未读响应时不能重发、重用或猜测最终提交序号。
        exchange().inspect_err(|_| self.terminate())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Read;

    #[test]
    fn requests_keep_the_v1_order_and_size_limit() -> Result<()> {
        let run = "仿真\n\"1";
        let bytes = requests(run, 97, 16)?.unwrap();
        assert!(bytes.len() <= REQUEST_LIMIT);
        let mut lines = bytes.split_inclusive(|&b| b == b'\n');
        for seq in 97..113 {
            let mut msg = envelope(run, seq, "step");
            msg["payload"] = Value::Null;
            assert_eq!(lines.next().unwrap(), format!("{msg}\n").as_bytes());
        }
        assert!(lines.next().is_none());
        assert!(requests("x", 1, 0).is_err());
        assert!(requests("x", 1, 17).is_err());
        assert!(requests("x", u64::MAX, 2).is_err());
        assert!(requests(&"x".repeat(300), 1, 16)?.is_none());
        assert!(requests(&"\n".repeat(128), 1, 16)?.is_none());
        Ok(())
    }

    #[test]
    fn splits_and_coalesced_lines_preserve_order_and_deadlines() -> Result<()> {
        let chunks: &[&[u8]] = &[b"12", b"34\r", b"\n5\n67", b"89\n"];
        let mut chunks = chunks.iter();
        let first = Instant::now() + Duration::from_secs(1);
        let mut deadlines = Vec::new();
        let mut seen = Vec::new();
        read_lines::<4>(
            3,
            Duration::from_secs(2),
            first,
            |buf, deadline| {
                deadlines.push(deadline);
                let data = chunks.next().unwrap();
                buf[..data.len()].copy_from_slice(data);
                Ok(data.len())
            },
            |i, line| {
                assert_eq!(i, seen.len());
                seen.push(serde_json::from_slice::<u64>(line)?);
                Ok(())
            },
        )?;
        assert_eq!(seen, [1234, 5, 6789]);
        assert_eq!(deadlines[..3], [first; 3]);
        assert!(deadlines[3] > first);
        Ok(())
    }

    #[test]
    fn invalid_or_incomplete_tail_keeps_only_the_accepted_prefix() {
        for tail in ["12345\n", "12345\r\n", "123456", "12", "1\n2\n"] {
            let data = format!("0\n{tail}");
            let mut input = data.as_bytes();
            let mut seen = 0;
            let result = read_lines::<4>(
                2,
                Duration::from_secs(1),
                Instant::now(),
                |buf, _| Ok(input.read(buf)?),
                |_, _| {
                    seen += 1;
                    Ok(())
                },
            );
            assert!(result.is_err());
            assert_eq!(seen, 1);
        }
    }

    #[test]
    fn bad_sequence_or_callback_failure_stops_before_the_next_frame() {
        for wrong_seq in [true, false] {
            let mut data = Vec::new();
            for seq in [2, if wrong_seq { 5 } else { 3 }, 4] {
                let mut msg = envelope("x", seq, "step");
                msg["ok"] = true.into();
                msg["result"] = json!({"s":seq - 1});
                super::super::reply(&mut data, &msg).unwrap();
            }
            let mut input = &data[..];
            let mut seen = Vec::new();
            let result = read_lines::<MAX_LINE>(
                3,
                Duration::from_secs(1),
                Instant::now(),
                |buf, _| Ok(input.read(buf)?),
                |i, line| {
                    let reply = unpack(response("x", i as u64 + 2, "step", line)?)?;
                    ensure!(i != 1 || wrong_seq, "模拟记录失败");
                    seen.push(reply);
                    Ok(())
                },
            );
            assert!(result.is_err());
            assert_eq!(seen, [json!({"s":1})]);
        }
    }
}
