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
