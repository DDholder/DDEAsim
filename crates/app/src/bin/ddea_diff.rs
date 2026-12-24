use ddea_app::*;
use serde_json::{Value, json};
use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Compare,
    Metrics,
    Export,
}
struct Args {
    mode: Mode,
    inputs: Vec<PathBuf>,
    out: Option<PathBuf>,
    json: bool,
    regression: bool,
    options: RegressionOptions,
    format: RawExportFormat,
}
fn usage(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("cli.usage", message)
}
fn parse(args: &[String]) -> Result<Args, Diagnostic> {
    let mode = if args.iter().any(|arg| arg == "--export-raw") {
        Mode::Export
    } else if args.iter().any(|arg| arg == "--metrics") {
        Mode::Metrics
    } else {
        Mode::Compare
    };
    let mut result = Args {
        mode,
        inputs: vec![],
        out: None,
        json: mode == Mode::Export,
        regression: false,
        options: RegressionOptions {
            check_online_metrics: mode == Mode::Compare,
            ..Default::default()
        },
        format: RawExportFormat::Json,
    };
    let mut thd = ThdConfig::default();
    let mut signals = vec![];
    let (mut start, mut end) = (None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let key = arg.as_str();
        let mut next = || {
            it.next()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| usage(format!("Missing value for {key}")))
        };
        let bad = || usage(format!("Invalid value for {key}"));
        let mut number = |min: f64| {
            next()?
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n >= min)
                .ok_or_else(bad)
        };
        if mode == Mode::Compare
            && key.starts_with('-')
            && !matches!(key, "--json" | "--time-tol" | "--rtol")
        {
            result.regression = true;
        }
        match (mode, key) {
            (Mode::Export, "--export-raw") | (Mode::Metrics, "--metrics") => {
                result.inputs.push(next()?.into())
            }
            (Mode::Export, "--out") | (Mode::Compare | Mode::Metrics, "--report") => {
                result.out = Some(next()?.into())
            }
            (Mode::Export, "--format") => {
                result.format = match next()?.as_str() {
                    "json" => RawExportFormat::Json,
                    "csv" => RawExportFormat::Csv,
                    _ => return Err(bad()),
                }
            }
            (Mode::Export, "--window-start")
            | (Mode::Compare | Mode::Metrics, "--steady-start") => {
                start = Some(number(f64::NEG_INFINITY)?)
            }
            (Mode::Export, "--window-end") | (Mode::Compare | Mode::Metrics, "--steady-end") => {
                end = Some(number(f64::NEG_INFINITY)?)
            }
            (Mode::Export, _) => return Err(usage(format!("Unknown export option: {key}"))),
            (_, "--json") => result.json = true,
            (Mode::Compare, "--time-tol") => result.options.diff.time_tol = number(0.)?,
            (Mode::Compare, "--rtol") => result.options.diff.rtol = number(0.)?,
            (Mode::Compare, "--metric-rtol") => result.options.metric_rtol = number(0.)?,
            (_, "--rms-recalc-rtol") => result.options.rms_recalc_rtol = number(0.)?,
            (_, "--check-metrics") => result.options.check_online_metrics = true,
            (_, "--thd-signal") => signals.push(next()?.clone()),
            (_, "--thd-freq") => {
                thd.fundamental_hz = number(0.)?;
                if thd.fundamental_hz == 0. {
                    return Err(bad());
                }
            }
            (_, "--thd-steady-start") => thd.steady_start_time = number(f64::NEG_INFINITY)?,
            (_, "--thd-cycles") => {
                thd.cycle_count = next()?.parse().ok().filter(|&n| n > 0).ok_or_else(bad)?
            }
            (_, "--thd-max-harmonic") => {
                thd.max_harmonic = next()?.parse().ok().filter(|&n| n >= 2).ok_or_else(bad)?
            }
            (Mode::Compare, s) if !s.starts_with('-') => result.inputs.push(s.into()),
            _ => return Err(usage(format!("Unknown option: {key}"))),
        }
    }
    if result.inputs.len() != if mode == Mode::Compare { 2 } else { 1 }
        || mode == Mode::Export && result.out.is_none()
    {
        return Err(usage(
            "Usage: ddea_diff <baseline> <candidate> [--json] [--report <path>] [--check-metrics]\n  or: ddea_diff --metrics <run_dir_or_fixture> [--json] [--thd-signal <id>]\n  or: ddea_diff --export-raw <fixture> --out <path> [--format json|csv]",
        ));
    }
    result.options.steady_window = match (start, end) {
        (None, None) => None,
        (Some(a), Some(b)) if a < b || mode == Mode::Export => Some(StatisticalWindow::new(a, b)),
        _ => return Err(usage("Provide both window boundaries with start < end")),
    };
    for id in signals {
        result.options.thd_configs.insert(id, thd.clone());
    }
    Ok(result)
}
fn metrics_text(doc: &Value) -> String {
    let w = &doc["statisticalWindow"];
    let mut s = format!(
        "METRICS SUMMARY ({})\n  window: [{}, {}] s\n",
        doc["source"].as_str().unwrap_or_default(),
        w["startTime"],
        w["endTime"]
    );
    if let Some(workload) = doc["workload"].as_str() {
        let _ = writeln!(
            s,
            "  workload: {workload} ({}), D={}",
            if doc["simulated"] == true {
                "simulated"
            } else {
                "not simulated"
            },
            doc["verifiedPrefixD"]
        );
    }
    for (id, m) in doc["signals"].as_object().into_iter().flatten() {
        let _ = writeln!(
            s,
            "  - {id}: count={} mean={} rms={} min={} max={}",
            m["sampleCount"], m["mean"], m["rms"], m["min"], m["max"]
        );
    }
    for (id, t) in doc["thd"].as_object().into_iter().flatten() {
        let _ = writeln!(
            s,
            "  - thd({id}): f0={} Hz thd={}% fundRms={}",
            t["fundamentalHz"], t["thdPercent"], t["fundamentalRms"]
        );
    }
    if let Some(e) = doc["energy"].as_object() {
        let _ = writeln!(
            s,
            "  - energy: in={} J out={} J residual={} J",
            e["inputEnergyJ"], e["outputEnergyJ"], e["balanceResidualJ"]
        );
    }
    let _ = writeln!(s, "PASSED: {}", doc["passed"]);
    s
}
fn write_report(path: &Path, doc: &Value) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    fs::write(path, format!("{doc:#}\n"))
}
fn execute(args: Args, source: &mut PathBuf) -> Result<bool, Diagnostic> {
    *source = args.inputs[0].clone();
    let o = &args.options;
    if args.mode == Mode::Export {
        let ds = load_waveform_fixture(source)?;
        *source = args.out.unwrap();
        let r = export_raw_waveform(
            &ds,
            source,
            &RawExportOptions {
                format: args.format,
                statistical_window: o.steady_window.clone(),
            },
        )?;
        let mut doc = json!({
            "ok": true, "exportType": "raw_uncompressed", "output": r.primary_path,
            "totalRawSamples": r.total_raw_samples, "statisticalWindow": r.statistical_window,
            "onlineMetrics": r.online_metrics
        });
        if let Some(path) = r.sidecar_meta_path {
            doc["sidecarMeta"] = json!(path);
        }
        println!("{doc:#}");
        return Ok(true);
    }
    let a = load_run_target(source)?;
    let (doc, text, passed) = if args.mode == Mode::Metrics {
        let doc = metrics_report(&a, o)?;
        let passed = doc["passed"] == true;
        let text = metrics_text(&doc);
        (doc, text, passed)
    } else {
        *source = args.inputs[1].clone();
        let b = load_run_target(source)?;
        if args.regression || a.is_run_directory || b.is_run_directory {
            let r = run_regression(&a, &b, o);
            (json!(r), format_regression_report_text(&r), r.passed)
        } else {
            let r = compare_runs(&a.dataset, &b.dataset, &o.diff);
            (json!(r), format_diff_report_text(&r), r.equivalent)
        }
    };
    if let Some(path) = args.out {
        *source = path;
        write_report(source, &doc).map_err(|e| Diagnostic::new("io.error", e.to_string()))?;
    }
    if args.json {
        println!("{doc:#}")
    } else {
        print!("{text}")
    }
    Ok(passed)
}
fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let mut source = PathBuf::from("<cli>");
    match parse(&args).and_then(|a| execute(a, &mut source)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => 3.into(),
        Err(e) => {
            let code = match e.code.as_str() {
                "cli.usage" => 1,
                "io.error" => 4,
                _ => 2,
            };
            if args
                .iter()
                .any(|a| matches!(a.as_str(), "--json" | "--export-raw"))
            {
                println!(
                    "{:#}",
                    json!({"ok":false,"source":source,"diagnostics":e.into_list()})
                );
            } else {
                for diagnostic in e.into_list() {
                    eprintln!("Error ({}): {diagnostic}", source.display());
                }
            }
            code.into()
        }
    }
}
