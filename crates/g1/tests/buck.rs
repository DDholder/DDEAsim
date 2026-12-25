use std::{fs, path::Path};

use anyhow::Result;
use ddea_g1::{BuckRun, is_buck};
use ddea_project::{prepare_project, read_json};
use serde_json::{Value, json};
use tempfile::TempDir;

fn fixture(mode: &str) -> Result<(TempDir, Value)> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/g1/acceptance");
    fs::copy(fixtures.join("model.json"), dir.path().join("model.json"))?;
    let mut model = read_json(fixtures.join("buck.ddec"))?;
    model["experiment"]["workload"]["mode"] = json!(mode);
    Ok((dir, model))
}

fn freeze(root: &Path, model: &Value) -> Result<Value> {
    let project = root.join("buck.ddec");
    fs::write(&project, serde_json::to_vec(model)?)?;
    prepare_project(project)
}

#[test]
fn worker_rechecks_snapshot_resources_authorization_and_wiring() -> Result<()> {
    let (dir, model) = fixture("pi")?;
    let root = dir.path();
    let snapshot = freeze(root, &model)?;
    assert!(is_buck(&model) && is_buck(&snapshot));
    assert!(!is_buck(
        &json!({"experiment":{"workload":{"kind":"samples"}}})
    ));
    BuckRun::start(&snapshot, root)?;
    let mut stale = snapshot.clone();
    stale["model"]["experiment"]["workload"]["mode"] = json!("open");
    assert!(BuckRun::start(&stale, root).is_err());
    let mut standalone = model.clone();
    standalone["experiment"]["fixedDuty"] = json!(0.25);
    assert!(BuckRun::start(&freeze(root, &standalone)?, root).is_err());

    // These are valid, freshly locked project inputs, not digest failures.
    for (pointer, value) in [
        ("/clocks/0/period", json!(2e-5)),
        ("/ports/1/unit", json!("A")),
        ("/experiment/step/value", json!(5)),
        ("/components/3/initialCurrent", json!(2)),
        ("/components/4/value", json!(1e-6)),
        (
            "/experiment/workload",
            json!({"kind":"buck-g1", "mode":"pi", "dll":"plugin.dll"}),
        ),
    ] {
        let mut altered = model.clone();
        *altered.pointer_mut(pointer).unwrap() = value;
        let modified = freeze(root, &altered)?;
        assert!(
            BuckRun::start(&modified, root).is_err(),
            "accepted {pointer}"
        );
    }
    fs::write(root.join("model.json"), "{}")?;
    assert!(BuckRun::start(&snapshot, root).is_err());
    Ok(())
}

#[test]
fn initial_boundary_and_first_period_respect_controller_timing() -> Result<()> {
    for mode in ["open", "pi", "hardware"] {
        let (dir, model) = fixture(mode)?;
        let (mut run, info) = BuckRun::start(&freeze(dir.path(), &model)?, dir.path())?;
        assert_eq!(info, json!({"mode":mode,"steps":2001,"workload":"buck-g1"}));
        assert!(run.boundary("finish").is_err());
        let initial = run.step()?;
        assert_eq!(initial["trace"], json!([[0.0, 12.0, 1.0, 1]]));
        assert_eq!(initial["values"]["calls"], u64::from(mode == "pi"));
        let period = run.step()?;
        let rows = period["trace"].as_array().unwrap();
        assert_eq!(rows.len(), 100);
        assert_eq!(rows[48][3], 1);
        assert_eq!(rows[49][3], 0);
        assert_eq!(rows[99][3], 1);
        let events = period["events"].as_array().unwrap();
        let tick = |name: &str| {
            events
                .iter()
                .find(|e| e["source"] == name)
                .and_then(|e| e["tick"].as_u64())
        };
        assert_eq!(tick("pwm.load"), Some(100));
        let schedule = match mode {
            "open" => [None; 3],
            "pi" => [Some(100); 3],
            _ => [Some(1), Some(3), Some(11)],
        };
        assert_eq!(
            [tick("adc.latch"), tick("adc.ready"), tick("isr.write")],
            schedule
        );
        assert_eq!(run.boundary("pause")?, json!({"s": 2}));
    }
    Ok(())
}

#[test]
#[cfg(feature = "variants")]
fn fixed_duty_limits_drive_the_plant_and_pause_without_pi_probes() -> Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec");
    for level in [0, 1] {
        let mut project = ddea_project::read_project(&path)?;
        project.document["experiment"]["fixedDuty"] = json!(level);
        let (base, snapshot) = ddea_project::prepare_input(&project)?;
        let (mut run, _) = BuckRun::start(&snapshot, &base)?;
        let out = tempfile::tempdir()?;
        let mut recorder = ddea_record::Recorder::new(out.path(), 64, 4)?;
        recorder.push(run.step()?)?;
        recorder.push(run.step()?)?;
        assert_eq!(run.boundary("pause")?, json!({"s": 2}));
        recorder.flush()?;
        let preview =
            ddea_app::load_live_run_prefix(out.path(), &snapshot, "fixed", "paused", Some(2), 2);
        assert!(preview.ok);
        let data = preview.dataset;
        assert!(data.find_signal("ctrl_pi/p_duty").is_none());
        assert_eq!(data.find_signal("p_vout").unwrap().samples.len(), 2);
        for id in ["gate", "duty"] {
            let samples = &data.find_signal(id).unwrap().samples;
            assert_eq!(samples.len(), if id == "gate" { 101 } else { 2 });
            assert!(samples.iter().all(|s| s.value == f64::from(level)));
        }
        let current = data.find_signal("iL").unwrap().samples[1].value;
        assert_eq!(current > 1., level == 1);
        assert_eq!(run.boundary("resume")?, json!({"s": 2}));
        assert_eq!(run.step()?["values"]["gate"], level);
    }
    Ok(())
}

#[test]
fn coupled_pi_uses_each_effective_gain_in_the_actual_closed_loop() -> Result<()> {
    use ddea_project::{prepare_input, read_project};
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec");
    let trajectory = |kp: f64, ki: f64, bias: f64| -> Result<Vec<f64>> {
        let mut project = read_project(&path)?;
        project.document["instances"][0]["overrides"] = json!({"kp":kp,"ki":ki,"bias":0.25});
        project.document["pathOverrides"] = json!([{"path":"ctrl_pi","overrides":{"bias":bias}}]);
        let (dir, snapshot) = prepare_input(&project)?;
        let (mut run, info) = BuckRun::start(&snapshot, &dir)?;
        assert_eq!(info["pi"], json!({"kp":kp,"ki":ki,"bias":bias}));
        let mut integral = 0.;
        let mut voltages = Vec::new();
        for _ in 0..80 {
            let frame = run.step()?;
            let measured = frame["values"]["vout"].as_f64().unwrap();
            let error = 12. - measured;
            integral += ki * 1e-5 * error;
            let expected = bias + kp * error + integral;
            assert!((frame["values"]["duty"].as_f64().unwrap() - expected).abs() < 1e-12);
            voltages.push(measured);
        }
        Ok(voltages)
    };
    let base = trajectory(0.01, 10., 0.5)?;
    assert_ne!(base, trajectory(0.03, 10., 0.5)?);
    assert_ne!(base, trajectory(0.01, 90., 0.5)?);
    assert_ne!(base, trajectory(0.01, 10., 0.52)?);
    Ok(())
}

#[test]
#[cfg(feature = "variants")]
#[cfg_attr(
    debug_assertions,
    ignore = "three complete trajectories; use cargo test --release"
)]
fn hardware_record_survives_variants_and_short_tail() -> Result<()> {
    use ddea_g1::{COMMITS, END_TICK};
    use ddea_record::Recorder;
    use std::process::Command;

    let (dir, model) = fixture("hardware")?;
    let root = dir.path();
    let input = freeze(root, &model)?;
    let (mut run, _) = BuckRun::start(&input, root)?;
    let source = root.join("hardware");
    fs::create_dir_all(source.join("snapshot"))?;
    fs::write(
        source.join("snapshot/input.json"),
        serde_json::to_vec(&input)?,
    )?;
    let mut writer = Recorder::new(&source, 64, 4)?;
    let mut load_steps = 0;
    let mut prev = None;
    let mut sum = 0.0;
    for seq in 1..=COMMITS {
        let frame = run.step()?;
        assert_eq!(frame["s"], seq);
        for event in frame["events"].as_array().unwrap() {
            assert!(event["tick"].as_u64().unwrap() < END_TICK);
            if event["source"] == "load" {
                assert_eq!(
                    event,
                    &json!({"tick":50000,"source":"load","left":12.0,"right":6.0})
                );
                load_steps += 1;
            }
        }
        for row in frame["trace"].as_array().unwrap() {
            let v = row[1].as_f64().unwrap();
            if let Some(u) = prev {
                sum += (u * u + (u + v) * (u + v) + v * v) / 6.0;
            }
            prev = Some(v);
        }
        if seq == COMMITS {
            assert_eq!(frame["values"]["calls"], 2000);
            assert_eq!(frame["values"]["gate"], 0);
            let rms = frame["onlineVoutRms"].as_f64().unwrap();
            assert!((rms - (sum / END_TICK as f64).sqrt()).abs() < 1e-9);
        } else {
            assert!(frame.get("onlineVoutRms").is_none());
        }
        writer.push(frame)?;
    }
    assert_eq!(load_steps, 1);
    assert_eq!(run.boundary("finish")?, json!({"s": 2001}));
    assert!(run.step().is_err());
    writer.flush()?;
    drop(writer);
    let dest = root.join("small-queue");
    let result = Command::new(env!("CARGO_BIN_EXE_g1_variants"))
        .args([source.as_path(), root, &dest])
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: Value = serde_json::from_slice(&result.stdout)?;
    eprintln!("{report}");
    assert_eq!(report["ok"], true);
    assert_eq!(report["faultRecovery"], true);
    assert_eq!(report["previewSamples"], END_TICK + 1);
    assert!(report["backpressureCount"].as_u64().unwrap() > 0);
    assert!((report["mean"].as_f64().unwrap() - 12.0).abs() <= 0.06);
    assert_eq!(
        read_json(dest.join("waves/118.json"))?["frames"]
            .as_array()
            .unwrap()
            .len(),
        12
    );
    Ok(())
}
