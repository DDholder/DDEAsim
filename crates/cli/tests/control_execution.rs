use anyhow::Result;
use ddea_project::{control_plan, prepare_entry, read_json};
use ddea_record::{Recorder, control};
use ddea_runtime::RunSession;
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};

fn session(dir: &Path, id: &str) -> Result<RunSession> {
    let out = dir.join(id);
    fs::create_dir(&out)?;
    RunSession::new(
        Path::new(env!("CARGO_BIN_EXE_ddea_worker")),
        id,
        &out,
        Duration::from_secs(10),
        4,
    )
}

#[test]
fn uc09_step_pause_edit_resume_and_cancel() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let project = root.join("local.ddea");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/control/unified/independent/local-signals.ddea"),
        &project,
    )?;
    let (_, snapshot) = prepare_entry(&project)?;
    let plan = control_plan(&snapshot)?;
    let request = control::start_request(&snapshot, root, &plan);
    let mut run = session(root, "live")?;
    run.start(&request)?;
    assert_eq!(run.result().status, "", "{:?}", run.result());
    assert_eq!(run.started()["steps"], 6);
    let mut verified = control::Trace::new(&snapshot, run.started())?;
    run.step()?;
    run.pause()?;
    assert_eq!(run.result().durable, 1);
    assert!(run.step().is_err());
    let mut changed = read_json(&project)?;
    changed["components"][1]["value"] = json!(100);
    fs::write(&project, changed.to_string())?;
    let (_, next) = prepare_entry(&project)?;
    assert_ne!(next["digest"], snapshot["digest"]);
    run.resume()?;
    run.step()?;
    run.pause()?;
    assert_eq!(run.result().durable, 2);
    run.resume()?;
    for _ in 2..6 {
        run.step()?;
    }
    assert_eq!(run.finish()?.status, "completed");
    let frames = Recorder::read_verified(&root.join("live"));
    assert_eq!(frames.len(), 6);
    let expected = [0.125, 0.5, 0.5, -0.5, -0.5, -0.5];
    for (i, frame) in frames.iter().enumerate() {
        verified.observe(frame)?;
        assert_eq!(frame["values"]["limit.out"], expected[i]);
        assert_eq!(frame["values"], json!({"limit.out":expected[i]}));
        assert_eq!(frame["units"], json!({"limit.out":"1"}));
        if i < 5 {
            assert_eq!(frame["events"][3]["source"], "ref.out");
            assert_eq!(frame["events"][3]["right"], 0.25);
        }
        assert_eq!(
            frame["events"].as_array().unwrap().len(),
            if i == 5 { 0 } else { 6 }
        );
    }
    let mut next_run = session(root, "cancelled")?;
    next_run.start(&control::start_request(&next, root, &control_plan(&next)?))?;
    next_run.step()?;
    next_run.pause()?;
    let final_state = next_run.cancel()?;
    assert_eq!(final_state.status, "cancelled");
    assert_eq!(final_state.durable, 1);
    let one = Recorder::read_verified(&root.join("cancelled"));
    assert_eq!(one[0]["events"][3]["right"], 100.);
    assert!(one[0]["values"].get("ref.out").is_none());
    assert_eq!(one.len(), 1);
    Ok(())
}

#[test]
fn scoped_worker_deduplicates_observers_and_keeps_events_when_disconnected() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("scoped.ddea");
    let mut model = read_json(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/control/unified/independent/local-signals.ddea"),
    )?;
    model["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"second","type":"Scope","clockId":"sample","inputCount":2}));
    let links = model["controlLinks"].as_array_mut().unwrap();
    for (port, id) in [("in1", "limit"), ("in2", "ref")] {
        links.push(json!({
            "from":{"componentId":id,"portId":"out"},
            "to":{"componentId":"second","portId":port}
        }));
    }
    for (name, expected) in [
        ("overlap", json!({"limit.out":0.125,"ref.out":0.25})),
        ("empty", json!({})),
    ] {
        if name == "empty" {
            model["controlLinks"]
                .as_array_mut()
                .unwrap()
                .retain(|link| {
                    !matches!(link["to"]["componentId"].as_str(), Some("scope" | "second"))
                });
        }
        fs::write(&project, model.to_string())?;
        let (_, snapshot) = prepare_entry(&project)?;
        let mut run = session(root, name)?;
        run.start(&control::start_request(
            &snapshot,
            root,
            &control_plan(&snapshot)?,
        ))?;
        let mut trace = control::Trace::new(&snapshot, run.started())?;
        run.step()?;
        run.pause()?;
        assert_eq!(run.cancel()?.durable, 1);
        let frames = Recorder::read_verified(&root.join(name));
        trace.observe(&frames[0])?;
        assert_eq!(frames[0]["values"], expected);
        assert_eq!(frames[0]["events"].as_array().unwrap().len(), 6);
    }
    Ok(())
}

#[test]
fn replay_verifies_full_legacy_control_then_compares_scoped_outputs() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("control.ddea");
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/control/unified/independent/local-signals.ddea");
    let mut model = read_json(&source)?;
    model["components"].as_array_mut().unwrap().pop();
    model["controlLinks"].as_array_mut().unwrap().pop();
    fs::write(&project, model.to_string())?;
    let run = |action: &str, input: &Path, out: &Path| -> Result<()> {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_ddea"))
            .arg(action)
            .arg(input)
            .arg("--out")
            .arg(out)
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        Ok(())
    };
    let baseline = root.join("baseline");
    run("run", &project, &baseline)?;
    fs::copy(&source, &project)?;
    let (_, snapshot) = prepare_entry(&project)?;
    let mut manifest = read_json(baseline.join("manifest.json"))?;
    let legacy = root.join("legacy");
    fs::create_dir_all(legacy.join("snapshot"))?;
    let mut writer = Recorder::new(&legacy, 4, 4)?;
    let mut rows = Recorder::read_verified(&baseline);
    assert_eq!(rows[0]["values"].as_object().unwrap().len(), 6);
    // 模拟旧版工程。示波器当时只影响计划标识，采样字典、事件与无示波器时完全相同。
    manifest["digest"] = snapshot["digest"].clone();
    manifest["worker"]["planDigest"] = control_plan(&snapshot)?["digest"].clone();
    rows[0]["planDigest"] = manifest["worker"]["planDigest"].clone();
    for row in rows {
        writer.push(row)?;
    }
    writer.flush()?;
    fs::write(legacy.join("manifest.json"), manifest.to_string())?;
    fs::write(legacy.join("snapshot/input.json"), snapshot.to_string())?;
    fs::copy(baseline.join("metrics.json"), legacy.join("metrics.json"))?;
    let output = root.join("replayed");
    run("replay", &legacy, &output)?;
    let replayed = Recorder::read_verified(&output);
    assert_eq!(replayed[0]["values"], json!({"limit.out":0.125}));
    assert_eq!(replayed[0]["events"].as_array().unwrap().len(), 6);
    Ok(())
}

#[test]
fn uc07_refresh_cadence_does_not_change_frames_or_events() -> Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/control/unified/independent/local-signals.ddea");
    let (root, snapshot) = prepare_entry(&path)?;
    let request = control::start_request(&snapshot, &root, &control_plan(&snapshot)?);
    let dir = tempfile::tempdir()?;
    let mut baseline = Vec::new();
    for cadence in [0, 1, 3] {
        let name = format!("refresh{cadence}");
        let output = dir.path().join(&name);
        let mut run = session(dir.path(), &name)?;
        run.start(&request)?;
        assert_eq!(run.started()["steps"], 6);
        for n in 1..=6 {
            run.step()?;
            if cadence != 0 && n < 6 && n % cadence == 0 {
                run.pause()?;
                assert_eq!(Recorder::read_verified(&output), baseline[..n]);
                run.resume()?;
            }
        }
        assert_eq!(run.finish()?.status, "completed");
        let frames = Recorder::read_verified(&output);
        assert_eq!(frames.len(), 6);
        if cadence == 0 {
            baseline = frames;
        } else {
            assert_eq!(frames, baseline);
        }
    }
    Ok(())
}

#[test]
fn uc10_unauthorized_interrupt_reports_cycle_without_enabling_execution() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("feedback.ddea");
    let mut doc = json!({
        "schemaVersion":"1.0","interfaceVersion":"1.0","projectId":"interrupt-test",
        "kind":"control","ports":[],"clocks":[{"clockId":"sample","period":1e-5}],
        "components":[{"id":"isr","type":"ISR","clockId":"sample"},
            {"id":"tick","type":"ClockSource","clockId":"sample"},
            {"id":"gain","type":"Gain","gain":0.5,"clockId":"sample"}],
        "controlLinks":[
            {"from":{"componentId":"tick","portId":"trig"},"to":{"componentId":"isr","portId":"trig"}},
            {"from":{"componentId":"gain","portId":"out"},"to":{"componentId":"isr","portId":"in"}},
            {"from":{"componentId":"isr","portId":"out"},"to":{"componentId":"gain","portId":"in"}}
        ],
        "experiment":{"workload":{"kind":"control-unified"},"endTime":5e-5,"samplePeriod":1e-5}
    });
    for (name, code, status) in [
        ("loop", "control.loop_isr", 2),
        ("delayed", "trust.denied", 5),
        ("foreign", "trust.denied", 5),
    ] {
        if name == "delayed" {
            doc["components"][2] = json!({"id":"gain","type":"UnitDelay","clockId":"sample"});
        } else if name == "foreign" {
            doc["components"][2] = json!({"id":"gain","type":"Gain","gain":0.5,"clockId":"sample"});
            doc["components"][0]["module"] = json!("unknown.dll");
        }
        fs::write(&file, doc.to_string())?;
        let p = ddea_project::read_project(&file)?;
        let (root, snapshot) = ddea_project::prepare_input(&p)?;
        let req = control::start_request(&snapshot, &root, &control_plan(&snapshot)?);
        assert!(control::worker(&snapshot).is_err());
        assert!(control::prepare_worker(&snapshot, |_| Ok(())).is_err());
        let mut run = session(dir.path(), name)?;
        run.start(&req)?;
        let result = run.result();
        assert_eq!((result.status.as_str(), result.last_seen), ("failed", 0));
        assert!(result.error.contains(code), "{result:?}");
        let out = dir.path().join(format!("cli-{name}"));
        let reply = std::process::Command::new(env!("CARGO_BIN_EXE_ddea"))
            .arg("run")
            .arg(&file)
            .arg("--out")
            .arg(&out)
            .output()?;
        assert_eq!(reply.status.code(), Some(status), "{reply:?}");
        let payload: Value = serde_json::from_slice(&reply.stdout)?;
        let diagnostic = &payload["diagnostics"][0];
        assert_eq!(diagnostic["code"], code);
        assert!(!out.exists());
        if name == "loop" {
            for port in ["gain.in", "gain.out", "isr.in", "isr.out"] {
                assert!(
                    diagnostic["message"].as_str().unwrap().contains(port),
                    "{diagnostic}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn uc06_invalid_timed_input_does_not_step() -> Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/control/unified/independent/buck-controller.ddea");
    let mut input = ddea_project::read_project(path)?;
    let dir = tempfile::tempdir()?;
    for (i, rows) in [
        json!([{"time":1e-5,"values":{"missing":0}}]),
        json!([{"time":1e-5,"values":{"reference":0}},{"time":1e-5,"values":{"measurement":0}}]),
        json!([{"time":5e-5,"values":{"reference":0}}]),
        json!([{"time":1.1e-12,"values":{"reference":0}}]),
        json!([{"time":0,"values":{"reference":Value::Null}}]),
    ]
    .into_iter()
    .enumerate()
    {
        input.document["experiment"]["inputSequence"] = rows;
        let (root, snapshot) = ddea_project::prepare_input(&input)?;
        let req = control::start_request(&snapshot, &root, &control_plan(&snapshot)?);
        let mut run = session(dir.path(), &format!("bad{i}"))?;
        run.start(&req)?;
        assert_eq!(run.result().status, "failed", "{:?}", run.result());
        assert_eq!(run.result().last_seen, 0);
        assert!(
            run.result().error.contains("control.input"),
            "{:?}",
            run.result()
        );
    }
    Ok(())
}
