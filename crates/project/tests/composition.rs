use anyhow::Result;
use ddea_project::{
    Diagnostics, Project, canonical_json, instance_plan, prepare_entry, prepare_input,
    prepare_project, read_json, sha256, validate_snapshot, verify_snapshot,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn fixture(name: &str) -> Value {
    read_json(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/platform/p3")
            .join(name),
    )
    .unwrap()
}

#[test]
fn entry_and_unsaved_root_share_the_actual_dependency_base() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join("experiment");
    let sub = dir.join("children");
    fs::create_dir_all(&sub)?;
    let mut entry = fixture("entry.ddea");
    entry["experimentRoot"]["relativePath"] = "experiment/root.ddec".into();
    let alias = temp.path().join("control.ddea");
    fs::write(&alias, entry.to_string())?;
    let mut input = Project {
        source: dir.join("root.ddec"),
        document: fixture("root.ddec"),
    };
    for item in input.document["instances"].as_array_mut().unwrap() {
        item["relativePath"] = "children/block.ddea".into();
    }
    fs::write(&input.source, input.document.to_string())?;
    let mut block = fixture("block.ddea");
    block["resources"] =
        json!([{"relativePath":"controller.c"},{"relativePath":"defs.h", "restricted":true}]);
    fs::write(sub.join("controller.c"), "#include \"defs.h\"")?;
    fs::write(sub.join("defs.h"), "#define G 42")?;
    let file = sub.join("block.ddea");
    fs::write(&file, block.to_string())?;
    let (base, frozen) = prepare_entry(&alias)?;
    assert_eq!(base, dir);
    assert_eq!(frozen["resources"].as_array().unwrap().len(), 2);
    assert_eq!(frozen["resources"][1]["relativePath"], "children/defs.h");
    assert_eq!(frozen["resources"][1]["restricted"], true);
    assert_eq!(frozen["resources"][1]["sha256"], sha256(b"#define G 42"));
    block["view"] = json!({"x": 5});
    fs::write(&file, block.to_string())?;
    input.document["view"] = json!({"tab": 3});
    assert_eq!(prepare_input(&input)?, (dir.clone(), frozen.clone()));
    input.document["experiment"]["seed"] = 22.into();
    assert_ne!(prepare_input(&input)?.1["digest"], frozen["digest"]);
    assert_eq!(prepare_project(&alias)?, frozen);
    fs::write(&file, "not JSON")?;
    assert_eq!(verify_snapshot(&frozen, &base)?, frozen);
    fs::write(sub.join("defs.h"), "#define G 41")?;
    validate_snapshot(&frozen)?;
    let errors = verify_snapshot(&frozen, &base)
        .unwrap_err()
        .downcast::<Diagnostics>()?;
    assert_eq!(errors.0[0].code, "resource.changed");
    assert!(errors.0[0].message.contains("children/defs.h"));
    Ok(())
}

#[test]
fn offline_validation_requires_exactly_the_reachable_templates_and_declarations() -> Result<()> {
    let frozen = prepare_project(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/p3/root.ddec"),
    )?;
    let mut altered = frozen.clone();
    altered["model"]["templates"]["block.ddea"]["parameters"][0]["default"] = 7.into();
    assert!(instance_plan(&altered).is_err());
    for (key, value) in [
        ("orphan.ddea", fixture("block.ddea")),
        ("block.ddea", Value::Null),
        ("block.ddea", {
            let mut doc = fixture("block.ddea");
            doc["resources"] = json!([{"relativePath":"missing.h"}]);
            doc
        }),
        ("block.ddea", {
            let mut doc = fixture("block.ddea");
            doc["view"] = json!({});
            doc
        }),
    ] {
        let mut bad = frozen.clone();
        bad["model"]["templates"][key] = value;
        let payload = json!({"model":bad["model"],"resources":bad["resources"]});
        bad["digest"] = sha256(canonical_json(&payload).as_bytes()).into();
        assert!(validate_snapshot(&bad).is_err());
    }
    Ok(())
}

#[test]
fn aliases_cannot_inject_inputs_or_select_the_wrong_target() -> Result<()> {
    let temp = tempfile::tempdir()?;
    fs::write(
        temp.path().join("root.ddec"),
        fixture("root.ddec").to_string(),
    )?;
    fs::write(
        temp.path().join("block.ddea"),
        fixture("block.ddea").to_string(),
    )?;
    let mut input = Project {
        source: temp.path().join("entry.ddea"),
        document: fixture("entry.ddea"),
    };
    prepare_input(&input)?;
    for (key, value) in [
        ("targetProjectId", "other"),
        ("interfaceVersion", "1.1"),
        ("relativePath", "../root.ddec"),
    ] {
        input.document = fixture("entry.ddea");
        input.document["experimentRoot"][key] = value.into();
        assert!(prepare_input(&input).is_err());
    }
    input.document = fixture("entry.ddea");
    input.document["experiment"] = json!({"seed":3});
    assert!(prepare_input(&input).is_err());
    input.document = fixture("block.ddea");
    input.document["fidelity"] = "L2".into();
    assert!(prepare_input(&input).is_err());
    Ok(())
}
