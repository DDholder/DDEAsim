//! Comparison report generation and export to `.json`, `.md`, and
//! self-contained `.html` with full sweep provenance, valid/missing bands,
//! excluded invalid points, margins, and `caseId`-sorted batch summaries (A4e, V10, V11).

use crate::{
    BatchSummary, Diagnostic, OperatingCondition, Result, SweepOverlayResult,
    finalize_batch_summary,
};
use serde::{Deserialize, Serialize};
use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReportFormat {
    #[default]
    Json,
    Markdown,
    Html,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComparisonReport {
    pub schema_version: String,
    pub report_type: String,
    pub generated_at_utc: String,
    pub title: String,
    #[serde(default)]
    pub operating_conditions: Vec<OperatingCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sweep_overlay: Option<SweepOverlayResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_summary: Option<BatchSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportExportResult {
    pub format: ReportFormat,
    pub output_path: PathBuf,
    pub bytes_written: usize,
    pub message: String,
}

pub fn utc_timestamp_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil_from_days algorithm (UTC).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub fn build_comparison_report(
    title: impl Into<String>,
    sweep_overlay: Option<SweepOverlayResult>,
    batch_summary: Option<BatchSummary>,
) -> ComparisonReport {
    let mut operating_conditions = Vec::new();
    if let Some(ref sweep) = sweep_overlay {
        for c in &sweep.curves {
            operating_conditions.push(c.operating_condition.clone());
        }
    }
    let normalized_batch =
        batch_summary.map(|b| finalize_batch_summary(b.batch_id, b.title, b.cases, b.diagnostics));

    ComparisonReport {
        schema_version: "1.0".into(),
        report_type: "ddea.comparison-report/1".into(),
        generated_at_utc: utc_timestamp_now(),
        title: title.into(),
        operating_conditions,
        sweep_overlay,
        batch_summary: normalized_batch,
    }
}

fn format_opt_f64(v: Option<f64>, suffix: &str) -> String {
    match v {
        Some(x) if x.is_finite() => format!("{x:.4}{suffix}"),
        _ => "—".into(),
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn render_comparison_markdown(report: &ComparisonReport) -> String {
    let mut md = String::new();
    let _ = writeln!(md, "# {}", report.title);
    let _ = writeln!(md);
    let _ = writeln!(
        md,
        "- Schema: `{}` (`{}`)",
        report.schema_version, report.report_type
    );
    let _ = writeln!(md, "- Generated (UTC): `{}`", report.generated_at_utc);
    let _ = writeln!(md);

    if let Some(ref sweep) = report.sweep_overlay {
        let _ = writeln!(
            md,
            "## Frequency Sweep Overlay (`{}`)",
            sweep.display_freq_unit.as_str()
        );
        let _ = writeln!(md);
        for curve in &sweep.curves {
            let _ = writeln!(md, "### {} (`{}`)", curve.label, curve.source_kind.as_str());
            let _ = writeln!(md);
            let oc = &curve.operating_condition;
            let _ = writeln!(
                md,
                "- **Source Provenance**: `{}` | **Loop Sign**: `{}`",
                curve.source_kind.as_str(),
                curve.loop_sign
            );
            let _ = writeln!(
                md,
                "- **Operating Condition**: Vin={}, Vout={}, Iout={}, Rload={}, fsw={}, Temp={}, Injection={}, Return={}",
                format_opt_f64(oc.vin_v, " V"),
                format_opt_f64(oc.vout_v, " V"),
                format_opt_f64(oc.iout_a, " A"),
                format_opt_f64(oc.load_ohm, " ohm"),
                format_opt_f64(oc.switching_hz, " Hz"),
                format_opt_f64(oc.temp_c, " C"),
                oc.injection_point.as_deref().unwrap_or("—"),
                oc.return_point.as_deref().unwrap_or("—"),
            );
            let _ = writeln!(
                md,
                "- **Valid Points**: {} | **Excluded Invalid Points**: {}",
                curve.valid_points.len(),
                curve.invalid_points.len()
            );

            let _ = writeln!(md, "\n#### Valid Frequency Bands\n");
            let _ = writeln!(
                md,
                "| Band | Start (rad/s) | End (rad/s) | Start (Hz) | End (Hz) | Points |"
            );
            let _ = writeln!(md, "|---:|---:|---:|---:|---:|---:|");
            for b in &curve.valid_bands {
                let _ = writeln!(
                    md,
                    "| {} | {:.3} | {:.3} | {:.3} | {:.3} | {} |",
                    b.band_index, b.start_rad_s, b.end_rad_s, b.start_hz, b.end_hz, b.point_count
                );
            }

            if !curve.missing_bands.is_empty() {
                let _ = writeln!(md, "\n#### Missing / Gap Intervals\n");
                let _ = writeln!(md, "| Start (rad/s) | End (rad/s) | Reason |");
                let _ = writeln!(md, "|---:|---:|---|");
                for m in &curve.missing_bands {
                    let _ = writeln!(
                        md,
                        "| {:.3} | {:.3} | `{}` |",
                        m.start_rad_s, m.end_rad_s, m.reason
                    );
                }
            }

            if !curve.invalid_points.is_empty() {
                let _ = writeln!(md, "\n#### Excluded Invalid Points\n");
                let _ = writeln!(
                    md,
                    "| Freq (Hz) | Omega (rad/s) | Mag (dB) | Phase (deg) | Reason |"
                );
                let _ = writeln!(md, "|---:|---:|---:|---:|---|");
                for p in &curve.invalid_points {
                    let _ = writeln!(
                        md,
                        "| {:.3} | {:.3} | {:.3} | {:.2} | `{}` |",
                        p.freq_hz,
                        p.omega_rad_s,
                        p.mag_db,
                        p.phase_deg,
                        p.reason.as_deref().unwrap_or("invalid")
                    );
                }
            }

            let _ = writeln!(md, "\n#### Crossovers & Margins\n");
            if curve.crossovers.is_empty() {
                let _ = writeln!(md, "_No crossovers detected inside valid bands._");
            } else {
                let _ = writeln!(
                    md,
                    "| Kind | Band | Omega (rad/s) | Freq (Hz) | Mag (dB) | Phase (deg) | Margin |"
                );
                let _ = writeln!(md, "|---|---:|---:|---:|---:|---:|---:|");
                for x in &curve.crossovers {
                    let margin = if let Some(pm) = x.phase_margin_deg {
                        format!("PM = {pm:.2}°")
                    } else if let Some(gm) = x.gain_margin_db {
                        format!("GM = {gm:.2} dB")
                    } else {
                        "—".into()
                    };
                    let _ = writeln!(
                        md,
                        "| `{}` | {} | {:.3} | {:.3} | {:.3} | {:.2} | {} |",
                        x.kind,
                        x.band_index,
                        x.omega_rad_s,
                        x.freq_hz,
                        x.mag_db,
                        x.phase_deg,
                        margin
                    );
                }
            }
            let _ = writeln!(md);
        }
    }

    if let Some(ref batch) = report.batch_summary {
        let _ = writeln!(md, "## Batch Summary (`{}`)", batch.batch_id);
        let _ = writeln!(md);
        let _ = writeln!(
            md,
            "- **All Passed**: `{}` | Total: {} | Completed: {} | Failed: {} | Cancelled: {} | Not Executed: {}",
            batch.all_passed,
            batch.total_cases,
            batch.completed_count,
            batch.failed_count,
            batch.cancelled_count,
            batch.not_executed_count
        );
        let _ = writeln!(
            md,
            "- **Resources**: Median = {} ms | P95 = {} ms | Max Peak Memory = {} bytes | Total Output = {} bytes",
            batch.median_elapsed_ms,
            batch.p95_elapsed_ms,
            batch.max_peak_memory_bytes,
            batch.total_output_bytes
        );
        let _ = writeln!(md, "\n### Cases (Sorted by `caseId`)\n");
        let _ = writeln!(
            md,
            "| caseId | status | elapsedMs | peakMemBytes | outputBytes | THD (%) | Efficiency | Note |"
        );
        let _ = writeln!(md, "|---|---|---:|---:|---:|---:|---:|---|");
        for c in &batch.cases {
            let thd = c
                .metrics
                .as_ref()
                .and_then(|m| m.thd_percent)
                .map_or_else(|| "—".into(), |v| format!("{v:.3}%"));
            let eff = c
                .metrics
                .as_ref()
                .and_then(|m| m.efficiency)
                .map_or_else(|| "—".into(), |v| format!("{:.2}%", v * 100.0));
            let note = c
                .not_executed_reason
                .as_deref()
                .or_else(|| c.diagnostics.first().map(|d| d.message.as_str()))
                .unwrap_or("—");
            let _ = writeln!(
                md,
                "| `{}` | `{}` | {} | {} | {} | {} | {} | {} |",
                c.case_id,
                c.status,
                c.elapsed_ms,
                c.peak_memory_bytes,
                c.output_bytes,
                thd,
                eff,
                note
            );
        }
    }

    md
}

pub fn render_comparison_html(report: &ComparisonReport) -> String {
    let mut html = String::new();
    let _ = writeln!(
        html,
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n<style>
body{{font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;background:#0f172a;color:#e2e8f0;margin:24px;line-height:1.5}}
h1,h2,h3{{color:#f8fafc}}
.meta{{color:#94a3b8;font-size:13px;margin-bottom:20px}}
.card{{background:#1e293b;border:1px solid #334155;border-radius:8px;padding:16px;margin-bottom:18px}}
.badge{{display:inline-block;padding:2px 8px;border-radius:999px;font-size:12px;font-weight:600;margin-left:6px}}
.badge-L0_analytical{{background:#1d4ed8;color:#dbeafe}}
.badge-L1_injection{{background:#047857;color:#d1fae5}}
.badge-prototype_measured{{background:#b45309;color:#fef3c7}}
.status-completed{{color:#34d399;font-weight:600}}
.status-failed{{color:#f87171;font-weight:600}}
.status-cancelled{{color:#fbbf24;font-weight:600}}
.status-not_executed{{color:#94a3b8;font-weight:600}}
table{{border-collapse:collapse;width:100%;margin-top:8px;font-size:13px}}
th,td{{border:1px solid #334155;padding:6px 10px;text-align:left}}
th{{background:#0f172a;color:#cbd5e1}}
</style>\n</head>\n<body>",
        escape_html(&report.title)
    );
    let _ = writeln!(
        html,
        "<h1>{}</h1>\n<div class=\"meta\">Report Type: <code>{}</code> | Schema: <code>{}</code> | Generated (UTC): <code>{}</code></div>",
        escape_html(&report.title),
        escape_html(&report.report_type),
        escape_html(&report.schema_version),
        escape_html(&report.generated_at_utc)
    );

    if let Some(ref sweep) = report.sweep_overlay {
        let _ = writeln!(
            html,
            "<h2>Frequency Sweep Overlay ({})</h2>",
            escape_html(sweep.display_freq_unit.as_str())
        );
        for curve in &sweep.curves {
            let sk = curve.source_kind.as_str();
            let _ = writeln!(
                html,
                "<div class=\"card\"><h3>{} <span class=\"badge badge-{}\">{}</span></h3>",
                escape_html(&curve.label),
                escape_html(sk),
                escape_html(sk)
            );
            let oc = &curve.operating_condition;
            let _ = writeln!(
                html,
                "<p><strong>Loop Sign:</strong> {} | <strong>Vin:</strong> {} | <strong>Vout:</strong> {} | <strong>Iout:</strong> {} | <strong>Temp:</strong> {} | <strong>Injection:</strong> {}</p>",
                curve.loop_sign,
                escape_html(&format_opt_f64(oc.vin_v, " V")),
                escape_html(&format_opt_f64(oc.vout_v, " V")),
                escape_html(&format_opt_f64(oc.iout_a, " A")),
                escape_html(&format_opt_f64(oc.temp_c, " °C")),
                escape_html(oc.injection_point.as_deref().unwrap_or("—"))
            );

            let _ = writeln!(
                html,
                "<h4>Valid Bands</h4><table><tr><th>Band</th><th>Start (rad/s)</th><th>End (rad/s)</th><th>Start (Hz)</th><th>End (Hz)</th><th>Points</th></tr>"
            );
            for b in &curve.valid_bands {
                let _ = writeln!(
                    html,
                    "<tr><td>{}</td><td>{:.3}</td><td>{:.3}</td><td>{:.3}</td><td>{:.3}</td><td>{}</td></tr>",
                    b.band_index, b.start_rad_s, b.end_rad_s, b.start_hz, b.end_hz, b.point_count
                );
            }
            let _ = writeln!(html, "</table>");

            if !curve.missing_bands.is_empty() {
                let _ = writeln!(
                    html,
                    "<h4>Missing / Gap Intervals</h4><table><tr><th>Start (rad/s)</th><th>End (rad/s)</th><th>Reason</th></tr>"
                );
                for m in &curve.missing_bands {
                    let _ = writeln!(
                        html,
                        "<tr><td>{:.3}</td><td>{:.3}</td><td>{}</td></tr>",
                        m.start_rad_s,
                        m.end_rad_s,
                        escape_html(&m.reason)
                    );
                }
                let _ = writeln!(html, "</table>");
            }

            if !curve.invalid_points.is_empty() {
                let _ = writeln!(
                    html,
                    "<h4>Excluded Invalid Points</h4><table><tr><th>Freq (Hz)</th><th>Omega (rad/s)</th><th>Mag (dB)</th><th>Phase (deg)</th><th>Reason</th></tr>"
                );
                for p in &curve.invalid_points {
                    let _ = writeln!(
                        html,
                        "<tr><td>{:.3}</td><td>{:.3}</td><td>{:.3}</td><td>{:.2}</td><td>{}</td></tr>",
                        p.freq_hz,
                        p.omega_rad_s,
                        p.mag_db,
                        p.phase_deg,
                        escape_html(p.reason.as_deref().unwrap_or("invalid"))
                    );
                }
                let _ = writeln!(html, "</table>");
            }

            let _ = writeln!(
                html,
                "<h4>Crossovers &amp; Margins</h4><table><tr><th>Kind</th><th>Band</th><th>Omega (rad/s)</th><th>Freq (Hz)</th><th>Mag (dB)</th><th>Phase (deg)</th><th>Margin</th></tr>"
            );
            for x in &curve.crossovers {
                let margin = if let Some(pm) = x.phase_margin_deg {
                    format!("PM = {pm:.2}°")
                } else if let Some(gm) = x.gain_margin_db {
                    format!("GM = {gm:.2} dB")
                } else {
                    "—".into()
                };
                let _ = writeln!(
                    html,
                    "<tr><td>{}</td><td>{}</td><td>{:.3}</td><td>{:.3}</td><td>{:.3}</td><td>{:.2}</td><td>{}</td></tr>",
                    escape_html(&x.kind),
                    x.band_index,
                    x.omega_rad_s,
                    x.freq_hz,
                    x.mag_db,
                    x.phase_deg,
                    escape_html(&margin)
                );
            }
            let _ = writeln!(html, "</table></div>");
        }
    }

    if let Some(ref batch) = report.batch_summary {
        let _ = writeln!(
            html,
            "<div class=\"card\"><h2>Batch Summary ({})</h2>",
            escape_html(&batch.batch_id)
        );
        let _ = writeln!(
            html,
            "<p><strong>All Passed:</strong> {} | Total: {} | Completed: {} | Failed: {} | Cancelled: {} | Not Executed: {}<br>Median: {} ms | P95: {} ms | Max Peak Memory: {} bytes | Total Output: {} bytes</p>",
            batch.all_passed,
            batch.total_cases,
            batch.completed_count,
            batch.failed_count,
            batch.cancelled_count,
            batch.not_executed_count,
            batch.median_elapsed_ms,
            batch.p95_elapsed_ms,
            batch.max_peak_memory_bytes,
            batch.total_output_bytes
        );
        let _ = writeln!(
            html,
            "<table><tr><th>caseId</th><th>Status</th><th>Elapsed (ms)</th><th>Peak Mem (B)</th><th>Output (B)</th><th>THD (%)</th><th>Efficiency</th><th>Note</th></tr>"
        );
        for c in &batch.cases {
            let thd = c
                .metrics
                .as_ref()
                .and_then(|m| m.thd_percent)
                .map_or_else(|| "—".into(), |v| format!("{v:.3}%"));
            let eff = c
                .metrics
                .as_ref()
                .and_then(|m| m.efficiency)
                .map_or_else(|| "—".into(), |v| format!("{:.2}%", v * 100.0));
            let note = c
                .not_executed_reason
                .as_deref()
                .or_else(|| c.diagnostics.first().map(|d| d.message.as_str()))
                .unwrap_or("—");
            let _ = writeln!(
                html,
                "<tr><td><code>{}</code></td><td class=\"status-{}\">{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(&c.case_id),
                escape_html(&c.status),
                escape_html(&c.status),
                c.elapsed_ms,
                c.peak_memory_bytes,
                c.output_bytes,
                escape_html(&thd),
                escape_html(&eff),
                escape_html(note)
            );
        }
        let _ = writeln!(html, "</table></div>");
    }

    let _ = writeln!(html, "</body>\n</html>");
    html
}

/// Export a `ComparisonReport` to `.json`, `.md`, or self-contained `.html`.
pub fn export_comparison_report(
    report: &ComparisonReport,
    format: ReportFormat,
    output_path: &Path,
) -> Result<ReportExportResult> {
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| Diagnostic::new("report.io_error", format!("Create dir failed: {e}")))?;
    }

    let content = match format {
        ReportFormat::Json => serde_json::to_string_pretty(report)
            .map_err(|e| Diagnostic::new("report.serialize", e.to_string()))?,
        ReportFormat::Markdown => render_comparison_markdown(report),
        ReportFormat::Html => render_comparison_html(report),
    };

    fs::write(output_path, content.as_bytes())
        .map_err(|e| Diagnostic::new("report.io_error", format!("Write failed: {e}")))?;

    Ok(ReportExportResult {
        format,
        output_path: output_path.to_path_buf(),
        bytes_written: content.len(),
        message: format!("Exported comparison report to {}", output_path.display()),
    })
}
