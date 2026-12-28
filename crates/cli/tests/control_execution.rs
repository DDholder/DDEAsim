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
        assert_eq!(frame["values"]["ref.out"], 0.25);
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
    assert_eq!(one[0]["values"]["ref.out"], 100.);
    assert_eq!(one.len(), 1);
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
