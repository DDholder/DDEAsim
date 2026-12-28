use anyhow::Result;
use ddea_project::{control_inspection, control_plan, prepare_entry, prepare_input, read_project};
use ddea_runtime::WorkerProcess;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/control/unified/plan")
        .join(name)
}

fn refused(payload: &Value, code: &str) -> Result<()> {
    let worker = WorkerProcess::new(
        Path::new(env!("CARGO_BIN_EXE_ddea_worker")),
        "control-uc05",
        Duration::from_secs(10),
    )?;
    let error = worker.request(1, "start", payload).unwrap_err();
    let text = error.to_string();
    assert!(text.contains(code), "{text}");
    Ok(())
}

#[test]
fn uc05_offline_review_and_worker_check_before_authorization() -> Result<()> {
    for filename in ["native.ddea", "standalone.ddea"] {
        let (root, snapshot) = prepare_entry(fixture(filename))?;
        let plan = control_plan(&snapshot)?;
        let payload = ddea_record::control::start_request(&snapshot, &root, &plan);
        for _ in 0..3 {
            let report = control_inspection::frozen(&snapshot, filename, "history");
            assert_eq!(report["ok"], true, "{report}");
            assert_eq!(report["requiresTrust"], filename == "native.ddea");
            assert_eq!(report["plan"], plan);
            assert_eq!(ddea_record::control::verify_start(&payload)?, plan);
        }
        let mut change = payload.clone();
        change["planDigest"] = json!("0".repeat(64));
        refused(&change, "control.plan_mismatch")?;
        let mut change = payload.clone();
        change["authorized"] = true.into();
        refused(&change, "control.plan_mismatch")?;
        let mut other = read_project(fixture(filename))?;
        other.document["components"][0]["value"] = json!(-1);
        let mut change = payload.clone();
        change["snapshot"] = prepare_input(&other)?.1;
        refused(&change, "control.plan_mismatch")?;
    }
    Ok(())
}

#[test]
fn uc05_control_digest_cannot_replace_the_frozen_electrical_input() -> Result<()> {
    let mut doc = read_project(fixture("circuit-root.ddec"))?;
    let (root, snapshot) = prepare_input(&doc)?;
    let plan = control_plan(&snapshot)?;
    let mut request = ddea_record::control::start_request(&snapshot, &root, &plan);
    assert_eq!(ddea_record::control::verify_start(&request)?, plan);
    doc.document["components"][0]["p"] = json!("changed");
    let (_, changed) = prepare_input(&doc)?;
    let modified = control_plan(&changed)?;
    assert_eq!(modified["digest"], plan["digest"]);
    assert_ne!(modified["electricalDigest"], plan["electricalDigest"]);
    request["snapshot"] = changed.clone();
    refused(&request, "control.plan_mismatch")?;
    request["snapshotDigest"] = changed["digest"].clone();
    refused(&request, "control.plan_mismatch")?;
    request["electricalDigest"] = modified["electricalDigest"].clone();
    assert_eq!(ddea_record::control::verify_start(&request)?, modified);
    Ok(())
}

#[test]
fn uc04_nested_reference_points_to_the_declaring_document() -> Result<()> {
    let path = fixture("../../../app/fixtures/a3/cycle/node_a.ddec");
    let project = read_project(&path)?;
    let expected = json!(["sub_b", "sub_a"]);
    let result = control_inspection::inspect(&path, &project.document, "file");
    assert_eq!(result["diagnostics"][0]["code"], "reference.cycle");
    assert_eq!(result["diagnostics"][0]["path"], expected);
    assert_eq!(result["diagnostics"][0]["source"], "node_b.ddea");
    let dir = tempfile::tempdir()?;
    let mut child = read_project(path.with_file_name("node_b.ddea"))?;
    child.document["instances"][0]["relativePath"] = json!("absent.ddec");
    std::fs::write(dir.path().join("node_b.ddea"), child.document.to_string())?;
    let report =
        control_inspection::inspect(&dir.path().join("node_a.ddec"), &project.document, "draft");
    let first = &report["diagnostics"][0];
    assert_eq!(first["path"], expected, "{report}");
    assert_eq!(first["source"], "node_b.ddea");
    assert_eq!(first["pointer"], "/instances/0/relativePath");
    Ok(())
}

#[test]
fn uc04_worker_rejects_invalid_control_wiring_before_digest_comparison() -> Result<()> {
    for (name, code) in [
        ("missing-port.ddea", "connection.port"),
        ("cross-rate.ddea", "connection.clock"),
        ("unknown.ddea", "control.unsupported"),
    ] {
        let (root, snapshot) = prepare_entry(fixture(name))?;
        let payload = json!({"format":ddea_cli::CONTROL_START,"snapshot":snapshot,
            "projectRoot":root,"snapshotDigest":snapshot["digest"],"planDigest":"无效计划"});
        refused(&payload, code)?;
    }
    Ok(())
}

#[test]
fn uc03_local_projection_is_explicit_and_read_only() -> Result<()> {
    let mut source = read_project(fixture("standalone.ddea"))?;
    let model = &mut source.document;
    let fields = model.as_object_mut().unwrap();
    fields.remove("experiment");
    fields.remove("clocks");
    let links = fields.remove("controlLinks").unwrap();
    fields.insert("connections".into(), links);
    for b in fields["components"].as_array_mut().unwrap() {
        b.as_object_mut().unwrap().remove("clockId");
    }
    let old = source.document.clone();
    let projected = control_inspection::project_local(&source, 1e-5)?;
    let projected_plan = control_plan(&prepare_input(&projected)?.1)?;
    let report = control_inspection::inspect(&source.source, &source.document, "draft");
    assert_eq!(report["projection"], true, "{report}");
    assert_eq!(projected_plan, report["plan"]);
    assert_eq!(source.document, old);
    assert_eq!(report["migration"]["readOnly"], true);
    source.document["clocks"] = json!([{"clockId":"local","period":0.001}]);
    let reopened = control_inspection::inspect(&source.source, &source.document, "file");
    assert_eq!(
        reopened["plan"]["tasks"][0]["clockId"], "local",
        "{reopened}"
    );
    assert_eq!(reopened["plan"]["tasks"][0]["period"], 0.001);
    Ok(())
}
