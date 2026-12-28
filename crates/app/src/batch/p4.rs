//! 平台只读导入。不要把调度输入当成套件执行，也不从残留文件推断成功。
use super::{BatchCaseMetrics, BatchCaseResult, BatchSolverStats, BatchSummary};
use crate::{Diagnostic, Result, RunDiagnosticEntry};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    success: bool,
    ok: Option<bool>,
    elapsed_ms: f64,
    cases: Vec<Attempt>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attempt {
    case_id: String,
    seed: i128,
    depends_on: Vec<String>,
    status: String,
    elapsed_ms: f64,
    output_bytes: Option<u64>,
    reason: Option<String>,
    run_id: Option<String>,
    run_dir: Option<PathBuf>,
    result: Option<Execution>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Execution {
    format: Option<String>,
    kind: Option<String>,
    case_id: Option<String>,
    summary: Option<Value>,
    frames_sha256: Option<String>,
    snapshot_sha256: Option<String>,
    ok: Option<bool>,
    status: Option<String>,
    simulated: Option<bool>,
    run_id: Option<String>,
    open_loop: Option<bool>,
    output: Option<PathBuf>,
    metrics: Option<BatchCaseMetrics>,
    solver_stats: Option<BatchSolverStats>,
    process: Option<Process>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Process {
    peak_worker_bytes: Option<u64>,
}

fn invalid(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("batch.schema_invalid", message)
}

// 用工况 ID 而非数组位置检查前置关系；只允许在前置全部成功后执行。
fn validate_graph(rows: &[Attempt]) -> Result<()> {
    let mut ids = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        if row.case_id.trim().is_empty() || ids.insert(&row.case_id, i).is_some() {
            return Err(invalid(format!("工况 ID 为空或重复：{}", row.case_id)));
        }
    }
    let mut children = vec![Vec::new(); rows.len()];
    let mut remaining = Vec::new();
    let mut ready = VecDeque::new();
    for (i, row) in rows.iter().enumerate() {
        let mut seen = BTreeSet::new();
        for dep in &row.depends_on {
            let Some(&parent) = ids.get(dep) else {
                return Err(invalid(format!("工况 {} 缺少前置工况 {dep}", row.case_id)));
            };
            if !seen.insert(dep)
                || (row.status == "succeeded" && rows[parent].status != "succeeded")
            {
                return Err(invalid(format!(
                    "工况 {} 的前置工况 {dep} 重复或未完成",
                    row.case_id
                )));
            }
            children[parent].push(i);
        }
        remaining.push(row.depends_on.len());
        if row.depends_on.is_empty() {
            ready.push_back(i);
        }
    }
    while let Some(i) = ready.pop_front() {
        for &child in &children[i] {
            remaining[child] -= 1;
            if remaining[child] == 0 {
                ready.push_back(child);
            }
        }
    }
    if remaining.iter().any(|&n| n > 0) {
        return Err(invalid("批量报告存在循环前置依赖。"));
    }
    Ok(())
}

fn convert(row: Attempt, base: &Path, cli: bool) -> Result<BatchCaseResult> {
    let id = &row.case_id;
    let result = row.result.unwrap_or_default();
    let l2 = result.format.as_deref() == Some("ddea.l2/1");
    let completed = row.status == "succeeded";
    if row.elapsed_ms < 0.0 || (row.output_bytes.is_none() && row.status != "failed") {
        return Err(invalid(format!("工况 {id} 耗时或输出字节数无效。")));
    }
    if completed {
        let attempt_ok = row.run_id.as_deref().is_some_and(|s| !s.trim().is_empty())
            && row
                .run_dir
                .as_ref()
                .is_some_and(|p| !p.as_os_str().is_empty());
        let result_ok = if cli || l2 {
            result.ok == Some(true)
                && result
                    .run_id
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                && if l2 {
                    result.status.as_deref() == Some("completed") && result.open_loop.is_some()
                } else {
                    result.simulated.is_some() && result.output.is_some()
                }
        } else {
            // 直接使用调度器时，执行回调的结果不一定是 CLI 求解记录。
            result.ok != Some(false)
        };
        if !attempt_ok || !result_ok || result.status.as_deref().is_some_and(|s| s != "completed") {
            return Err(invalid(format!(
                "工况 {id} 缺少已完成的求解记录，或终态相互矛盾。"
            )));
        }
    }
    let mut reason = row.reason;
    let status = match row.status.as_str() {
        "succeeded" if result.simulated == Some(false) => {
            reason = Some("平台已完成记录任务，但未执行仿真求解。".into());
            "not_executed"
        }
        "succeeded" => "completed",
        "skipped" => "not_executed",
        "failed" => "failed",
        "cancelled" => "cancelled",
        _ => return Err(invalid(format!("工况 {id} 不是有效的平台终态。"))),
    };
    let mut diagnostics = Vec::new();
    if status != "completed" {
        let message = reason
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid(format!("工况 {id} 缺少终态原因。")))?;
        diagnostics.push(RunDiagnosticEntry::new(
            if status == "failed" {
                "error"
            } else {
                "warning"
            },
            &format!("batch.{status}"),
            format!("工况 {id} 的平台记录：{message}"),
        ));
    }
    let study = if status == "completed"
        && result.format.as_deref() == Some(ddea_record::study::FORMAT)
    {
        if !matches!(result.kind.as_deref(), Some("pfc" | "llc"))
            || result.simulated != Some(true)
            || result.status.as_deref() != Some("completed")
            || result
                .case_id
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            || result
                .output
                .as_ref()
                .is_none_or(|p| p.as_os_str().is_empty())
            || !result.summary.as_ref().is_some_and(Value::is_object)
        {
            return Err(invalid(format!(
                "工况 {id} 缺少专项类别、指标或可打开的完成记录。"
            )));
        }
        Some(
            serde_json::json!({"kind":result.kind,"caseId":result.case_id,"summary":result.summary,
            "framesSha256":result.frames_sha256,"snapshotSha256":result.snapshot_sha256}),
        )
    } else {
        None
    };
    let run_dir = if status == "completed" && !l2 {
        result.output.map(|path| base.join(path))
    } else {
        None
    };
    Ok(BatchCaseResult {
        case_id: row.case_id,
        status: status.into(),
        not_executed_reason: reason.clone().filter(|_| status == "not_executed"),
        reason,
        seed: Some(row.seed),
        depends_on_case_id: match row.depends_on.as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        },
        depends_on: row.depends_on,
        run_id: row.run_id,
        attempt_dir: row.run_dir.map(|path| base.join(path)),
        result_run_id: result.run_id,
        result_format: result.format,
        study,
        open_loop: result.open_loop,
        simulated: result.simulated,
        run_dir,
        elapsed_ms: row.elapsed_ms,
        // memoryMiB 和 peakReservedMiB 都是申报额度，不是进程实测。
        peak_memory_bytes: result
            .process
            .and_then(|p| p.peak_worker_bytes)
            .unwrap_or_default(),
        output_bytes: row.output_bytes.unwrap_or_default(),
        output_unavailable: row.output_bytes.is_none(),
        solver_stats: result.solver_stats.filter(|_| status == "completed"),
        metrics: result.metrics.filter(|_| status == "completed"),
        diagnostics,
        ..Default::default()
    })
}

pub(super) fn import(value: Value, base: &Path) -> Result<BatchSummary> {
    let cli = value.get("format").is_some();
    if cli && value["format"] != "ddea.batch/1" {
        return Err(invalid("不支持此批量报告版本。"));
    }
    if value.get("success").is_none() {
        return Err(invalid(
            "需要已执行的批量结果，请选择平台输出目录中的 summary.json，而非调度清单。",
        ));
    }
    let report: Report =
        serde_json::from_value(value).map_err(|e| invalid(format!("平台批量结果格式错误：{e}")))?;
    if report.cases.is_empty()
        || report.elapsed_ms < 0.0
        || report.success != report.cases.iter().all(|r| r.status == "succeeded")
        || report.ok.is_some_and(|ok| ok != report.success)
    {
        return Err(invalid(
            "批量报告为空、耗时无效或整体状态与工况终态不一致。",
        ));
    }
    validate_graph(&report.cases)?;
    let cases = report
        .cases
        .into_iter()
        .map(|r| convert(r, base, cli))
        .collect::<Result<_>>()?;
    let mut summary = super::finalize_batch_summary(
        base.file_name()
            .and_then(|v| v.to_str())
            .unwrap_or("batch-summary"),
        "平台批量结果",
        cases,
        Vec::new(),
    );
    summary.source_format = Some("ddea.batch/1".into());
    summary.elapsed_ms = Some(report.elapsed_ms);
    Ok(summary)
}
