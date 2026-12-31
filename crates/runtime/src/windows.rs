//! Private overlapped pipes. Do not inherit other runs' handles, and never
//! depend on the worker reading stdin in order to complete a cancellation.
use crate::process::MAX_LINE;
use anyhow::{Context, Result, bail, ensure};
use std::io;
use std::os::windows::{
    ffi::OsStrExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::Instant;
use windows_sys::Win32::{
    Foundation::*,
    Security::{
        Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::*,
    System::{IO::*, Pipes::*, Threading::*},
};

pub struct Child {
    process: OwnedHandle,
    input: OwnedHandle,
    output: OwnedHandle,
    ready: OwnedHandle,
    stopped: OwnedHandle,
}

fn checked(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        // All callers pass newly created, distinct kernel handles.
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }
}

fn success(status: i32) -> io::Result<()> {
    if status == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn pipe(write: bool, inherit: &SECURITY_ATTRIBUTES) -> Result<(OwnedHandle, OwnedHandle)> {
    let mut nonce = [0u8; 16];
    unsafe {
        ensure!(
            BCryptGenRandom(
                null_mut(),
                nonce.as_mut_ptr(),
                16,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG
            ) == 0,
            "Cannot generate private pipe name"
        );
        let name: Vec<_> = format!(r"\\.\pipe\ddea-{:032x}", u128::from_le_bytes(nonce))
            .encode_utf16()
            .chain([0])
            .collect();
        let mode = if write {
            PIPE_ACCESS_OUTBOUND
        } else {
            PIPE_ACCESS_INBOUND
        };
        let host = checked(CreateNamedPipeW(
            name.as_ptr(),
            FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE | mode,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65536,
            65536,
            0,
            null(),
        ))?;
        let child = checked(CreateFileW(
            name.as_ptr(),
            if write { GENERIC_READ } else { GENERIC_WRITE },
            0,
            inherit,
            OPEN_EXISTING,
            0,
            null_mut(),
        ))?;
        Ok((host, child))
    }
}

fn remaining(deadline: Instant) -> u32 {
    deadline
        .saturating_duration_since(Instant::now())
        .as_nanos()
        .div_ceil(1_000_000)
        .min((INFINITE - 1) as u128) as u32
}

impl Child {
    pub fn launch(exe: &Path) -> Result<Self> {
        let path: Vec<_> = exe.as_os_str().encode_wide().collect();
        ensure!(
            !path.contains(&0) && !path.contains(&(b'"' as u16)),
            "Invalid executable path"
        );
        let mut args: Vec<u16> = [b'"' as u16]
            .into_iter()
            .chain(path.iter().copied())
            .chain("\" --worker\0".encode_utf16())
            .collect();
        let path: Vec<_> = path.into_iter().chain([0]).collect();
        let inherit = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as _,
            bInheritHandle: 1,
            lpSecurityDescriptor: null_mut(),
        };
        let (input, stdin) = pipe(true, &inherit)?;
        let (output, stdout) = pipe(false, &inherit)?;
        // All storage referenced by the attribute list and startup structure
        // lives through CreateProcessW. Close the parent copies on return.
        unsafe {
            let stderr = checked(CreateFileW(
                windows_sys::w!("NUL"),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &inherit,
                OPEN_EXISTING,
                0,
                null_mut(),
            ))?;
            let ready = checked(CreateEventW(null(), 1, 0, null()))?;
            let stopped = checked(CreateEventW(null(), 1, 0, null()))?;
            let mut size = 0;
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
            ensure!(size > 0, "Failed to size process attribute list");
            let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
            let list = storage.as_mut_ptr().cast();
            success(InitializeProcThreadAttributeList(list, 1, 0, &mut size))?;
            let handles = [
                stdin.as_raw_handle(),
                stdout.as_raw_handle(),
                stderr.as_raw_handle(),
            ];
            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as _;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = handles[0];
            startup.StartupInfo.hStdOutput = handles[1];
            startup.StartupInfo.hStdError = handles[2];
            startup.lpAttributeList = list;
            let mut info = PROCESS_INFORMATION::default();
            let result = success(UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as _,
                handles.as_ptr().cast(),
                size_of_val(&handles),
                null_mut(),
                null(),
            ))
            .and_then(|_| {
                success(CreateProcessW(
                    path.as_ptr(),
                    args.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                    null(),
                    null(),
                    &startup.StartupInfo,
                    &mut info,
                ))
            });
            DeleteProcThreadAttributeList(list);
            result?;
            CloseHandle(info.hThread);
            Ok(Self {
                process: checked(info.hProcess)?,
                input,
                output,
                ready,
                stopped,
            })
        }
    }

    pub fn stop(&self) {
        unsafe {
            SetEvent(self.stopped.as_raw_handle());
            let process = self.process.as_raw_handle();
            if WaitForSingleObject(process, 0) == WAIT_TIMEOUT {
                TerminateProcess(process, ERROR_CANCELLED);
                WaitForSingleObject(process, INFINITE);
            }
        }
    }

    pub fn wait_success(&self, deadline: Instant) -> Result<()> {
        let process = self.process.as_raw_handle();
        let mut code = 0;
        unsafe {
            let status = WaitForSingleObject(process, remaining(deadline));
            ensure!(status != WAIT_TIMEOUT, "Worker exit timeout");
            ensure!(
                status == WAIT_OBJECT_0 && GetExitCodeProcess(process, &mut code) != 0 && code == 0,
                "Abnormal worker exit"
            );
        }
        Ok(())
    }

    fn transfer(&self, write: bool, bytes: &mut [u8], deadline: Instant) -> Result<usize> {
        ensure!(remaining(deadline) > 0, "Worker timeout");
        let handle = if write { &self.input } else { &self.output }.as_raw_handle();
        let event = self.ready.as_raw_handle();
        let mut op = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut count = 0;
        // One pending operation per stream. Keep op and bytes alive until the
        // completion has been drained, even on timeout or asynchronous stop.
        unsafe {
            let done = if write {
                WriteFile(
                    handle,
                    bytes.as_ptr(),
                    bytes.len() as _,
                    &mut count,
                    &mut op,
                )
            } else {
                ReadFile(
                    handle,
                    bytes.as_mut_ptr(),
                    bytes.len() as _,
                    &mut count,
                    &mut op,
                )
            };
            if done == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                    return Err(error).context("Worker pipe I/O");
                }
                let waits = [self.stopped.as_raw_handle(), event];
                let status = WaitForMultipleObjects(2, waits.as_ptr(), 0, remaining(deadline));
                if status != WAIT_OBJECT_0 + 1 {
                    CancelIoEx(handle, &op);
                    GetOverlappedResult(handle, &op, &mut count, 1);
                    if status == WAIT_TIMEOUT {
                        bail!("Worker timeout");
                    }
                    bail!("Worker terminated");
                }
                success(GetOverlappedResult(handle, &op, &mut count, 0))
                    .context("Worker pipe I/O")?;
            }
        }
        ensure!(count != 0, "Worker closed the pipe");
        Ok(count as usize)
    }

    pub fn write_request(&self, mut request: &mut [u8], deadline: Instant) -> Result<()> {
        while !request.is_empty() {
            let n = self.transfer(true, request, deadline)?;
            request = &mut request[n..];
        }
        Ok(())
    }

    pub fn read_response(&self, buf: &mut [u8], deadline: Instant) -> Result<usize> {
        self.transfer(false, buf, deadline)
    }

    pub fn exchange(&self, request: &mut [u8], deadline: Instant) -> Result<Vec<u8>> {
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
