//! The A3 aliases must execute the same frozen circuit and controller, not a
//! standalone G1 fallback. Exercise the real host, worker and record reader.
use anyhow::Result;
use ddea_project::read_json;
use ddea_record::Recorder;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const CIRCUIT: &str = "buck_circuit_entry.ddec";
const CONTROL: &str = "buck_control_entry.ddea";
const ROOT: &str = "buck_coupled.ddec";
const PI: &str = "buck_pi.ddea";
const CARD: &str = "buck-model.json";

fn fixture() -> Result<tempfile::TempDir> {
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/app/fixtures/a3/v06_buck_coupled");
    let tmp = tempfile::tempdir()?;
    for name in [CIRCUIT, CONTROL, ROOT, PI, CARD] {
        fs::copy(source.join(name), tmp.path().join(name))?;
    }
    Ok(tmp)
}

fn cli(dir: &Path, args: &[&str], status: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_ddea"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(status), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "four full trajectories; use cargo test --release"
)]
fn dual_entry_plans_events_traces_and_replays_are_identical() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let circuit = cli(dir, &["validate", CIRCUIT], 0);
    let control = cli(dir, &["validate", CONTROL], 0);
    assert_eq!(circuit["plan"], control["plan"]);
    assert_eq!(circuit["digest"], control["digest"]);
    let pi = &circuit["plan"]["instances"][1]["effective"]["parameters"];
    assert_eq!(pi, &json!({"kp":0.01,"ki":10.0,"bias":0.5}));
    for (input, record) in [(CIRCUIT, "a"), (CONTROL, "b")] {
        let result = cli(dir, &["run", input, "--out", record], 0);
        assert_eq!(result["simulated"], true);
        assert_eq!(result["workload"], "buck-g1");
        assert_eq!(result["digest"], circuit["digest"]);
        assert_eq!(result["pi"], *pi);
        assert_eq!(result["S"], 2001);
        assert_eq!(result["D"], result["S"]);
    }
    let frames = Recorder::read_verified(&dir.join("a"));
    assert_eq!(frames.len(), 2001);
    assert!(
        frames
            .iter()
            .any(|f| !f["events"].as_array().unwrap().is_empty())
    );
    assert!(frames == Recorder::read_verified(&dir.join("b")));
    // Live project edits cannot change either frozen replay.
    fs::write(dir.join(PI), "{}")?;
    for record in ["a", "b"] {
        let output = format!("{record}-copy");
        let replay = cli(dir, &["replay", record, "--out", &output], 0);
        assert_eq!(replay["match"], true);
        assert_eq!(replay["pi"], *pi);
        assert!(frames == Recorder::read_verified(&dir.join(output)));
    }
    let path = dir.join("a/manifest.json");
    let mut manifest = read_json(&path)?;
    manifest["worker"]["pi"]["kp"] = json!(0.75);
    fs::write(path, manifest.to_string())?;
    let denied = cli(dir, &["replay", "a", "--out", "forged"], 3);
    assert_eq!(denied["diagnostics"][0]["code"], "record.invalid");
    fs::write(dir.join(CARD), "{}")?;
    let denied = cli(dir, &["replay", "b", "--out", "stale"], 3);
    assert_eq!(denied["diagnostics"][0]["code"], "resource.changed");
    Ok(())
}

#[test]
fn custom_pwm_and_partial_last_period_survive_replay() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = read_json(dir.join(ROOT))?;
    root["experiment"]["switchFrequency"] = json!(50000);
    root["experiment"]["endTime"] = json!(0.000045);
    fs::write(dir.join(ROOT), root.to_string())?;
    let run = cli(dir, &["run", CIRCUIT, "--out", "timed"], 0);
    assert_eq!(run["S"], 4);
    let frames = Recorder::read_verified(&dir.join("timed"));
    assert_eq!(frames[1]["trace"][98][3], 1);
    assert_eq!(frames[1]["trace"][99][3], 0);
    assert_eq!(frames[1]["trace"].as_array().unwrap().len(), 200);
    assert_eq!(frames[3]["trace"].as_array().unwrap().len(), 50);
    assert_eq!(frames[3]["values"]["calls"], 3);
    assert!((frames[3]["time"].as_f64().unwrap() - 45e-6).abs() < 1e-15);
    assert_eq!(
        cli(dir, &["replay", "timed", "--out", "copy"], 0)["match"],
        true
    );
    assert!(frames == Recorder::read_verified(&dir.join("copy")));
    for (end, hz) in [
        (0., 50000.),
        (0.2, 50000.),
        (1.5e-7, 50000.),
        (0.02, 123456.),
    ] {
        root["experiment"]["endTime"] = json!(end);
        root["experiment"]["switchFrequency"] = json!(hz);
        fs::write(dir.join(ROOT), root.to_string())?;
        assert_eq!(
            cli(dir, &["validate", CIRCUIT], 2)["diagnostics"][0]["code"],
            "trust.denied"
        );
    }
    Ok(())
}

#[test]
fn fixed_duty_drives_first_period_and_replays_from_frozen_input() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = read_json(dir.join(ROOT))?;
    root["experiment"]["switchFrequency"] = json!(50000);
    root["experiment"]["endTime"] = json!(0.000045);
    root["experiment"]["fixedDuty"] = json!(0.253);
    fs::write(dir.join(ROOT), root.to_string())?;
    let plan = cli(dir, &["validate", CIRCUIT], 0);
    assert_eq!(plan["plan"]["connections"].as_array().unwrap().len(), 2);
    let run = cli(dir, &["run", CONTROL, "--out", "fixed"], 0);
    assert_eq!(run["digest"], plan["digest"]);
    assert_eq!(run["mode"], "pi");
    assert_eq!(run["fixedDuty"], 0.253);
    assert!(run.get("pi").is_none());
    let frames = Recorder::read_verified(&dir.join("fixed"));
    assert_eq!(frames.len(), 4);
    for frame in &frames {
        assert_eq!(frame["values"]["duty"], 0.253);
        assert_eq!(frame["values"]["active"], 51);
        assert_eq!(frame["values"]["shadow"], 51);
        assert_eq!(frame["values"]["calls"], 0);
        for event in frame["events"].as_array().unwrap() {
            assert!(matches!(
                event["source"].as_str(),
                Some("pwm.load" | "gate")
            ));
        }
    }
    assert_eq!(frames[0]["trace"][0][3], 1);
    for frame in &frames[1..=2] {
        assert_eq!(frame["trace"][49][3], 1);
        assert_eq!(frame["trace"][50][3], 0);
        assert_eq!(frame["trace"][199][3], 1);
    }
    root["experiment"]["fixedDuty"] = json!(0.75);
    fs::write(dir.join(ROOT), root.to_string())?;
    assert_ne!(cli(dir, &["validate", ROOT], 0)["digest"], run["digest"]);
    let replay = cli(dir, &["replay", "fixed", "--out", "copy"], 0);
    assert_eq!(replay["match"], true);
    assert_eq!(replay["fixedDuty"], 0.253);
    let path = dir.join("fixed/manifest.json");
    let mut manifest = read_json(&path)?;
    manifest["worker"]["fixedDuty"] = json!(0.75);
    fs::write(path, manifest.to_string())?;
    let denied = cli(dir, &["replay", "fixed", "--out", "forged"], 3);
    assert_eq!(denied["diagnostics"][0]["code"], "record.invalid");
    Ok(())
}

#[test]
fn fixed_duty_rejects_invalid_commands_and_still_checks_pi() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = read_json(dir.join(ROOT))?;
    for duty in [
        json!(-0.01),
        json!(1.01),
        json!("0.5"),
        json!(null),
        json!(false),
    ] {
        root["experiment"]["fixedDuty"] = duty;
        fs::write(dir.join(ROOT), root.to_string())?;
        let invalid = cli(dir, &["validate", ROOT], 2);
        assert_eq!(
            invalid["diagnostics"][0]["pointer"],
            "/experiment/fixedDuty"
        );
        assert!(
            ddea_g1::BuckRun::start(&ddea_project::prepare_project(dir.join(ROOT))?, dir).is_err()
        );
    }
    root["experiment"]["fixedDuty"] = json!(0.25);
    fs::write(dir.join(ROOT), root.to_string())?;
    let mut child = read_json(dir.join(PI))?;
    child["components"][0]["dll"] = json!("foreign.dll");
    fs::write(dir.join(PI), child.to_string())?;
    let denied = cli(dir, &["run", ROOT, "--out", "denied"], 5);
    assert_eq!(denied["diagnostics"][0]["code"], "trust.denied");
    assert!(!dir.join("denied").exists());
    Ok(())
}

#[test]
fn fresh_locks_do_not_authorize_other_graphs_code_or_resources() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let root = read_json(dir.join(ROOT))?;
    let child = read_json(dir.join(PI))?;
    fs::copy(dir.join(CARD), dir.join("extra.json"))?;
    for (file, pointer, key, value) in [
        (ROOT, "", "connections", json!([root["connections"][0]])),
        (ROOT, "/instances/0", "fidelity", json!("L0")),
        (ROOT, "/components/1", "drive", json!("wrong")),
        (ROOT, "/resources/0", "restricted", json!(true)),
        (ROOT, "/experiment/workload", "mode", json!("native")),
        (ROOT, "/connections/0/from", "script", json!("foreign")),
        (PI, "", "buildCommand", json!("echo unexpected > ran.txt")),
        (PI, "", "resources", json!([{"relativePath":"extra.json"}])),
        (PI, "/probes/0", "side", json!("left")),
        (PI, "/components/0", "type", json!("CBlock")),
        (PI, "/components/0", "target", json!(10)),
        (PI, "/components/0", "dll", json!("foreign.dll")),
    ] {
        let original = if file == ROOT { &root } else { &child };
        let mut doc = original.clone();
        doc.pointer_mut(pointer).unwrap()[key] = value;
        fs::write(dir.join(file), doc.to_string())?;
        let frozen = ddea_project::prepare_project(dir.join(CIRCUIT))?;
        assert!(ddea_g1::BuckRun::start(&frozen, dir).is_err());
        let invalid = cli(dir, &["validate", CIRCUIT], 2);
        assert_eq!(invalid["diagnostics"][0]["code"], "trust.denied");
        let denied = cli(dir, &["run", CONTROL, "--out", "denied"], 5);
        assert_eq!(
            denied["diagnostics"][0]["code"], "trust.denied",
            "{file}:{pointer}/{key}"
        );
        assert!(!dir.join("denied").exists());
        assert!(!dir.join("ran.txt").exists());
        fs::write(dir.join(file), original.to_string())?;
    }
    Ok(())
}
