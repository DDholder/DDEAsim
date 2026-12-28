//! Comparison report generation and export to `.json`, `.md`, and
//! self-contained `.html` with full sweep provenance, valid/missing bands,
//! excluded invalid points, margins, and `caseId`-sorted batch summaries (A4e, V10, V11).

use crate::{
    BatchCaseResult, BatchSummary, Diagnostic, OperatingCondition, Result, SweepOverlayResult,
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
    let normalized_batch = batch_summary.map(BatchSummary::recomputed);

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

fn batch_bytes(bytes: u64, unavailable: bool) -> String {
    if unavailable {
        "未采集".into()
    } else {
        bytes.to_string()
    }
}

fn batch_resources(batch: &BatchSummary) -> String {
    let peak = batch_bytes(
        batch.max_peak_memory_bytes,
        batch.max_peak_memory_bytes == 0,
    );
    let output = batch_bytes(batch.total_output_bytes, batch.output_unavailable);
    let mut text = format!(
        "中位耗时 = {} ms | P95 耗时 = {} ms | 最大峰值内存 (B) = {peak} | 总输出 (B) = {output}",
        batch.median_elapsed_ms, batch.p95_elapsed_ms
    );
    if batch.source_format.as_deref() == Some("ddea.batch/1") {
        text.push_str("（平台批量结果，峰值仅统计已采集的单个工作进程）");
    }
    if let Some(ms) = batch.elapsed_ms {
        let _ = write!(text, " | 整批耗时 = {ms} ms");
    }
    text
}

fn batch_note(c: &BatchCaseResult) -> String {
    let mut notes = Vec::new();
    if !c.depends_on.is_empty() {
        notes.push(format!("前置：{}", c.depends_on.join("、")));
    } else if let Some(dep) = &c.depends_on_case_id {
        notes.push(format!("前置：{dep}"));
    }
    if c.open_loop == Some(true) {
        notes.push("开环重放（不向 L1 反馈）".into());
    }
    if let Some(id) = &c.result_run_id {
        notes.push(format!("求解记录：{id}"));
    }
    if let Some(reason) = c.reason.as_ref().or(c.not_executed_reason.as_ref()) {
        notes.push(format!("原因：{reason}"));
    } else if let Some(d) = c.diagnostics.first() {
        notes.push(d.message.clone());
    }
    notes.join("；")
}

fn comparison_lines(sweep: &SweepOverlayResult) -> Vec<String> {
    let mut lines = Vec::new();
    for pair in &sweep.comparisons {
        let id = pair.external_id.as_deref().unwrap_or("未导入");
        lines.push(format!(
            "电路 L1 {} · 外部 {} · 可比 {} 点。{}",
            pair.run_id, id, pair.compared, pair.message
        ));
        for point in &pair.differences {
            let w = point["omegaRadS"].as_f64().unwrap_or_default();
            let diff = match (point["gainDb"].as_f64(), point["phaseDeg"].as_f64()) {
                (Some(m), Some(p)) => format!("外部 − L1 为 {m:.5} dB、{p:.5}°"),
                _ => "缺测或不在共同有效频带内".to_owned(),
            };
            lines.push(format!(
                "{:.6} Hz（{w:.6} rad/s）· {diff}",
                w / std::f64::consts::TAU
            ));
        }
    }
    for c in &sweep.curves {
        if c.operating_condition.evidence.is_none() {
            let label = match c.source_kind {
                crate::SourceKind::L1Injection => "外部声明的 L1 标签，未核对注入清单。",
                crate::SourceKind::PrototypeMeasured => {
                    "外部样机记录，校准与测量不确定度待核，未验收。"
                }
                _ => continue,
            };
            lines.push(format!("{} · {label}", c.label));
        }
    }
    lines
}

pub fn render_comparison_markdown(report: &ComparisonReport) -> String {
    let mut md = String::new();
    let _ = writeln!(md, "# {}", report.title);
    let _ = writeln!(md);
    let _ = writeln!(
        md,
        "- 模式版本：`{}`（`{}`）",
        report.schema_version, report.report_type
    );
    let _ = writeln!(md, "- 生成时间（UTC）：`{}`", report.generated_at_utc);
    let _ = writeln!(md);

    if let Some(ref sweep) = report.sweep_overlay {
        let _ = writeln!(
            md,
            "## 扫频叠加分析（`{}`）",
            sweep.display_freq_unit.as_str()
        );
        let _ = writeln!(md);
        for line in comparison_lines(sweep) {
            let _ = writeln!(md, "- {}", escape_html(&line));
        }
        for curve in &sweep.curves {
            let _ = writeln!(
                md,
                "### {}（`{}`）",
                curve.label,
                curve.source_kind.as_str()
            );
            let _ = writeln!(md);
            let oc = &curve.operating_condition;
            let _ = writeln!(
                md,
                "- **数据来源溯源**：`{}` | **环路符号**：`{}`",
                curve.source_kind.as_str(),
                curve.loop_sign
            );
            let _ = writeln!(
                md,
                "- **工况条件**：Vin={}, Vout={}, Iout={}, Rload={}, fsw={}, 温度={}, 注入点={}, 返回点={}",
                format_opt_f64(oc.vin_v, " V"),
                format_opt_f64(oc.vout_v, " V"),
                format_opt_f64(oc.iout_a, " A"),
                format_opt_f64(oc.load_ohm, " Ω"),
                format_opt_f64(oc.switching_hz, " Hz"),
                format_opt_f64(oc.temp_c, " °C"),
                oc.injection_point.as_deref().unwrap_or("—"),
                oc.return_point.as_deref().unwrap_or("—"),
            );
            if let Some(note) = &oc.note {
                let _ = writeln!(md, "- **工况备注**：{}", escape_html(note));
            }
            let _ = writeln!(
                md,
                "- **有效点数**：{} | **已排除无效点数**：{}",
                curve.valid_points.len(),
                curve.invalid_points.len()
            );

            let _ = writeln!(md, "\n#### 有效频段\n");
            let _ = writeln!(
                md,
                "| 频段 | 起始 (rad/s) | 结束 (rad/s) | 起始 (Hz) | 结束 (Hz) | 点数 |"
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
                let _ = writeln!(md, "\n#### 缺失 / 断带区间\n");
                let _ = writeln!(md, "| 起始 (rad/s) | 结束 (rad/s) | 原因 |");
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
                let _ = writeln!(md, "\n#### 已排除的无效点\n");
                let _ = writeln!(
                    md,
                    "| 频率 (Hz) | 角频率 (rad/s) | 幅值 (dB) | 相位 (°) | 原因 |"
                );
                let _ = writeln!(md, "|---:|---:|---:|---:|---|");
                for p in &curve.invalid_points {
                    let _ = writeln!(
                        md,
                        "| {:.3} | {:.3} | {} | {} | `{}` |",
                        p.freq_hz,
                        p.omega_rad_s,
                        format_opt_f64(Some(p.mag_db), ""),
                        format_opt_f64(Some(p.phase_deg), ""),
                        p.reason.as_deref().unwrap_or("invalid")
                    );
                }
            }

            let _ = writeln!(md, "\n#### 穿越点与稳定裕度\n");
            if curve.crossovers.is_empty() {
                let _ = writeln!(md, "_有效频段内未检测到穿越点。_");
            } else {
                let _ = writeln!(
                    md,
                    "| 类型 | 频段 | 角频率 (rad/s) | 频率 (Hz) | 幅值 (dB) | 相位 (°) | 裕度 |"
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
        let _ = writeln!(md, "## 批量汇总（`{}`）", batch.batch_id);
        let _ = writeln!(md);
        let _ = writeln!(
            md,
            "- **全部通过**：`{}` | 总数：{} | 已完成：{} | 失败：{} | 已取消：{} | 未执行：{}",
            batch.all_passed,
            batch.total_cases,
            batch.completed_count,
            batch.failed_count,
            batch.cancelled_count,
            batch.not_executed_count
        );
        let _ = writeln!(md, "- **资源统计**：{}", batch_resources(batch));
        let _ = writeln!(md, "\n### 用例列表（按 `caseId` 排序）\n");
        let _ = writeln!(
            md,
            "| caseId | 状态 | 耗时 (ms) | 峰值内存 (B) | 输出 (B) | THD (%) | 效率 | 备注 |"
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
            let note = escape_html(&batch_note(c))
                .replace('|', "\\|")
                .replace(['\r', '\n'], " ");
            let _ = writeln!(
                md,
                "| `{}` | `{}` | {} | {} | {} | {} | {} | {} |",
                c.case_id,
                c.status,
                c.elapsed_ms,
                batch_bytes(c.peak_memory_bytes, c.peak_memory_bytes == 0),
                batch_bytes(c.output_bytes, c.output_unavailable),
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
        "<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n<style>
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
        "<h1>{}</h1>\n<div class=\"meta\">报告类型：<code>{}</code> | 模式版本：<code>{}</code> | 生成时间（UTC）：<code>{}</code></div>",
        escape_html(&report.title),
        escape_html(&report.report_type),
        escape_html(&report.schema_version),
        escape_html(&report.generated_at_utc)
    );

    if let Some(ref sweep) = report.sweep_overlay {
        let _ = writeln!(
            html,
            "<h2>扫频叠加分析（{}）</h2>",
            escape_html(sweep.display_freq_unit.as_str())
        );
        for line in comparison_lines(sweep) {
            let _ = writeln!(html, "<p>{}</p>", escape_html(&line));
        }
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
                "<p><strong>环路符号：</strong> {} | <strong>Vin：</strong> {} | <strong>Vout：</strong> {} | <strong>Iout：</strong> {} | <strong>温度：</strong> {} | <strong>注入点：</strong> {} | <strong>返回点：</strong> {}</p>",
                curve.loop_sign,
                escape_html(&format_opt_f64(oc.vin_v, " V")),
                escape_html(&format_opt_f64(oc.vout_v, " V")),
                escape_html(&format_opt_f64(oc.iout_a, " A")),
                escape_html(&format_opt_f64(oc.temp_c, " °C")),
                escape_html(oc.injection_point.as_deref().unwrap_or("—")),
                escape_html(oc.return_point.as_deref().unwrap_or("—"))
            );
            if let Some(note) = &oc.note {
                let _ = writeln!(
                    html,
                    "<p><strong>工况备注：</strong>{}</p>",
                    escape_html(note)
                );
            }

            let _ = writeln!(
                html,
                "<h4>有效频段</h4><table><tr><th>频段</th><th>起始 (rad/s)</th><th>结束 (rad/s)</th><th>起始 (Hz)</th><th>结束 (Hz)</th><th>点数</th></tr>"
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
                    "<h4>缺失 / 断带区间</h4><table><tr><th>起始 (rad/s)</th><th>结束 (rad/s)</th><th>原因</th></tr>"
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
                    "<h4>已排除的无效点</h4><table><tr><th>频率 (Hz)</th><th>角频率 (rad/s)</th><th>幅值 (dB)</th><th>相位 (°)</th><th>原因</th></tr>"
                );
                for p in &curve.invalid_points {
                    let _ = writeln!(
                        html,
                        "<tr><td>{:.3}</td><td>{:.3}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                        p.freq_hz,
                        p.omega_rad_s,
                        format_opt_f64(Some(p.mag_db), ""),
                        format_opt_f64(Some(p.phase_deg), ""),
                        escape_html(p.reason.as_deref().unwrap_or("invalid"))
                    );
                }
                let _ = writeln!(html, "</table>");
            }

            let _ = writeln!(
                html,
                "<h4>穿越点与稳定裕度</h4><table><tr><th>类型</th><th>频段</th><th>角频率 (rad/s)</th><th>频率 (Hz)</th><th>幅值 (dB)</th><th>相位 (°)</th><th>裕度</th></tr>"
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
            "<div class=\"card\"><h2>批量汇总（{}）</h2>",
            escape_html(&batch.batch_id)
        );
        let _ = writeln!(
            html,
            "<p><strong>全部通过：</strong> {} | 总数：{} | 已完成：{} | 失败：{} | 已取消：{} | 未执行：{}<br>{}</p>",
            batch.all_passed,
            batch.total_cases,
            batch.completed_count,
            batch.failed_count,
            batch.cancelled_count,
            batch.not_executed_count,
            batch_resources(batch)
        );
        let _ = writeln!(
            html,
            "<table><tr><th>caseId</th><th>状态</th><th>耗时 (ms)</th><th>峰值内存 (B)</th><th>输出 (B)</th><th>THD (%)</th><th>效率</th><th>备注</th></tr>"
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
            let note = batch_note(c);
            let _ = writeln!(
                html,
                "<tr><td><code>{}</code></td><td class=\"status-{}\">{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(&c.case_id),
                escape_html(&c.status),
                escape_html(&c.status),
                c.elapsed_ms,
                batch_bytes(c.peak_memory_bytes, c.peak_memory_bytes == 0),
                batch_bytes(c.output_bytes, c.output_unavailable),
                escape_html(&thd),
                escape_html(&eff),
                escape_html(&note)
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
            .map_err(|e| Diagnostic::new("report.io_error", format!("创建输出目录失败：{e}")))?;
    }

    let content = match format {
        ReportFormat::Json => serde_json::to_string_pretty(report)
            .map_err(|e| Diagnostic::new("report.serialize", e.to_string()))?,
        ReportFormat::Markdown => render_comparison_markdown(report),
        ReportFormat::Html => render_comparison_html(report),
    };

    fs::write(output_path, content.as_bytes())
        .map_err(|e| Diagnostic::new("report.io_error", format!("写入报告文件失败：{e}")))?;

    Ok(ReportExportResult {
        format,
        output_path: output_path.to_path_buf(),
        bytes_written: content.len(),
        message: format!("已导出对比报告至 {}", output_path.display()),
    })
}
