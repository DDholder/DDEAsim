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
            eprintln!("[desktop_host] CLI error: {e:#}");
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
        eprintln!("[desktop_host] {}: {}", report.stage, report.message);
        if !config.smoke {
            unsafe {
                MessageBoxW(
                    None,
                    &HSTRING::from(&report.message),
                    w!("DDEAsim Desktop Host Error"),
                    MB_ICONERROR,
                );
            }
        }
    }
    if config.smoke
        && let Err(e) = report.write(&config)
    {
        eprintln!("[desktop_host] Cannot write smoke report: {e:#}");
        return 4.into();
    }
    report.code.into()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("desktop_host requires Windows with the WebView2 runtime");
    std::process::exit(4);
}
