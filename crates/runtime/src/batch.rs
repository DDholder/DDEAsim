//! Case-level scheduling. The executor owns its solver process and commit boundary.

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc;
use std::thread;
use std::time::Instant;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case<'a> {
    case_id: &'a str,
    #[serde(rename = "memoryMiB")]
    memory: u64,
    #[serde(default)]
    depends_on: Vec<&'a str>,
}

struct Plan<'a> {
    cases: Vec<Case<'a>>,
    children: Vec<Vec<usize>>,
    remaining: Vec<usize>,
    ready: VecDeque<usize>,
}

impl<'a> Plan<'a> {
    fn new(inputs: &'a [Value], budget: u64) -> Result<Self> {
        ensure!(!inputs.is_empty(), "Empty batch");
        let mut ids = BTreeMap::new();
        let mut cases = Vec::with_capacity(inputs.len());
        for (i, input) in inputs.iter().enumerate() {
            let case = Case::deserialize(input).with_context(|| format!("Invalid cases[{i}]"))?;
            let id = case.case_id;
            ensure!(!id.trim().is_empty(), "Empty caseId at cases[{i}]");
            ensure!(ids.insert(id, i).is_none(), "Duplicate caseId: {id}");
            let seed = &input["seed"];
            ensure!(seed.is_i64() || seed.is_u64(), "Invalid seed: {id}");
            ensure!(
                case.memory > 0 && case.memory <= budget,
                "Invalid or over-budget memoryMiB: {id}"
            );
            cases.push(case);
        }

        let mut children = vec![Vec::new(); cases.len()];
        let mut remaining = Vec::with_capacity(cases.len());
        let mut ready = VecDeque::new();
        for (i, case) in cases.iter().enumerate() {
            for dep in &case.depends_on {
                let &parent = ids
                    .get(dep)
                    .with_context(|| format!("{}: unknown dependency {dep}", case.case_id))?;
                ensure!(
                    children[parent].last() != Some(&i),
                    "{}: duplicate dependency {dep}",
                    case.case_id
                );
                children[parent].push(i);
            }
            remaining.push(case.depends_on.len());
            if case.depends_on.is_empty() {
                ready.push_back(i);
            }
        }

        // Reject even disconnected cycles before a single executor can write output.
        let mut counts = remaining.clone();
        let mut queue = ready.clone();
        while let Some(i) = queue.pop_front() {
            release(&children[i], &mut counts, &mut queue);
        }
        if let Some(i) = counts.iter().position(|&n| n != 0) {
            anyhow::bail!("Dependency cycle blocks {}", cases[i].case_id);
        }
        Ok(Self {
            cases,
            children,
            remaining,
            ready,
        })
    }

    fn finish(&mut self, i: usize, rows: &mut [Value]) {
        if rows[i]["status"] == "succeeded" {
            release(&self.children[i], &mut self.remaining, &mut self.ready);
            return;
        }
        // A failed edge is never released. Skip its descendants without recursion.
        let mut blocked = vec![i];
        while let Some(parent) = blocked.pop() {
            for &child in &self.children[parent] {
                if rows[child].is_null() {
                    let id = self.cases[parent].case_id;
                    let status = rows[parent]["status"].as_str().unwrap();
                    rows[child] = not_started("skipped", &format!("Dependency {id} {status}"));
                    blocked.push(child);
                }
            }
        }
    }
}

fn release(children: &[usize], counts: &mut [usize], ready: &mut VecDeque<usize>) {
    for &child in children {
        counts[child] -= 1;
        if counts[child] == 0 {
            ready.push_back(child);
        }
    }
}

fn not_started(status: &str, reason: &str) -> Value {
    json!({"status":status, "reason":reason, "elapsedMs":0, "outputBytes":0})
}

// Count regular files in this attempt only, never following symlinks to other runs.
fn output_bytes(dir: &Path) -> Result<u64> {
    ensure!(
        fs::symlink_metadata(dir)?.is_dir(),
        "Run directory was replaced"
    );
    let mut total = 0_u64;
    let mut dirs = vec![dir.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                dirs.push(entry.path());
            } else if kind.is_file() {
                total = total
                    .checked_add(entry.metadata()?.len())
                    .context("Output byte count overflow")?;
            }
        }
    }
    Ok(total)
}

fn attempt(
    input: &Value,
    out: &Path,
    cancel: &AtomicBool,
    execute: &impl Fn(&Value, &Path, &AtomicBool) -> Result<Value>,
) -> Value {
    if cancel.load(SeqCst) {
        return not_started("cancelled", "Batch cancelled before start");
    }
    let start = Instant::now();
    let run_id = Uuid::new_v4().to_string();
    let dir = out.join(&run_id);
    if let Err(error) = fs::create_dir(&dir) {
        return not_started("failed", &format!("Create run directory {run_id}: {error}"));
    }
    let mut row = if cancel.load(SeqCst) {
        not_started("cancelled", "Batch cancelled before execution")
    } else {
        match catch_unwind(AssertUnwindSafe(|| execute(input, &dir, cancel))) {
            Ok(Ok(value)) => {
                let mut row = json!({"status":"succeeded"});
                row["result"] = value;
                row
            }
            Ok(Err(error)) => {
                let cancelled = cancel.load(SeqCst) || dir.join("CANCEL").exists();
                let status = if cancelled { "cancelled" } else { "failed" };
                json!({"status":status, "reason":format!("{error:#}")})
            }
            Err(_) => not_started("failed", "Case executor panicked"),
        }
    };
    match output_bytes(&dir) {
        Ok(bytes) => row["outputBytes"] = json!(bytes),
        Err(error) => {
            row["status"] = json!("failed");
            row["reason"] = json!(format!("Measure output bytes: {error:#}"));
            row["outputBytes"] = Value::Null;
        }
    }
    row["runId"] = json!(run_id);
    row["runDir"] = json!(dir);
    row["elapsedMs"] = json!(start.elapsed().as_secs_f64() * 1000.0);
    row
}

fn parse(spec: &Value) -> Result<(u64, u64, &[Value], Plan<'_>)> {
    let limit = spec["maxParallel"]
        .as_u64()
        .filter(|&n| (1..=64).contains(&n))
        .context("Expected 1..64 concurrent jobs")?;
    let budget = spec["memoryMiB"]
        .as_u64()
        .filter(|&n| n > 0)
        .context("Invalid memoryMiB")?;
    let inputs = spec["cases"].as_array().context("Expected cases array")?;
    Ok((limit, budget, inputs, Plan::new(inputs, budget)?))
}

/// Validate scheduling constraints before freezing inputs or reserving output.
pub fn validate(spec: &Value) -> Result<()> {
    parse(spec).map(|_| ())
}

/// Run a validated batch in an existing output directory. The memory limit is
/// admission control on declared reservations, not a measurement of process RSS.
/// `execute` must observe cancellation (batch flag or its own directory's CANCEL),
/// reap its child and only return `Ok` once its output is committed and readable.
/// A later cancellation does not overturn an already committed success.
pub fn run(
    spec: &Value,
    out: &Path,
    cancel: &AtomicBool,
    execute: impl Fn(&Value, &Path, &AtomicBool) -> Result<Value> + Sync,
) -> Result<Value> {
    let start = Instant::now();
    let (limit, budget, inputs, mut plan) = parse(spec)?;
    ensure!(
        out.is_dir() && out.to_str().is_some(),
        "Invalid batch output directory"
    );
    let mut rows = vec![Value::Null; inputs.len()];
    let (mut active, mut reserved) = (0_u64, 0_u64);
    let (mut peak_parallel, mut peak_reserved) = (0, 0);
    let execute = &execute;
    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        loop {
            while active < limit && reserved < budget && !cancel.load(SeqCst) {
                // Backfill with a smaller ready case while a large one waits for memory.
                let Some(pos) = plan
                    .ready
                    .iter()
                    .position(|&i| plan.cases[i].memory <= budget - reserved)
                else {
                    break;
                };
                let i = plan.ready.remove(pos).unwrap();
                let send = tx.clone();
                let worker = thread::Builder::new().spawn_scoped(scope, move || {
                    // The scheduler owns a sender too, so it would wait forever
                    // if e.g. an executor-provided error panicked during formatting.
                    let row = catch_unwind(AssertUnwindSafe(|| {
                        attempt(&inputs[i], out, cancel, execute)
                    }))
                    .unwrap_or_else(|_| not_started("failed", "Case worker panicked"));
                    let _ = send.send((i, row));
                });
                if let Err(error) = worker {
                    rows[i] = not_started("failed", &format!("Start case worker: {error}"));
                    plan.finish(i, &mut rows);
                    continue;
                }
                active += 1;
                reserved += plan.cases[i].memory;
                peak_parallel = peak_parallel.max(active);
                peak_reserved = peak_reserved.max(reserved);
            }
            if active == 0 {
                break;
            }
            let (i, row) = rx.recv().unwrap();
            active -= 1;
            reserved -= plan.cases[i].memory;
            rows[i] = row;
            if !cancel.load(SeqCst) {
                plan.finish(i, &mut rows);
            }
        }
    });

    let mut total = Some(0_u64);
    for (i, row) in rows.iter_mut().enumerate() {
        if row.is_null() {
            ensure!(
                cancel.load(SeqCst),
                "Unresolved case: {}",
                plan.cases[i].case_id
            );
            *row = not_started("cancelled", "Batch cancelled before start");
        }
        row["caseId"] = json!(plan.cases[i].case_id);
        row["seed"] = inputs[i]["seed"].clone();
        row["memoryMiB"] = json!(plan.cases[i].memory);
        row["dependsOn"] = json!(plan.cases[i].depends_on);
        total = total.and_then(|n| n.checked_add(row["outputBytes"].as_u64()?));
    }
    rows.sort_unstable_by(|a, b| a["caseId"].as_str().cmp(&b["caseId"].as_str()));
    let mut summary = json!({
        "success": rows.iter().all(|r| r["status"] == "succeeded"),
        "maxParallel":limit, "memoryMiB":budget,
        "peakParallel":peak_parallel, "peakReservedMiB":peak_reserved,
        "elapsedMs":start.elapsed().as_secs_f64() * 1000.0, "outputBytes":total,
    });
    summary["cases"] = Value::Array(rows);
    Ok(summary)
}

#[cfg(test)]
mod tests;
