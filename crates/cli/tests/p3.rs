//! V06: exercise the same saved project through both real CLI entry points.
use anyhow::Result;
use ddea_project::{prepare_project, read_json};
use ddea_record::Recorder;
use ddea_runtime::WorkerProcess;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command, time::Duration};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/platform/p3");
const ROOT: &str = "root.ddec";
const ENTRY: &str = "entry.ddea";
const BLOCK: &str = "block.ddea";

fn fixture() -> Result<tempfile::TempDir> {
    let tmp = tempfile::tempdir()?;
    for file in [ROOT, ENTRY, BLOCK] {
        fs::copy(Path::new(FIXTURES).join(file), tmp.path().join(file))?;
    }
    Ok(tmp)
}

fn cli(dir: &Path, args: &[&str], expected: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_ddea"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(expected), "{args:?}: {output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["ok"], expected == 0, "{report}");
    report
}

fn run(dir: &Path, project: &str, out: &str, digest: &Value) -> Vec<Value> {
    let report = cli(dir, &["run", project, "--out", out], 0);
    assert_eq!(report["executor"], "worker");
    assert_eq!(report["digest"], *digest);
    assert_eq!(report["S"], 4);
    assert_eq!(report["D"], 4);
    let frames = Recorder::read_verified(&dir.join(out));
    assert_eq!(frames.len(), 4);
    frames
}

fn compare_entries(dir: &Path, root: &str, entry: &str, block: &str) -> Result<()> {
    let original = fs::read(dir.join(block))?;
    let a = cli(dir, &["validate", root], 0);
    let b = cli(dir, &["validate", entry], 0);
    assert_eq!(a["scope"], "project-tree");
    assert_eq!(b["scope"], "project-tree");
    assert_eq!(a["projectId"], "p3-root");
    assert_eq!(b["projectId"], a["projectId"]);
    assert_eq!(a["digest"].as_str().unwrap().len(), 64);
    assert_eq!(a["digest"], b["digest"]);
    assert_eq!(a["plan"], b["plan"]);
    let instances = a["plan"]["instances"].as_array().unwrap();
    assert_eq!(instances.len(), 3);
    assert_eq!(instances[0]["path"], "");
    for (instance, path, gain) in [(&instances[1], "left", 3.0), (&instances[2], "right", 2.0)] {
        assert_eq!(instance["path"], path);
        assert_eq!(instance["source"], block);
        assert_eq!(
            instance["effective"]["parameters"]["gain"].as_f64(),
            Some(gain)
        );
        assert_eq!(instance["effective"]["fidelity"], "L1");
        assert_eq!(instance["probes"][0]["key"], format!("{path}/out"));
        assert_eq!(instance["probes"][0]["name"], "Sum");
    }

    let frames = run(dir, root, "direct", &a["digest"]);
    assert_eq!(frames, run(dir, entry, "linked", &b["digest"]));
    let expected = [(3.0, 2.0), (9.0, 6.0), (6.0, 4.0), (6.0, 4.0)];
    for (i, &(left, right)) in expected.iter().enumerate() {
        let frame = &frames[i];
        assert_eq!(frame["time"].as_f64(), Some(i as f64 * 0.001));
        let events = frame["events"].as_array().unwrap();
        assert_eq!(events.len(), if i == 1 || i == 2 { 2 } else { 0 });
        for (key, value) in [("left/out", left), ("right/out", right)] {
            assert_eq!(frame["values"][key].as_f64(), Some(value));
            if !events.is_empty() {
                let event = events.iter().find(|e| e["source"] == key).unwrap();
                assert_eq!(event["left"], frames[i - 1]["values"][key]);
                assert_eq!(event["right"], frame["values"][key]);
            }
        }
    }
    assert_eq!(fs::read(dir.join(block))?, original);
    fs::remove_file(dir.join(block))?;
    let replay = cli(dir, &["replay", "linked", "--out", "copy"], 0);
    assert_eq!(replay["match"], true);
    assert_eq!(replay["digest"], a["digest"]);
    assert_eq!(Recorder::read_verified(&dir.join("copy")), frames);
    Ok(())
}

#[test]
fn shared_control_template_is_isolated_and_replay_is_frozen() -> Result<()> {
    let tmp = fixture()?;
    compare_entries(tmp.path(), ROOT, ENTRY, BLOCK)
}

#[test]
fn nested_wiring_drives_execution_independently_of_declaration_order() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = read_json(dir.join(ROOT))?;
    // Feed left from right (opposite to slot order), and observe both inner blocks.
    root["connections"][0]["from"] = json!({"instanceId":"right","portId":"out"});
    root["pathOverrides"]
        .as_array_mut()
        .unwrap()
        .push(json!({"path":"left/inner", "overrides":{"gain":4}, "fidelity":"L0"}));
    let mut parent = read_json(dir.join(BLOCK))?;
    let mut leaf = parent.clone();
    leaf["projectId"] = "leaf".into();
    leaf["components"][0]["type"] = "Gain".into();
    parent["instances"] = json!([{"instanceId":"inner","targetProjectId":"leaf","relativePath":"gain.ddea","interfaceVersion":"1.0"}]);
    parent["connections"] = json!([{"from":{"instanceId":"self","portId":"out"},"to":{"instanceId":"inner","portId":"in"}}]);
    fs::write(dir.join("gain.ddea"), leaf.to_string())?;
    fs::write(dir.join(BLOCK), parent.to_string())?;
    fs::write(dir.join(ROOT), root.to_string())?;
    let initial = cli(dir, &["validate", ROOT], 0);
    let frames = run(dir, ROOT, "chain", &initial["digest"]);
    assert_eq!(
        frames[1]["values"],
        json!({"right/out":6.0,"left/out":24.0,"left/inner/out":96.0,"right/inner/out":6.0})
    );
    assert_eq!(
        initial["plan"]["instances"][2]["effective"]["fidelity"],
        "L0"
    );
    assert_eq!(initial["plan"]["connections"].as_array().unwrap().len(), 4);
    for field in ["connections", "instances"] {
        root[field].as_array_mut().unwrap().reverse();
    }
    parent["ports"].as_array_mut().unwrap().reverse();
    fs::write(dir.join(BLOCK), parent.to_string())?;
    fs::write(dir.join(ROOT), root.to_string())?;
    let reordered = cli(dir, &["validate", ENTRY], 0);
    assert_eq!(initial["plan"], reordered["plan"]);
    assert_eq!(frames, run(dir, ENTRY, "reordered", &reordered["digest"]));
    // A cycle of signal edges is not a cycle of project files. This execution
    // profile cannot solve it and must not silently substitute a previous value.
    root["connections"][0]["from"] = json!({"instanceId":"left","portId":"out"});
    fs::write(dir.join(ROOT), root.to_string())?;
    let denied = cli(dir, &["run", ROOT, "--out", "cycle"], 5);
    assert_eq!(denied["diagnostics"][0]["pointer"], "/connections");
    assert!(!dir.join("cycle").exists());
    Ok(())
}

#[test]
fn control_root_can_instantiate_a_circuit_template() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let mut root = read_json(Path::new(FIXTURES).join(ROOT))?;
    let mut entry = read_json(Path::new(FIXTURES).join(ENTRY))?;
    let mut block = read_json(Path::new(FIXTURES).join(BLOCK))?;
    root["kind"] = json!("control");
    for instance in root["instances"].as_array_mut().unwrap() {
        instance["relativePath"] = json!("block.ddec");
    }
    block["kind"] = json!("circuit");
    entry["kind"] = json!("circuit");
    entry["experimentRoot"]["relativePath"] = json!("root.ddea");
    fs::write(dir.join("root.ddea"), root.to_string())?;
    fs::write(dir.join("entry.ddec"), entry.to_string())?;
    fs::write(dir.join("block.ddec"), block.to_string())?;
    compare_entries(dir, "root.ddea", "entry.ddec", "block.ddec")
}

#[test]
fn probe_rename_only_changes_display_names_in_the_plan() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut before = cli(dir, &["validate", ROOT], 0);
    let frames = run(dir, ROOT, "before", &before["digest"]);
    let mut block = read_json(dir.join(BLOCK))?;
    block["probes"][0]["name"] = json!("累计值");
    fs::write(dir.join(BLOCK), block.to_string())?;
    let after = cli(dir, &["validate", ENTRY], 0);
    for slot in [1, 2] {
        before["plan"]["instances"][slot]["probes"][0]["name"] = json!("累计值");
    }
    assert_eq!(after["plan"], before["plan"]);
    assert_eq!(run(dir, ENTRY, "after", &after["digest"]), frames);
    Ok(())
}

#[test]
fn saving_the_template_mid_run_only_changes_the_next_run() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    // Let right inherit the template default, while left keeps its path override.
    let mut root = read_json(dir.join(ROOT))?;
    root["instances"][1]["overrides"] = json!({});
    fs::write(dir.join(ROOT), root.to_string())?;
    let snapshot = prepare_project(dir.join(ENTRY))?;
    let payload = json!({"format":ddea_cli::INSTANCE_START,"snapshot":snapshot});
    let worker = WorkerProcess::new(
        Path::new(env!("CARGO_BIN_EXE_ddea_worker")),
        "p3-save",
        Duration::from_secs(5),
    )?;
    worker.request(1, "start", &payload)?;
    let first = worker.request(2, "step", &Value::Null)?;
    assert_eq!(first["values"]["right/out"].as_f64(), Some(1.0));
    let mut block = read_json(dir.join(BLOCK))?;
    block["parameters"][0]["default"] = json!(5);
    fs::write(dir.join(BLOCK), block.to_string())?;
    for (seq, expected) in [(3, 3.0), (4, 2.0), (5, 2.0)] {
        let frame = worker.request(seq, "step", &Value::Null)?;
        assert_eq!(frame["values"]["right/out"].as_f64(), Some(expected));
    }
    worker.request(6, "finish", &Value::Null)?;
    let next = cli(dir, &["validate", ROOT], 0);
    assert_ne!(snapshot["digest"], next["digest"]);
    let frames = run(dir, ROOT, "next", &next["digest"]);
    assert_eq!(frames[0]["values"]["right/out"].as_f64(), Some(5.0));
    assert_eq!(frames[0]["values"]["left/out"].as_f64(), Some(3.0));
    Ok(())
}

#[test]
fn child_build_commands_can_be_inspected_but_not_run() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut block = read_json(dir.join(BLOCK))?;
    block["buildCommand"] = json!("echo unexpected > executed.txt");
    fs::write(dir.join(BLOCK), block.to_string())?;
    assert_eq!(cli(dir, &["validate", ENTRY], 0)["scope"], "project-tree");
    let denied = cli(dir, &["run", ENTRY, "--out", "denied"], 5);
    let error = &denied["diagnostics"][0];
    assert_eq!(error["code"], "trust.denied");
    let location = format!("{} {}", error["pointer"], error["message"]);
    assert!(
        location.contains(BLOCK) && location.contains("/buildCommand"),
        "{denied}"
    );
    assert!(!dir.join("executed.txt").exists());
    assert!(!dir.join("denied").exists());
    Ok(())
}

#[test]
fn recursive_reference_reports_the_closed_project_chain() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut block = read_json(dir.join(BLOCK))?;
    block["instances"] = json!([{"instanceId":"back", "targetProjectId":"p3-root",
        "relativePath":ROOT, "interfaceVersion":"1.0", "overrides":{}, "fidelity":"L1"}]);
    fs::write(dir.join(BLOCK), block.to_string())?;
    let report = cli(dir, &["validate", ENTRY], 2);
    let error = &report["diagnostics"][0];
    assert_eq!(error["code"], "reference.cycle");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("p3-root -> p3-block -> p3-root"),
        "{report}"
    );
    Ok(())
}

#[test]
fn broken_child_interfaces_identify_both_affected_connections() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let block = read_json(dir.join(BLOCK))?;
    let mut deleted = block.clone();
    deleted["ports"].as_array_mut().unwrap().remove(0);
    deleted["ports"][0]["directInputs"] = json!([]);
    let mut unit = block.clone();
    unit["ports"][0]["unit"] = json!("V");
    let mut clock = block;
    clock["clocks"][0]["period"] = json!(0.002);
    for (model, code) in [
        (deleted, "connection.port"),
        (unit, "connection.unit"),
        (clock, "connection.clock"),
    ] {
        fs::write(dir.join(BLOCK), model.to_string())?;
        let report = cli(dir, &["run", ENTRY, "--out", "invalid"], 2);
        let errors = report["diagnostics"].as_array().unwrap();
        for i in 0..2 {
            let at = format!("/connections/{i}/to/portId");
            assert!(
                errors
                    .iter()
                    .any(|e| e["code"] == code && e["pointer"] == at),
                "{report}"
            );
        }
        assert!(!dir.join("invalid").exists());
    }
    Ok(())
}
