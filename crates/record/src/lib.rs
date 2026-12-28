//! P2 run evidence, verified replay and contiguous prefix recovery.
mod block;
mod circuit;
pub mod control;
mod recorder;
pub mod study;
mod trust;

use anyhow::{Result, ensure};
use ddea_project::control_inspection::is_unified;
use ddea_project::{BuckGateDrive, BuckPlant, BuckTiming, Diagnostics, canonical_json, read_json};
use serde_json::{Value, json};
use std::path::Path;

pub use circuit::{CircuitTrace, circuit_worker, is_circuit_l1};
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

fn engine(snapshot: &Value) -> &'static str {
    if is_unified(&snapshot["model"]) {
        "control-unified/1"
    } else if is_circuit_l1(snapshot) {
        "circuit-l1/1"
    } else if is_buck(snapshot) {
        "buck-g1/1"
    } else {
        "sample-worker/1"
    }
}

// Derive the execution profile from frozen input, never from manifest flags.
fn matches_worker(snapshot: &Value, info: &Value, count: u64) -> bool {
    if is_circuit_l1(snapshot) || is_unified(&snapshot["model"]) {
        // 通道和时钟由对应的逐帧校验器从冻结计划逐项比对。
        return info["steps"].as_u64() == Some(count);
    }
    let model = &snapshot["model"];
    let work = &model["experiment"]["workload"];
    if info["workload"] != work["kind"]
        || info["steps"].as_u64() != Some(count)
        || info.get("fixedDuty").is_some() != model["experiment"].get("fixedDuty").is_some()
        || info.get("dutySource") != model["experiment"].get("dutySource")
    {
        return false;
    }
    if is_buck(snapshot) && model.get("templates").is_some() {
        let Ok(compiled) = authorize_coupled_buck(snapshot) else {
            return false;
        };
        let pi = &info["pi"];
        if compiled.duty_source.is_some() || compiled.fixed_duty.is_some() {
            if info["fixedDuty"].as_f64() != compiled.fixed_duty || info.get("pi").is_some() {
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

// 发布与重放共用同一套逐帧检查，无需为统计和末帧 RMS 留存整段 JSON。
struct Summary {
    count: u64,
    events: usize,
    last_time: Value,
    rms: Value,
    timing: Option<BuckTiming>,
    gate_drive: Option<BuckGateDrive>,
    valid_trace: bool,
    observations: Option<ddea_project::VoltageObservations>,
    circuit: Option<CircuitTrace>,
    control: Option<control::Trace>,
}

impl Summary {
    fn new(snapshot: &Value, worker: &Value, history: bool) -> Result<Self> {
        let timing = if is_buck(snapshot) {
            BuckTiming::from_model(&snapshot["model"]).ok()
        } else {
            None
        };
        let request = worker.get("voltageObservations");
        let observations = request
            .and_then(|r| ddea_project::VoltageObservations::parse(r, &snapshot["model"]).ok());
        Ok(Self {
            count: 0,
            events: 0,
            last_time: Value::Null,
            rms: Value::Null,
            timing,
            gate_drive: timing
                .and_then(|_| BuckPlant::from_model(&snapshot["model"]).ok()?.gate_drive),
            valid_trace: request.is_none() || observations.is_some(),
            observations,
            circuit: is_circuit_l1(snapshot)
                .then(|| CircuitTrace::new(snapshot, worker))
                .transpose()?,
            control: is_unified(&snapshot["model"])
                .then(|| {
                    if history {
                        control::Trace::from_record(snapshot, worker)
                    } else {
                        control::Trace::new(snapshot, worker)
                    }
                })
                .transpose()?,
        })
    }

    // 记录格式由冻结电路决定，不依赖工作进程自行声明的字段或列数。
    fn gate_trace(&self, frame: &Value, rows: &[Value]) -> bool {
        let units = &frame["units"];
        let values = &frame["values"];
        let Some(drive) = self.gate_drive else {
            return units.get("vge").is_none()
                && values.get("vge").is_none()
                && rows
                    .iter()
                    .all(|row| row.as_array().is_some_and(|r| r.len() == 4));
        };
        units["vge"] == "V"
            && units["gate"] == "1"
            && rows
                .last()
                .is_some_and(|r| r[4] == values["vge"] && r[3] == values["gate"])
            && rows.iter().all(|row| {
                row.as_array().is_some_and(|r| r.len() == 5)
                    && row[4].as_f64().is_some_and(|vge| {
                        (vge == 0. || vge == drive.high_v) && row[3] == u8::from(drive.enabled(vge))
                    })
            })
    }

    fn observe(&mut self, frame: &Value) {
        self.count += 1;
        self.events += frame["events"].as_array().unwrap().len();
        self.last_time = frame["time"].clone();
        if let Some(circuit) = &mut self.circuit {
            self.valid_trace &= circuit.observe(frame).is_ok();
        }
        if let Some(control) = &mut self.control {
            self.valid_trace &= control.observe(frame).is_ok();
        }
        if let Some(timing) = self.timing {
            let expected_plan = self
                .observations
                .as_ref()
                .filter(|_| self.count == 1)
                .map(|p| json!(p));
            self.valid_trace &= frame.get("voltageObservations") == expected_plan.as_ref()
                && match &self.observations {
                    Some(plan) => plan.valid_rows(frame, timing.rows(self.count)),
                    None => frame.get("voltageTrace").is_none(),
                };
            let expected = timing.tick(self.count) as f64 * BuckTiming::TICK_SECONDS;
            self.valid_trace &= frame["trace"]
                .as_array()
                .is_some_and(|a| a.len() == timing.rows(self.count) && self.gate_trace(frame, a))
                && self
                    .last_time
                    .as_f64()
                    .is_some_and(|time| (time - expected).abs() <= 1e-12 * expected);
            self.rms = frame["onlineVoutRms"].clone();
        }
    }

    fn complete_buck(&self) -> bool {
        self.timing.is_some_and(|t| self.count == t.commits())
            && self.valid_trace
            && self
                .rms
                .as_f64()
                .is_some_and(|rms| rms.is_finite() && rms >= 0.0)
    }

    fn metrics(&self, completed_buck: bool) -> Value {
        let mut value =
            json!({"samples": self.count, "events": self.events, "lastTime": self.last_time});
        if completed_buck {
            value["onlineVoutRms"] = self.rms.clone();
        }
        value
    }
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
    let completed = result.status == "completed";
    // 启动前中止没有进程元数据，仍可发布空的失败记录。
    let fallback;
    let unified = is_unified(&snapshot["model"]);
    let worker = if !completed && started.is_null() && (is_circuit_l1(snapshot) || unified) {
        fallback = if unified {
            control::worker(snapshot)?
        } else {
            circuit_worker(snapshot)?
        };
        &fallback
    } else {
        started
    };
    let mut summary = Summary::new(snapshot, worker, false)?;
    for frame in Recorder::verified_frames(dir) {
        summary.observe(&frame);
    }
    let buck = is_buck(snapshot);
    let simulated = (buck || is_circuit_l1(snapshot) || unified) && completed;
    ensure!(
        !result.status.is_empty()
            && result.durable <= result.last_seen
            && summary.count == result.durable
            && (!unified
                || ((result.last_seen == 0 || !started.is_null())
                    && worker["steps"]
                        .as_u64()
                        .is_some_and(|n| result.last_seen <= n)))
            && (!(is_circuit_l1(snapshot) || unified) || summary.valid_trace)
            && (!completed
                || (result.complete
                    && result.final_commit_known
                    && result.last_seen != 0
                    && result.last_seen == result.durable
                    && matches_worker(snapshot, started, result.last_seen)
                    && (!buck || summary.complete_buck()))),
        "记录帧数、计划或终止状态不一致，无法发布记录。"
    );
    let mut manifest = json!({
        "format": FORMAT, "engine": engine(snapshot), "executor": "worker", "platform": "windows",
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
    let metrics = canonical_json(&summary.metrics(buck && completed)) + "\n";
    block::write_new(&dir.join("metrics.json"), metrics.as_bytes())?;
    block::write_new(&dir.join("diagnostics.jsonl"), diagnostic.as_bytes())?;
    let manifest_text = serde_json::to_string_pretty(&manifest)? + "\n";
    block::publish_file(&dir.join("manifest.json"), manifest_text.as_bytes())?;
    Ok(manifest)
}

/// Return all verified frames or structured project diagnostics. Only
/// `record.incomplete` permits a consumer to display a verified short prefix.
pub fn verify_record(dir: &Path, manifest: &Value, snapshot: &Value) -> Result<Vec<Value>> {
    verify_record_with(dir, manifest, snapshot, |frames| frames.collect())
}

/// 消费者可在逐块校验过程中解码，但只能在整个记录通过校验后使用返回值。
/// 即使解码提前结束，也必须校验剩余块、记录长度和指标。
pub fn verify_record_with<T>(
    dir: &Path,
    manifest: &Value,
    snapshot: &Value,
    decode: impl FnOnce(&mut dyn Iterator<Item = Value>) -> T,
) -> Result<T> {
    let buck = is_buck(snapshot);
    let count = manifest["S"].as_u64().unwrap_or(0);
    if manifest["format"] != FORMAT
        || manifest["engine"] != engine(snapshot)
        || manifest["executor"] != "worker"
        || manifest["authorization"] != "builtin-only"
        || manifest["platform"] != "windows"
        || manifest["status"] != "completed"
        || manifest["simulated"]
            != (buck || is_circuit_l1(snapshot) || is_unified(&snapshot["model"]))
        || manifest["recordComplete"] != true
        || manifest["digest"] != snapshot["digest"]
        || count == 0
        || manifest["lastSeen"] != count
        || manifest["D"] != count
        || !matches_worker(snapshot, &manifest["worker"], count)
    {
        return Err(Diagnostics::one(
            "record.invalid",
            "",
            "需要完整且与输入一致的 P2 工作进程记录。",
        )
        .into());
    }
    let mut summary = Summary::new(snapshot, &manifest["worker"], true)?;
    let decoded = {
        let mut frames = Recorder::verified_frames(dir).inspect(|frame| summary.observe(frame));
        let decoded = decode(&mut frames);
        frames.for_each(drop);
        decoded
    };
    if is_circuit_l1(snapshot) && !summary.valid_trace {
        return Err(
            Diagnostics::one("record.invalid", "/waves", "电路样本与冻结计划不一致。").into(),
        );
    }
    if summary.control.is_some() && !summary.valid_trace {
        return Err(Diagnostics::one(
            "record.invalid",
            "/waves",
            "控制样本或事件与冻结计划不一致。",
        )
        .into());
    }
    if summary.count != count {
        return Err(Diagnostics::one(
            "record.incomplete",
            "/D",
            format!("仅前 {} 帧通过校验。", summary.count),
        )
        .into());
    }
    if buck && !summary.complete_buck() {
        return Err(Diagnostics::one(
            "record.invalid",
            "",
            "Expected complete Buck traces and online RMS",
        )
        .into());
    }
    let mut issues = match read_json(dir.join("metrics.json")) {
        Ok(value) if value == summary.metrics(buck) => return Ok(decoded),
        Ok(_) => Diagnostics::default(),
        Err(error) => error.downcast::<Diagnostics>()?,
    };
    issues.push("record.metrics", "", "指标与已校验的帧不一致。");
    Err(issues.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_decoder_exit_still_checks_later_blocks_and_metrics() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let snapshot = ddea_project::prepare_project(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/fixtures/buck.ddec"),
        )?;
        let mut writer = Recorder::new(dir.path(), 2, 4)?;
        for s in 1..=5 {
            writer.push(json!({"s":s,"time":s,"microstep":0,"values":{"duty":0.5},"events":[]}))?;
        }
        writer.flush()?;
        let manifest = publish_record(
            dir.path(),
            "r",
            "root",
            &snapshot,
            &RunResult {
                status: "completed".into(),
                last_seen: 5,
                durable: 5,
                final_commit_known: true,
                complete: true,
                ..Default::default()
            },
            &json!({"steps":5,"workload":"stimulus"}),
            &[],
        )?;
        let first = || verify_record_with(dir.path(), &manifest, &snapshot, |frames| frames.next());
        assert_eq!(first()?.unwrap()["s"], 1);
        std::fs::write(dir.path().join("metrics.json"), "{}")?;
        assert_eq!(
            first().unwrap_err().downcast::<Diagnostics>()?.0[0].code,
            "record.metrics"
        );
        std::fs::write(dir.path().join("waves/3.json"), "{}")?;
        assert_eq!(
            first().unwrap_err().downcast::<Diagnostics>()?.0[0].code,
            "record.incomplete"
        );
        Ok(())
    }
}
