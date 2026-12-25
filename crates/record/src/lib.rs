//! P2 run evidence, verified replay and contiguous prefix recovery.
mod block;
mod recorder;
mod trust;

use anyhow::{Result, ensure};
use ddea_project::{BuckTiming, Diagnostics, canonical_json, read_json};
use serde_json::{Value, json};
use std::path::Path;

pub use recorder::Recorder;
pub use trust::authorize_builtin;
pub use trust::profile::{InstanceSamples, Operation, authorize_coupled_buck};

const FORMAT: &str = "ddea.p2/1";

/// Terminal session evidence. Unknown S (e.g. worker loss) is distinct from
/// the observed commits, and from the last block successfully published.
#[derive(Debug, Clone, Default)]
pub struct RunResult {
    pub status: String,
    pub error: String,
    pub last_seen: u64,
    pub durable: u64,
    pub final_commit_known: bool,
    pub complete: bool,
}

fn is_buck(snapshot: &Value) -> bool {
    snapshot["model"]["experiment"]["workload"]["kind"] == "buck-g1"
}

fn engine(buck: bool) -> &'static str {
    if buck { "buck-g1/1" } else { "sample-worker/1" }
}

// Derive the execution profile from frozen input, never from manifest flags.
fn matches_worker(snapshot: &Value, info: &Value, count: u64) -> bool {
    let model = &snapshot["model"];
    let work = &model["experiment"]["workload"];
    if info["workload"] != work["kind"]
        || info["steps"].as_u64() != Some(count)
        || info.get("fixedDuty").is_some() != model["experiment"].get("fixedDuty").is_some()
    {
        return false;
    }
    if is_buck(snapshot) && model.get("templates").is_some() {
        let Ok(compiled) = authorize_coupled_buck(snapshot) else {
            return false;
        };
        let pi = &info["pi"];
        if let Some(duty) = compiled.fixed_duty {
            if info["fixedDuty"].as_f64() != Some(duty) || info.get("pi").is_some() {
                return false;
            }
        } else if pi["kp"].as_f64() != Some(compiled.kp)
            || pi["ki"].as_f64() != Some(compiled.ki)
            || pi["bias"].as_f64() != Some(compiled.bias)
        {
            return false;
        }
    } else if authorize_builtin(snapshot).is_err() {
        return false;
    }
    match (model["kind"].as_str(), work["kind"].as_str()) {
        (Some("circuit"), Some("buck-g1")) => {
            BuckTiming::from_model(model).is_ok_and(|timing| count == timing.commits())
                && info["mode"] == work["mode"]
        }
        (Some("circuit"), Some("stimulus"))
        | (Some("control"), Some("pi-samples"))
        | (Some("circuit" | "control"), Some("instance-samples")) => work["samples"]
            .as_array()
            .is_some_and(|a| a.len() as u64 == count),
        _ => false,
    }
}

fn complete_buck(frames: &[Value], snapshot: &Value) -> bool {
    let Ok(timing) = BuckTiming::from_model(&snapshot["model"]) else {
        return false;
    };
    frames.len() as u64 == timing.commits()
        && frames.iter().enumerate().all(|(i, frame)| {
            let seq = i as u64 + 1;
            let expected = timing.tick(seq) as f64 * BuckTiming::TICK_SECONDS;
            frame["trace"]
                .as_array()
                .is_some_and(|a| a.len() == timing.rows(seq))
                && frame["time"]
                    .as_f64()
                    .is_some_and(|time| (time - expected).abs() <= 1e-12 * expected)
        })
        && frames[frames.len() - 1]["onlineVoutRms"]
            .as_f64()
            .is_some_and(|rms| rms.is_finite() && rms >= 0.0)
}

fn metrics(frames: &[Value], simulated: bool) -> Value {
    let events: usize = frames
        .iter()
        .map(|f| f["events"].as_array().unwrap().len())
        .sum();
    let mut value = json!({"samples": frames.len(), "events": events, "lastTime": frames.last().map(|f| &f["time"])});
    if simulated {
        value["onlineVoutRms"] = frames[frames.len() - 1]["onlineVoutRms"].clone();
    }
    value
}

/// Publish only after the recorder has flushed. The caller owns a fresh
/// run directory holding the frozen snapshot. The manifest is visible last.
pub fn publish_record(
    dir: &Path,
    id: &str,
    root: &str,
    snapshot: &Value,
    result: &RunResult,
    started: &Value,
    transitions: &[String],
) -> Result<Value> {
    let frames = Recorder::read_verified(dir);
    let buck = is_buck(snapshot);
    let completed = result.status == "completed";
    let simulated = buck && completed;
    ensure!(
        !result.status.is_empty()
            && result.durable <= result.last_seen
            && frames.len() as u64 == result.durable
            && (!completed
                || (result.complete
                    && result.final_commit_known
                    && result.last_seen != 0
                    && result.last_seen == result.durable
                    && matches_worker(snapshot, started, result.last_seen)
                    && (!buck || complete_buck(&frames, snapshot)))),
        "Cannot publish inconsistent terminal state"
    );
    let mut manifest = json!({
        "format": FORMAT, "engine": engine(buck), "executor": "worker", "platform": "windows",
        "authorization": "builtin-only", "runId": id, "projectRoot": root, "digest": snapshot["digest"],
        "status": result.status, "recordComplete": result.complete,
        "S": result.final_commit_known.then_some(result.last_seen), "lastSeen": result.last_seen,
        "D": result.durable, "worker": started, "transitions": transitions, "simulated": simulated
    });
    if let Some(toolchain) = snapshot["model"]["experiment"].get("toolchain") {
        manifest["toolchain"] = toolchain.clone();
    }
    let mut diagnostic = String::new();
    if !result.error.is_empty() {
        diagnostic = canonical_json(
            &json!({"code": format!("run.{}", result.status), "message": result.error,
            "lastSeen": result.last_seen, "D": result.durable}),
        );
        diagnostic.push('\n');
    }
    let metrics = canonical_json(&metrics(&frames, simulated)) + "\n";
    block::write_new(&dir.join("metrics.json"), metrics.as_bytes())?;
    block::write_new(&dir.join("diagnostics.jsonl"), diagnostic.as_bytes())?;
    let manifest_text = serde_json::to_string_pretty(&manifest)? + "\n";
    block::publish_file(&dir.join("manifest.json"), manifest_text.as_bytes())?;
    Ok(manifest)
}

/// Return all verified frames or structured project diagnostics. Only
/// `record.incomplete` permits a consumer to display a verified short prefix.
pub fn verify_record(dir: &Path, manifest: &Value, snapshot: &Value) -> Result<Vec<Value>> {
    let buck = is_buck(snapshot);
    let count = manifest["S"].as_u64().unwrap_or(0);
    if manifest["format"] != FORMAT
        || manifest["engine"] != engine(buck)
        || manifest["executor"] != "worker"
        || manifest["authorization"] != "builtin-only"
        || manifest["platform"] != "windows"
        || manifest["status"] != "completed"
        || manifest["simulated"] != buck
        || manifest["recordComplete"] != true
        || manifest["digest"] != snapshot["digest"]
        || count == 0
        || manifest["lastSeen"] != count
        || manifest["D"] != count
        || !matches_worker(snapshot, &manifest["worker"], count)
    {
        return Err(
            Diagnostics::one("record.invalid", "", "Expected a complete P2 worker record").into(),
        );
    }
    let frames = Recorder::read_verified(dir);
    if frames.len() as u64 != count {
        return Err(Diagnostics::one(
            "record.incomplete",
            "/D",
            format!("Verified prefix ends at {}", frames.len()),
        )
        .into());
    }
    if buck && !complete_buck(&frames, snapshot) {
        return Err(Diagnostics::one(
            "record.invalid",
            "",
            "Expected complete Buck traces and online RMS",
        )
        .into());
    }
    let mut issues = match read_json(dir.join("metrics.json")) {
        Ok(value) if value == metrics(&frames, buck) => return Ok(frames),
        Ok(_) => Diagnostics::default(),
        Err(error) => error.downcast::<Diagnostics>()?,
    };
    issues.push(
        "record.metrics",
        "",
        "Metrics do not match the verified frames",
    );
    Err(issues.into())
}
