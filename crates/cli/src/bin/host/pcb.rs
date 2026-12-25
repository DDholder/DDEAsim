//! PCB 子命令只负责编排参数和输出，计算、归档与桌面共用实现。
use super::{Failure, Reply};
use ddea_pcb::Diagnostic;
use ddea_runtime::pcb;
use serde_json::json;
use std::{
    ffi::OsString,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const USAGE: &str = concat!(
    "用法为 ddea pcb inspect <板文件> | preview <配置> | run <配置> --out <新目录>",
    " [--cancel-file <取消标记文件>] [--progress] | verify <记录目录>",
    " | compare <目录A> <目录B> [--out <新报告.md>]"
);
static CANCEL: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
unsafe extern "system" fn interrupt(event: u32) -> i32 {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT};
    if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
        CANCEL.store(true, Ordering::Relaxed);
        return 1;
    }
    0
}

fn cancel_handler(enabled: bool) {
    #[cfg(windows)]
    // SAFETY: 回调在进程整个生命周期有效，只修改原子取消位。
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(interrupt), enabled.into());
    }
    #[cfg(not(windows))]
    let _ = enabled;
}

fn failure(source: &Path, d: Diagnostic) -> Failure {
    let status = match d.code.as_str() {
        "pcb.cancelled" => 130,
        "pcb.record.invalid" => 3,
        "pcb.record.write" | "pcb.report.write" => 4,
        _ => 2,
    };
    Failure::diagnostics(status, source, json!([d]))
}

pub(super) fn dispatch(args: &[OsString]) -> Reply {
    let usage = || Failure::new(1, Path::new(""), "usage", "", USAGE);
    let [command, input, rest @ ..] = args else {
        return Err(usage());
    };
    if input.is_empty() {
        return Err(usage());
    }
    let input = Path::new(input);
    let err = |d| failure(input, d);
    let load = || pcb::load(input).map_err(err);
    let verify = || pcb::verify_record(input).map_err(err);
    match (command.to_str(), rest) {
        (Some("inspect"), []) => Ok(json!({"ok":true,"board":pcb::inspect(input).map_err(err)?})),
        (Some("preview"), []) => {
            let frozen = load()?;
            cancel_handler(true);
            let result = pcb::preview(&frozen, &CANCEL);
            cancel_handler(false);
            Ok(json!({"ok":true,"preview":result.map_err(err)?}))
        }
        (Some("verify"), []) => Ok(json!({"ok":true,"record":verify()?})),
        (Some("run"), [flag, path, extra @ ..]) if flag == "--out" && !path.is_empty() => {
            let mut extra = extra;
            let mut marker = None;
            let mut progress = false;
            while !extra.is_empty() {
                match extra {
                    [k, v, tail @ ..]
                        if k == "--cancel-file" && !v.is_empty() && marker.is_none() =>
                    {
                        let p = std::path::absolute(v).map_err(|_| usage())?;
                        if !ddea_project::local_root(&p) {
                            return Err(usage());
                        }
                        marker = Some(p);
                        extra = tail;
                    }
                    [k, tail @ ..] if k == "--progress" && !progress => {
                        progress = true;
                        extra = tail;
                    }
                    _ => return Err(usage()),
                }
            }
            let frozen = load()?;
            cancel_handler(true);
            let result = std::thread::scope(|scope| {
                let (end, watch) = std::sync::mpsc::channel::<()>();
                if let Some(marker) = marker {
                    if marker.exists() {
                        CANCEL.store(true, Ordering::Relaxed);
                    }
                    scope.spawn(move || {
                        while watch
                            .recv_timeout(Duration::from_millis(25))
                            .is_err_and(|e| e == std::sync::mpsc::RecvTimeoutError::Timeout)
                        {
                            if marker.exists() {
                                CANCEL.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                    });
                }
                let result = pcb::run(&frozen, Path::new(path), &CANCEL, |event| {
                    if progress {
                        use std::io::Write;
                        let _ = writeln!(std::io::stderr().lock(), "{}", json!(event));
                    }
                });
                drop(end);
                result.map_err(err)
            });
            cancel_handler(false);
            Ok(json!({"ok":true,"record":result?}))
        }
        (Some("compare"), [other, extra @ ..]) if !other.is_empty() => {
            let out = match extra {
                [] => None,
                [flag, path] if flag == "--out" && !path.is_empty() => Some(Path::new(path)),
                _ => return Err(usage()),
            };
            let a = verify()?;
            let b =
                pcb::verify_record(Path::new(other)).map_err(|d| failure(Path::new(other), d))?;
            let comparison = if let Some(path) = out {
                pcb::export_comparison(&a, &b, path).map_err(|d| failure(path, d))?
            } else {
                pcb::compare(&a, &b)
            };
            Ok(json!({"ok":true,"comparison":comparison}))
        }
        _ => Err(usage()),
    }
}
