use anyhow::Result;
use ddea_project::{Diagnostics, InstancePlan, Project, instance_plan, lock_project};
use serde_json::{Value, json};
use std::fs;

fn probe(id: &str) -> Value {
    json!({"probeId":id, "name":"Sum", "unit":"1", "dtype":"double", "policy":"sample", "side":"right"})
}

fn fixture() -> (Value, Value) {
    let reference = |id| json!({"instanceId":id, "targetProjectId":"pi", "relativePath":"pi.ddea", "interfaceVersion":"1.0"});
    let root = json!({
        "schemaVersion":"1.0", "interfaceVersion":"1.0", "projectId":"root", "kind":"circuit",
        "ports":[], "instances":[reference("right"), reference("left")], "probes":[probe("out")]
    });
    let child = json!({
        "schemaVersion":"1.0", "interfaceVersion":"1.0", "projectId":"pi", "kind":"control",
        "ports":[], "parameters":[{"parameterId":"gain", "unit":"1", "default":2.0}],
        "probes":[probe("out"), probe("in")]
    });
    (root, child)
}

fn plan(root: &Value, child: &Value) -> Result<InstancePlan> {
    plan_from(root, &[("pi.ddea", child)])
}

fn plan_from(root: &Value, templates: &[(&str, &Value)]) -> Result<InstancePlan> {
    let dir = tempfile::tempdir()?;
    for (name, template) in templates {
        fs::write(dir.path().join(name), serde_json::to_vec(template)?)?;
    }
    let snapshot = lock_project(&Project {
        source: dir.path().join("root.ddec"),
        document: root.clone(),
    })?;
    drop(dir);
    instance_plan(&snapshot)
}

#[test]
fn slots_and_bindings_ignore_declaration_order_and_display_names() -> Result<()> {
    let (mut root, mut child) = fixture();
    let mut expected = plan(&root, &child)?;
    assert_eq!(expected.instances[0].probes[0].key, "out");
    for (slot, path) in [(1, "left"), (2, "right")] {
        let node = &expected.instances[slot];
        assert_eq!(node.slot, slot);
        assert_eq!(node.path, path);
        assert_eq!(node.source, "pi.ddea");
        for (local, id) in [(0, "in"), (1, "out")] {
            assert_eq!(node.probes[local].slot, local);
            assert_eq!(node.probes[local].key, format!("{path}/{id}"));
        }
    }
    root["instances"].as_array_mut().unwrap().reverse();
    child["probes"].as_array_mut().unwrap().reverse();
    assert_eq!(plan(&root, &child)?, expected);
    child["probes"][1]["name"] = "Total".into();
    for node in &mut expected.instances[1..] {
        node.probes[1].name = "Total".into();
    }
    assert_eq!(plan(&root, &child)?, expected);
    Ok(())
}

#[test]
fn nested_bindings_keep_the_full_instance_path_and_shared_source() -> Result<()> {
    let (root, mut child) = fixture();
    child["instances"] = json!([{
        "instanceId":"inner", "targetProjectId":"sensor", "interfaceVersion":"1.0", "relativePath":"sensor.ddec"
    }]);
    let sensor = json!({
        "schemaVersion":"1.0", "interfaceVersion":"1.0", "projectId":"sensor", "kind":"circuit",
        "ports":[], "probes":[probe("out")]
    });
    let plan = plan_from(&root, &[("pi.ddea", &child), ("sensor.ddec", &sensor)])?;
    for (slot, path) in [(2, "left/inner"), (4, "right/inner")] {
        let node = &plan.instances[slot];
        assert_eq!(node.path, path);
        assert_eq!(node.source, "sensor.ddec");
        assert_eq!(node.probes[0].key, format!("{path}/out"));
    }
    Ok(())
}

#[test]
fn each_run_owns_parameters_state_and_samples_per_instance() -> Result<()> {
    let (root, child) = fixture();
    let compiled = plan(&root, &child)?;
    let left = &compiled.instances[1];
    let right = &compiled.instances[2];
    let out = left.probes[1].slot;
    let mut a = compiled.new_run();
    let b = compiled.new_run();
    a[left.slot].parameters.insert("gain".into(), 7.0);
    a[left.slot].state.push(2.0);
    a[left.slot].probes[out] = Some(0.0);
    assert_eq!(a[left.slot].probes[0], None);
    assert_eq!(left.effective.parameters["gain"], 2.0);
    for fresh in [&a[right.slot], &b[left.slot], &b[right.slot]] {
        assert_eq!(fresh.parameters["gain"], 2.0);
        assert!(fresh.state.is_empty());
        assert_eq!(fresh.probes[out], None);
    }
    let mut firmware = compiled.new_run_with(|node| vec![node.slot as u8; 8]);
    firmware[left.slot].state[0] = 10;
    assert_eq!(firmware[right.slot].state[0], right.slot as u8);
    Ok(())
}

#[test]
fn non_reentrant_module_cannot_be_reused_even_across_sources() -> Result<()> {
    let (mut root, mut child) = fixture();
    child["module"] = json!({"moduleId":"pi-lib", "reentrant":false});
    let error = plan(&root, &child).unwrap_err().downcast::<Diagnostics>()?;
    assert_eq!(error.0[0].code, "module.nonReentrant");
    for text in ["pi-lib", "left", "right", "pi.ddea"] {
        assert!(error.to_string().contains(text));
    }
    root["instances"].as_array_mut().unwrap().pop();
    plan(&root, &child)?;
    root["module"] = json!({"moduleId":"pi-lib", "reentrant":true});
    assert!(plan(&root, &child).is_err());
    child["module"]["reentrant"] = true.into();
    plan(&root, &child)?;
    root["module"]["reentrant"] = false.into();
    assert!(plan(&root, &child).is_err());
    root["module"]["reentrant"] = "false".into();
    assert!(plan(&root, &child).is_err());
    Ok(())
}

#[test]
fn malformed_probes_report_the_source_and_original_field() -> Result<()> {
    let (root, mut child) = fixture();
    for (field, bad) in [
        ("probeId", "out"),
        ("probeId", "x/out"),
        ("side", "middle"),
        ("dtype", "unknown"),
        ("policy", ""),
        ("name", ""),
        ("unit", "unknown"),
    ] {
        child["probes"][1] = probe("in");
        child["probes"][1][field] = bad.into();
        let errors = plan(&root, &child).unwrap_err().downcast::<Diagnostics>()?;
        assert_eq!(errors.0[0].pointer, format!("/probes/1/{field}"));
        assert!(errors.0[0].message.contains("left"));
        assert!(errors.0[0].message.contains("pi.ddea"));
    }
    child["probes"] = Value::Null;
    assert!(plan(&root, &child).is_err());
    Ok(())
}
