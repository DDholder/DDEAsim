use ddea_project::read_json;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const CLI: &str = env!("CARGO_BIN_EXE_ddea");
const TESTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests");

fn invoke(dir: &Path, args: &[&str], code: i32) -> Value {
    let p = Command::new(CLI)
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(p.status.code(), Some(code), "{p:?}");
    let doc: Value = serde_json::from_slice(&p.stdout).unwrap();
    assert_eq!(doc["ok"], code == 0);
    doc
}

#[test]
fn preview_is_static_and_bad_cards_or_grants_cannot_launch() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    for file in ["demo.lib", "double.json"] {
        fs::copy(
            Path::new(TESTS).join("platform/p4").join(file),
            root.join(file),
        )?;
    }
    let preview = invoke(root, &["device-preview", "double.json"], 0);
    assert_eq!(preview["model"]["convergence"], "notRun");
    assert_eq!(preview["windows"].as_array().unwrap().len(), 2);
    assert_eq!(fs::read_dir(root)?.count(), 2);
    let run = [
        "device",
        "double.json",
        "--out",
        "never",
        "--spice",
        "demo.lib",
        "--sha256",
        "wrong",
    ];
    invoke(root, &run, 5);
    for (pointer, value) in [
        ("/drive", Value::Null),
        ("/drive/reference", json!("D")),
        ("/model/pins", json!(["G", "D", "S"])),
        ("/model/path", json!("absent.lib")),
        ("/parasitics/shuntC/policy", json!("short")),
        ("/model/sha256", json!("changed")),
    ] {
        let mut config = preview["config"].clone();
        *config.pointer_mut(pointer).unwrap() = value;
        fs::write(root.join("double.json"), config.to_string())?;
        let error = invoke(root, &run, 2);
        assert!(
            error["diagnostics"][0]["message"]
                .as_str()
                .unwrap()
                .contains("Q1")
        );
    }
    assert!(!root.join("never").exists());
    Ok(())
}

fn wired_buck(root: &Path, configure: impl FnOnce(&mut Value)) -> anyhow::Result<()> {
    for file in ["demo.lib", "double.json"] {
        fs::copy(
            Path::new(TESTS).join("platform/p4").join(file),
            root.join(file),
        )?;
    }
    let mut project = read_json(Path::new(TESTS).join("app/fixtures/wired/buck_step.ddec"))?;
    project["experiment"]["endTime"] = json!(23.5e-6);
    project["experiment"]["samplePeriod"] = json!(1e-6);
    configure(&mut project);
    fs::write(root.join("buck.ddec"), project.to_string())?;
    invoke(root, &["run", "buck.ddec", "--out", "record"], 0);
    Ok(())
}

fn preview_window(root: &Path, selection: Value, code: i32) -> anyhow::Result<Value> {
    fs::write(root.join("selection.json"), selection.to_string())?;
    Ok(invoke(
        root,
        &[
            "device-preview",
            "double.json",
            "--record",
            "record",
            "--window",
            "selection.json",
        ],
        code,
    ))
}

#[test]
fn circuit_window_preserves_device_crossings_between_commits() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    wired_buck(root, |project| {
        let parts = project["components"].as_array_mut().unwrap();
        parts.iter_mut().find(|p| p["id"] == "PWM1").unwrap()["p"] = json!("drv");
        parts.push(json!({"id":"Rg","type":"R","p":"drv","n":"g","value":10.}));
        parts.push(json!({"id":"Cge","type":"C","p":"g","n":"sw","value":1e-8}));
    })?;
    let selection = json!({"originCommit":1,"startCommit":3,"endCommit":25});
    let preview = preview_window(root, selection.clone(), 0)?;
    let w = &preview["replay"];
    assert_eq!(w["source"]["engine"], "circuit-l1/1");
    assert_eq!(w["source"]["gateNetwork"], "seriesRC");
    assert_eq!(w["source"]["samplePeriod"], 1e-6);
    assert_eq!(w["endSeconds"], 23.5e-6);
    assert_eq!(w["initial"]["gate"], 0);
    assert_eq!(w["initial"]["loadOhm"], 240.);
    assert_eq!(w["startState"]["gate"], 1);
    assert_eq!(w["startState"]["gateLeft"], 1);
    assert!(w.get("tickSeconds").is_none());
    let frames = ddea_record::Recorder::read_verified(&root.join("record"));
    let edges: Vec<_> = frames
        .iter()
        .flat_map(|f| f["events"].as_array().unwrap())
        .filter(|e| e["source"] == "gate.Q1")
        .collect();
    assert_eq!(edges.len(), 5);
    let first = edges[0]["eventTime"].as_f64().unwrap();
    assert!(first > 0. && first < 1e-6);
    assert!(
        preview["netlist"]
            .as_str()
            .unwrap()
            .contains(&format!("+ {first:e} "))
    );
    assert_eq!(w["gates"].as_array().unwrap().len(), edges.len());
    for (index, edge) in edges.iter().enumerate() {
        assert_eq!(w["gates"][index]["time"], edge["eventTime"]);
        assert_eq!(w["gates"][index]["left"].as_f64(), edge["left"].as_f64());
        assert_eq!(w["gates"][index]["right"].as_f64(), edge["right"].as_f64());
    }
    assert_eq!(w["startState"]["iL"], frames[2]["values"][r#"I["L1"]"#]);
    assert_eq!(
        w["startState"]["vout"],
        frames[2]["values"][r#"V["out","0"]"#]
    );
    assert_eq!(preview["model"]["convergence"], "notRun");
    invoke(
        root,
        &[
            "device",
            "double.json",
            "--record",
            "record",
            "--window",
            "selection.json",
            "--out",
            "never",
            "--spice",
            "demo.lib",
            "--sha256",
            "wrong",
        ],
        5,
    );
    assert!(!root.join("never").exists());
    fs::write(root.join("record/metrics.json"), "{}")?;
    preview_window(root, selection, 3)?;
    Ok(())
}

#[test]
fn circuit_window_starts_at_the_committed_right_limit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    wired_buck(root, |_| {})?;
    let selection = json!({"originCommit":6,"startCommit":11,"endCommit":21});
    let preview = preview_window(root, selection.clone(), 0)?;
    let w = &preview["replay"];
    assert_eq!(w["initial"]["gateLeft"], 1);
    assert_eq!(w["initial"]["gate"], 0);
    assert_eq!(w["startState"]["gateLeft"], 0);
    assert_eq!(w["startState"]["gate"], 1);
    assert_eq!(w["gates"].as_array().unwrap().len(), 3);
    assert_eq!(w["gates"][2]["time"], w["durationSeconds"]);
    for (key, value) in [
        ("originCommit", json!(0)),
        ("startCommit", json!(6)),
        ("endCommit", json!(26)),
        ("gates", json!([])),
        ("initial", json!({})),
        ("preRunTicks", json!(2)),
    ] {
        let mut invalid = selection.clone();
        invalid[key] = value;
        preview_window(root, invalid, 3)?;
    }
    Ok(())
}

#[test]
fn circuit_window_rejects_hidden_load_changes_and_unmapped_power_branches() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    wired_buck(root, |project| {
        let exp = &mut project["experiment"];
        exp["controls"][0]["source"]["stepTime"] = json!(10e-6);
        exp["wiring"]["components"][2]["stepTime"] = json!(10e-6);
    })?;
    for (origin, start, end) in [(1, 3, 11), (1, 12, 16)] {
        preview_window(
            root,
            json!({"originCommit":origin,"startCommit":start,"endCommit":end}),
            3,
        )?;
    }
    let selection = json!({"originCommit":11,"startCommit":13,"endCommit":21});
    let w = preview_window(root, selection.clone(), 0)?;
    assert_eq!(w["replay"]["initial"]["loadOhm"], 10.);

    let parasitic = tempfile::tempdir()?;
    wired_buck(parasitic.path(), |project| {
        let coil = &mut project["components"][3];
        coil["modelLevel"] = json!("engineering");
        coil["dcr"] = json!(0.05);
    })?;
    preview_window(parasitic.path(), selection.clone(), 3)?;

    let missing = tempfile::tempdir()?;
    wired_buck(missing.path(), |project| {
        let wiring = &mut project["experiment"]["wiring"];
        wiring["components"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|part| part["id"] == "Scope2")
            .unwrap()["inputCount"] = json!(3);
        wiring["connections"]
            .as_array_mut()
            .unwrap()
            .retain(|wire| wire["from"]["portId"] != "gateState");
        project["experiment"]["measurementPlan"]["channels"]
            .as_array_mut()
            .unwrap()
            .retain(|id| id != r#"G["Q1"]"#);
    })?;
    preview_window(missing.path(), selection, 3)?;
    Ok(())
}

#[test]
fn failed_source_never_dispatches_its_window_and_sibling_record_matches_single()
-> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::copy(
        Path::new(TESTS).join("platform/fixtures/pi.ddea"),
        root.join("pi.ddea"),
    )?;
    let single = invoke(root, &["run", "pi.ddea", "--out", "single"], 0);
    let spec = json!({"maxParallel":2,"memoryMiB":512,"cases":[
        {"caseId":"window","seed":17,"memoryMiB":128,"device":"missing.json","fromCase":"bad","dependsOn":["bad"],"window":{}},
        {"caseId":"ok","seed":1,"memoryMiB":128,"project":"pi.ddea"},
        {"caseId":"bad","seed":19,"memoryMiB":128,"project":"missing.ddec"}
    ]});
    fs::write(root.join("spec.json"), spec.to_string())?;
    let args = ["batch", "spec.json", "--out", "out"];
    let reply = invoke(root, &args, 6);
    assert_eq!(reply, read_json(root.join("out/summary.json"))?);
    let rows = reply["cases"].as_array().unwrap();
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[1]["status"], "succeeded");
    assert_eq!(rows[2]["status"], "skipped");
    assert!(rows[2].get("runDir").is_none());
    assert_eq!(rows[1]["result"]["digest"], single["digest"]);
    let record = Path::new(rows[1]["runDir"].as_str().unwrap()).join("record");
    assert_eq!(
        ddea_record::Recorder::read_verified(&record),
        ddea_record::Recorder::read_verified(&root.join("single"))
    );
    invoke(root, &args, 4);
    Ok(())
}

#[test]
fn invalid_schedule_reserves_nothing_and_seed_cannot_override_frozen_input() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::copy(
        Path::new(TESTS).join("platform/fixtures/pi.ddea"),
        root.join("pi.ddea"),
    )?;
    let mut spec = json!({"maxParallel":1,"memoryMiB":64,"cases":[
        {"caseId":"x","seed":42,"memoryMiB":64,"project":"pi.ddea","dependsOn":["x"]}
    ]});
    let args = ["batch", "spec.json", "--out", "out"];
    fs::write(root.join("spec.json"), spec.to_string())?;
    invoke(root, &args, 2);
    assert!(!root.join("out").exists());
    spec["cases"][0]["dependsOn"] = json!([]);
    fs::write(root.join("spec.json"), spec.to_string())?;
    let failed = invoke(root, &args, 6);
    assert!(
        failed["cases"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("seed")
    );
    Ok(())
}
