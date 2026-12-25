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
    " | compare <目录A> <目录B> [--out <新报告.md>]",
    " | analyze <配置或 eka> (--preset <工况> | --settings <参数文件> | --l1 <已提交记录目录> [--window <通道映射>]) --out <新目录>",
    " [--copper <直流记录目录>] [--temperature-from <热记录目录>] [--source-from <双相电路记录目录>] [--resume <瞬态运行目录>] [--stop-s <暂停秒数>] [--cancel-file <取消标记文件>] [--progress]",
    " | plan <配置或 eka> (--preset <工况> | --settings <参数文件> | --l1 <已提交记录目录> [--window <通道映射>])"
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
    let load = || {
        if input == Path::new("eka") {
            return pcb::load(&pcb::demo::case_path("t04-gnd-a").map_err(err)?).map_err(err);
        }
        pcb::load(input).map_err(err)
    };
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
        (Some("verify"), []) if input.join("experiment.json").is_file() => {
            Ok(json!({"ok":true,"record":pcb::experiment::verify(input).map_err(err)?}))
        }
        (Some("verify"), []) => Ok(json!({"ok":true,"record":verify()?})),
        (Some(kind @ ("run" | "analyze" | "plan")), mut extra) => {
            let mut path = None;
            let mut setting = None;
            let mut mapping = None;
            let mut temperature = None;
            let mut source = None;
            let mut copper = None;
            let mut prior = None;
            let mut stop = None;
            let mut marker = None;
            let mut progress = false;
            while !extra.is_empty() {
                match extra {
                    [k, v, tail @ ..]
                        if k == "--out" && !v.is_empty() && path.is_none() && kind != "plan" =>
                    {
                        path = Some(Path::new(v));
                        extra = tail;
                    }
                    [k, v, tail @ ..]
                        if (k == "--settings" || k == "--preset" || k == "--l1")
                            && !v.is_empty()
                            && setting.is_none()
                            && kind != "run" =>
                    {
                        setting = Some((k, v));
                        extra = tail;
                    }
                    [k, v, tail @ ..]
                        if k == "--source-from"
                            && !v.is_empty()
                            && source.is_none()
                            && kind != "run" =>
                    {
                        source = Some(Path::new(v));
                        extra = tail;
                    }
                    [k, v, tail @ ..]
                        if k == "--temperature-from"
                            && !v.is_empty()
                            && temperature.is_none()
                            && kind != "run" =>
                    {
                        temperature = Some(Path::new(v));
                        extra = tail;
                    }
                    [k, v, tail @ ..]
                        if k == "--resume"
                            && !v.is_empty()
                            && prior.is_none()
                            && kind == "analyze" =>
                    {
                        prior = Some(Path::new(v));
                        extra = tail;
                    }
                    [k, v, tail @ ..] if k == "--stop-s" && stop.is_none() && kind == "analyze" => {
                        stop = Some(
                            v.to_str()
                                .and_then(|s| s.parse::<f64>().ok())
                                .ok_or_else(usage)?,
                        );
                        extra = tail;
                    }
                    [k, v, tail @ ..]
                        if k == "--copper"
                            && !v.is_empty()
                            && copper.is_none()
                            && kind == "analyze" =>
                    {
                        copper = Some(Path::new(v));
                        extra = tail;
                    }
                    [k, v, tail @ ..]
                        if k == "--window"
                            && !v.is_empty()
                            && mapping.is_none()
                            && kind != "run" =>
                    {
                        mapping = Some(Path::new(v));
                        extra = tail;
                    }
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
            if mapping.is_some() && setting.is_none_or(|(k, _)| k != "--l1") {
                return Err(usage());
            }
            let mut spec = match setting {
                Some((k, v)) if k == "--l1" => {
                    let map = if let Some(path) = mapping {
                        pcb::experiment::WindowMap::from_file(path).map_err(err)?
                    } else {
                        pcb::experiment::WindowMap::eka()
                    };
                    Some(
                        pcb::experiment::replay_from_l1(&frozen, Path::new(v), &map)
                            .map_err(err)?,
                    )
                }
                Some((k, v)) if k == "--preset" => Some(
                    pcb::experiment::preset(&frozen, v.to_str().ok_or_else(usage)?).map_err(err)?,
                ),
                Some((_, v)) => {
                    Some(pcb::experiment::Experiment::from_file(Path::new(v)).map_err(err)?)
                }
                None if kind == "run" => None,
                _ => return Err(usage()),
            };
            if let (Some(s), Some(path)) = (&mut spec, temperature) {
                pcb::experiment::set_temperature(&frozen, s, path).map_err(err)?;
            }
            if let (Some(s), Some(path)) = (&mut spec, source) {
                pcb::experiment::set_source(&frozen, s, path).map_err(err)?;
            }
            if kind == "plan" {
                let exp = spec.ok_or_else(usage)?;
                if marker.is_some() || progress {
                    return Err(usage());
                }
                cancel_handler(true);
                let preview = exp.preview(&frozen, &CANCEL);
                cancel_handler(false);
                return Ok(json!({"ok":true,"experiment":exp,"preview":preview.map_err(err)?}));
            }
            if let Some(s) = &mut spec {
                pcb::experiment::continue_at(&frozen, s, prior, copper, stop).map_err(err)?;
            }
            let path = path.ok_or_else(usage)?;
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
                let notify = |event: pcb::Progress| {
                    if progress {
                        use std::io::Write;
                        let _ = writeln!(std::io::stderr().lock(), "{}", json!(event));
                    }
                };
                let result = if let Some(spec) = spec {
                    pcb::experiment::run(&frozen, &spec, copper, path, &CANCEL, notify)
                        .map(|v| json!(v))
                } else {
                    pcb::run(&frozen, path, &CANCEL, notify).map(|v| json!(v))
                };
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
            if input.join("experiment.json").is_file()
                || Path::new(other).join("experiment.json").is_file()
            {
                let result = pcb::experiment::compare(input, Path::new(other), out).map_err(err)?;
                return Ok(json!({"ok":true,"comparison":result}));
            }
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
