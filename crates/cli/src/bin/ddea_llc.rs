use anyhow::{Result, ensure};
use std::process::ExitCode;

fn run() -> Result<bool> {
    ensure!(std::env::args_os().len() == 1, "usage: ddea_llc");
    let report = ddea_cli::llc::report()?;
    serde_json::to_writer(std::io::stdout().lock(), &report)?;
    Ok(report["passed"] == true)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e:#}");
            ExitCode::from(2)
        }
    }
}
