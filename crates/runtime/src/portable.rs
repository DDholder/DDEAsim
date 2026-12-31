//! Unix worker transport. Both descriptors connect to one private duplex
//! socket, so shutdown wakes blocked reads and writes across threads.
use crate::process::MAX_LINE;
use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

pub struct Child {
    process: Mutex<std::process::Child>,
    socket: UnixStream,
}

fn remaining(deadline: Instant) -> Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    ensure!(!left.is_zero(), "Worker timeout");
    Ok(left)
}

fn transfer(result: io::Result<usize>) -> Result<usize> {
    match result {
        Ok(0) => bail!("Worker closed the pipe"),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            bail!("Worker timeout")
        }
        other => other.context("Worker pipe I/O"),
    }
}

impl Child {
    pub fn launch(exe: &Path) -> Result<Self> {
        let (socket, child) = UnixStream::pair()?;
        let process = Command::new(exe)
            .arg("--worker")
            .stdin(OwnedFd::from(child.try_clone()?))
            .stdout(OwnedFd::from(child))
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Self {
            process: Mutex::new(process),
            socket,
        })
    }

    pub fn stop(&self) {
        let _ = self.socket.shutdown(Shutdown::Both);
        let mut process = self.process.lock().unwrap_or_else(|e| e.into_inner());
        let _ = process.kill();
        let _ = process.wait();
    }

    pub fn wait_success(&self, deadline: Instant) -> Result<()> {
        loop {
            if let Some(status) = self
                .process
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .try_wait()?
            {
                ensure!(status.success(), "Abnormal worker exit");
                return Ok(());
            }
            std::thread::sleep(remaining(deadline)?.min(Duration::from_millis(1)));
        }
    }

    pub fn write_request(&self, mut request: &[u8], deadline: Instant) -> Result<()> {
        let mut socket = &self.socket;
        while !request.is_empty() {
            socket.set_write_timeout(Some(remaining(deadline)?))?;
            request = &request[transfer(socket.write(request))?..];
        }
        Ok(())
    }

    pub fn read_response(&self, buf: &mut [u8], deadline: Instant) -> Result<usize> {
        let mut socket = &self.socket;
        socket.set_read_timeout(Some(remaining(deadline)?))?;
        transfer(socket.read(buf))
    }

    pub fn exchange(&self, request: &[u8], deadline: Instant) -> Result<Vec<u8>> {
        self.write_request(request, deadline)?;
        let mut response = Vec::new();
        let mut buf = [0; 16384];
        while response.len() <= MAX_LINE + 1 {
            let n = self.read_response(&mut buf, deadline)?;
            response.extend_from_slice(&buf[..n]);
            if let Some(end) = buf[..n].iter().position(|b| *b == b'\n') {
                ensure!(
                    end + 1 == n
                        && response.len()
                            <= MAX_LINE + 1 + usize::from(response.ends_with(b"\r\n")),
                    "Invalid worker response framing"
                );
                return Ok(response);
            }
        }
        bail!("Invalid worker response framing");
    }
}
