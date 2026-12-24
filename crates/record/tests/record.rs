use anyhow::Result;
use ddea_project::{Diagnostics, lock_project, prepare_project, read_json, read_project};
use ddea_record::{Recorder, RunResult, publish_record, verify_record};
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::tempdir;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/platform/fixtures/buck.ddec"
);

fn completed(count: u64) -> RunResult {
    RunResult {
        status: "completed".into(),
        error: String::new(),
        last_seen: count,
        durable: count,
        final_commit_known: true,
        complete: true,
    }
}

fn reject(dir: &Path, manifest: &Value, snapshot: &Value, code: &str) {
    let error = verify_record(dir, manifest, snapshot).unwrap_err();
    let diagnostics = &error.downcast_ref::<Diagnostics>().unwrap().0;
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, code);
    if code == "record.incomplete" {
        assert_eq!(diagnostics[0].pointer, "/D");
    }
}

#[test]
fn completed_run_binds_input_worker_commits_and_metrics() -> Result<()> {
    let snapshot = prepare_project(FIXTURE)?;
    let temp = tempdir()?;
    let dir = temp.path();
    let mut recorder = Recorder::new(dir, 2, 4)?;
    for s in 1..=5 {
        recorder.push(
            json!({"s":s,"time":s as f64 * 0.01,"microstep":0,"values":{"duty":0.5},"events":[]}),
        )?;
    }
    recorder.flush()?;
    let started = json!({"steps":5,"workload":"stimulus"});
    let transitions = ["accepted".into(), "completed".into()];
    let publish = |state: &RunResult| {
        publish_record(dir, "id", "root", &snapshot, state, &started, &transitions)
    };
    for invalid in [
        completed(4),
        RunResult {
            complete: false,
            ..completed(5)
        },
        RunResult {
            final_commit_known: false,
            ..completed(5)
        },
        RunResult {
            last_seen: 4,
            ..completed(5)
        },
    ] {
        assert!(publish(&invalid).is_err());
        assert!(!dir.join("manifest.json").exists());
        assert!(!dir.join("metrics.json").exists());
    }
    let manifest = publish(&completed(5))?;
    assert_eq!(manifest, read_json(dir.join("manifest.json"))?);
    assert_eq!(manifest["simulated"], false);
    assert_eq!(manifest["toolchain"], "p1-test");
    assert_eq!(
        read_json(dir.join("metrics.json"))?,
        json!({"samples":5,"events":0,"lastTime":0.05})
    );
    assert!(fs::read(dir.join("diagnostics.jsonl"))?.is_empty());
    assert_eq!(verify_record(dir, &manifest, &snapshot)?.len(), 5);
    assert!(publish(&completed(5)).is_err());
    for (key, value) in [
        ("format", json!("unknown")),
        ("D", json!(3)),
        ("S", Value::Null),
        ("lastSeen", json!(7)),
        ("digest", json!("fake")),
        ("worker", json!({"steps":5.0,"workload":"stimulus"})),
        ("recordComplete", json!(false)),
        ("executor", json!("unknown")),
        ("platform", json!("unknown")),
    ] {
        let mut altered = manifest.clone();
        altered[key] = value;
        reject(dir, &altered, &snapshot, "record.invalid");
    }
    let mut denied = snapshot.clone();
    denied["model"]["buildCommand"] = "ignored".into();
    reject(dir, &manifest, &denied, "record.invalid");
    fs::write(dir.join("waves/2.json"), "{}")?;
    reject(dir, &manifest, &snapshot, "record.incomplete");
    assert_eq!(Recorder::recover(dir), 2);
    Ok(())
}

#[test]
fn failed_run_preserves_unknown_s_and_publishes_diagnostics_last_before_manifest() -> Result<()> {
    let snapshot = prepare_project(FIXTURE)?;
    let crash = RunResult {
        status: "failed".into(),
        error: "worker lost".into(),
        ..Default::default()
    };
    let publish = |dir: &Path| {
        publish_record(
            dir,
            "id2",
            "root",
            &snapshot,
            &crash,
            &Value::Null,
            &["failed".into()],
        )
    };
    let temp = tempdir()?;
    let dir = temp.path();
    let manifest = publish(dir)?;
    assert!(manifest["S"].is_null());
    assert_eq!(manifest["recordComplete"], false);
    assert_eq!(
        read_json(dir.join("diagnostics.jsonl"))?,
        json!({"code":"run.failed","message":"worker lost","lastSeen":0,"D":0})
    );
    assert_eq!(
        read_json(dir.join("metrics.json"))?,
        json!({"events":0,"samples":0,"lastTime":null})
    );
    reject(dir, &manifest, &snapshot, "record.invalid");
    let conflict = tempdir()?;
    fs::write(conflict.path().join("diagnostics.jsonl"), "occupied")?;
    assert!(publish(conflict.path()).is_err());
    assert!(!conflict.path().join("manifest.json").exists());
    assert_eq!(
        fs::read_to_string(conflict.path().join("diagnostics.jsonl"))?,
        "occupied"
    );
    Ok(())
}

#[test]
fn buck_complete_trace_and_online_rms() -> Result<()> {
    let mut input = read_project(FIXTURE)?;
    input.document["experiment"]["workload"] = json!({"kind":"buck-g1","mode":"native"});
    let snapshot = lock_project(&input)?;
    let temp = tempdir()?;
    let dir = temp.path();
    let mut recorder = Recorder::new(dir, 64, 4)?;
    let mut tick = 0_u64;
    for s in 1..=2001 {
        let mut trace = Vec::new();
        for _ in 0..if s == 1 { 1 } else { 100 } {
            trace.push(json!([tick as f64 * 1e-7, 12.0, 1.0, 0.0]));
            tick += 1;
        }
        let mut frame = json!({"s":s,"time":(s-1) as f64 * 1e-5,"microstep":0,
            "values":{"vout":12.0},"units":{"vout":"V"},"events":[]});
        frame["trace"] = Value::Array(trace);
        if s == 2001 {
            frame["onlineVoutRms"] = 12.0.into();
        }
        recorder.push(frame)?;
    }
    recorder.flush()?;
    assert_eq!(tick, 200001);
    let started = json!({"steps":2001,"workload":"buck-g1","mode":"native"});
    let manifest = publish_record(
        dir,
        "id3",
        "root",
        &snapshot,
        &completed(2001),
        &started,
        &["accepted".into(), "completed".into()],
    )?;
    let mut metrics = read_json(dir.join("metrics.json"))?;
    assert_eq!(manifest["engine"], "buck-g1/1");
    assert_eq!(manifest["simulated"], true);
    assert_eq!(metrics["onlineVoutRms"], 12.0);
    {
        let frames = verify_record(dir, &manifest, &snapshot)?;
        assert_eq!(frames.len(), 2001);
        assert_eq!(frames[2000]["trace"][99][1], 12.0);
    }
    for (pointer, value) in [
        ("/engine", json!("sample-worker/1")),
        ("/simulated", json!(false)),
        ("/authorization", json!("external")),
        ("/worker/mode", json!("pi")),
        ("/worker/workload", json!("stimulus")),
        ("/worker/steps", json!(2000)),
    ] {
        let mut altered = manifest.clone();
        *altered.pointer_mut(pointer).unwrap() = value;
        reject(dir, &altered, &snapshot, "record.invalid");
    }
    metrics["onlineVoutRms"] = 13.0.into();
    fs::write(dir.join("metrics.json"), metrics.to_string())?;
    reject(dir, &manifest, &snapshot, "record.metrics");
    fs::remove_file(dir.join("waves/2.index.json"))?;
    assert_eq!(Recorder::recover(dir), 64);
    reject(dir, &manifest, &snapshot, "record.incomplete");
    Ok(())
}
