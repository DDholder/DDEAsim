#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod bridge;
#[cfg(windows)]
mod config;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod payload;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use config::{Launch, Report};
    use windows::{
        Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW},
        core::{HSTRING, w},
    };
    let mut config = match Launch::parse(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[desktop_host] 命令行参数错误：{e:#}");
            return 1.into();
        }
    };
    let mut report = Report::new();
    if let Err(e) = config.resolve() {
        report.finish(2, format!("{e:#}"));
    } else if let Err(e) = native::run(&config, &mut report) {
        report.finish(4, format!("{e:#}"));
    }
    if report.code != 0 {
        eprintln!("[desktop_host] {}：{}", report.stage, report.message);
        if !config.smoke {
            unsafe {
                MessageBoxW(
                    None,
                    &HSTRING::from(&report.message),
                    w!("DDEAsim 桌面宿主错误"),
                    MB_ICONERROR,
                );
            }
        }
    }
    if config.smoke
        && let Err(e) = report.write(&config)
    {
        eprintln!("[desktop_host] 无法写入冒烟报告：{e:#}");
        return 4.into();
    }
    report.code.into()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("desktop_host 需要在已安装 WebView2 运行时的 Windows 上运行");
    std::process::exit(4);
}
