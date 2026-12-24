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
