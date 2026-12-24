use ddea_project::{Diagnostics, instance_plan, prepare_project};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn model(id: &str) -> Value {
    json!({
        "schemaVersion":"1.0", "interfaceVersion":"1.0", "kind":"control", "projectId":id,
        "instances":[], "clocks":[{"clockId":"tick", "period":0.001}],
        "ports":[
            {"portId":"out", "name":"Output", "direction":"output", "kind":"signal", "dtype":"double",
             "width":1, "unit":"V", "clockId":"tick", "directInputs":[]},
            {"portId":"in", "name":"Input", "direction":"input", "kind":"signal", "dtype":"double",
             "width":1, "unit":"V", "clockId":"tick"}
        ]
    })
}

fn child(id: &str, target: &str, file: &str) -> Value {
    json!({"instanceId":id, "targetProjectId":target, "relativePath":file, "interfaceVersion":"1.0"})
}

fn wire(from: &str, to: &str) -> Value {
    json!({"from":{"instanceId":from,"portId":"out"}, "to":{"instanceId":to,"portId":"in"}})
}

fn save(dir: &Path, name: &str, doc: &Value) {
    fs::write(dir.join(name), doc.to_string()).unwrap();
}

fn reject(dir: &Path, root: &Value, code: &str, pointer: &str) -> Diagnostics {
    save(dir, "root.ddea", root);
    let errors = prepare_project(dir.join("root.ddea"))
        .unwrap_err()
        .downcast::<Diagnostics>()
        .unwrap();
    assert!(
        errors
            .0
            .iter()
            .any(|d| d.code == code && d.pointer == pointer),
        "expected {code} at {pointer}, got {errors}"
    );
    errors
}

#[test]
fn nested_siblings_share_templates_but_not_paths_or_drivers() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::create_dir(base.join("sub")).unwrap();
    let mut root = model("root");
    root["kind"] = json!("circuit");
    root["instances"] = json!([
        child("left", "box", "sub\\box.ddea"),
        child("right", "box", "sub/box.ddea")
    ]);
    root["connections"] = json!([wire("self", "left"), wire("left", "right")]);
    let mut parent = model("box");
    parent["instances"] = json!([child("inner", "leaf", "leaf.ddea")]);
    parent["connections"] = json!([wire("self", "inner")]);
    save(base, "root.ddec", &root);
    save(base, "sub/box.ddea", &parent);
    save(base, "sub/leaf.ddea", &model("leaf"));
    let snapshot = prepare_project(base.join("root.ddec")).unwrap();
    assert_eq!(snapshot["model"]["templates"].as_object().unwrap().len(), 2);
    let plan = instance_plan(&snapshot).unwrap();
    let nodes: Vec<_> = plan
        .instances
        .iter()
        .map(|n| (n.path.as_str(), n.source.as_str()))
        .collect();
    assert_eq!(
        nodes,
        [
            ("", ""),
            ("left", "sub/box.ddea"),
            ("left/inner", "sub/leaf.ddea"),
            ("right", "sub/box.ddea"),
            ("right/inner", "sub/leaf.ddea")
        ]
    );
}

#[test]
fn cycles_close_by_root_identity_or_cached_path() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let mut root = model("root");
    root["instances"] = json!([child("left", "loop", "loop.ddea")]);
    for (target, file) in [
        ("root", "root.ddea"),
        ("root", "alias.ddea"),
        ("loop", "loop.ddea"),
    ] {
        let mut nested = model("loop");
        nested["instances"] = json!([child("back", target, file)]);
        save(base, "loop.ddea", &nested);
        save(base, "alias.ddea", &model("root"));
        let errors = reject(base, &root, "reference.cycle", "/instances/0/relativePath");
        let message = &errors.0[0].message;
        assert!(message.contains("left/back"));
        assert!(message.contains(&format!("root -> loop -> {target}")));
    }
}

#[test]
fn unsafe_paths_and_invalid_ids_are_rejected_before_loading() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let mut root = model("root");
    for name in [
        "../u.ddea",
        "dir\\..\\u.ddea",
        "./u.ddea",
        "C:u.ddea",
        "//host/u.ddea",
        "/u.ddea",
        "a//u.ddea",
        "NUL.ddea",
        "u.ddea:ads",
        "u.json",
        "a\\.ddea",
    ] {
        root["instances"] = json!([child("one", "x", name)]);
        reject(base, &root, "reference.path", "/instances/0/relativePath");
    }
    for id in ["self", ".", "..", "a/b", "a\\b", "a\nb"] {
        root["instances"] = json!([child(id, "x", "absent.ddea")]);
        reject(base, &root, "instance.id", "/instances/0/instanceId");
    }
    let item = child("x", "x", "absent.ddea");
    root["instances"] = json!([item, item]);
    reject(base, &root, "instance.duplicate", "/instances/1/instanceId");
}

#[test]
fn every_occurrence_checks_identity_version_and_nested_documents() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let mut root = model("root");
    let mut nested = model("child");
    save(base, "child.ddea", &nested);
    let item = child("left", "child", "child.ddea");
    for (field, code) in [
        ("targetProjectId", "reference.target"),
        ("interfaceVersion", "reference.version"),
    ] {
        root["instances"] = json!([item, child("right", "child", "child.ddea")]);
        root["instances"][1][field] = json!("1.1");
        let errors = reject(base, &root, code, &format!("/instances/1/{field}"));
        assert!(errors.0[0].message.contains("right"));
    }
    root["instances"] = json!([item]);
    nested["instances"] = json!([child("inner", "x", "missing.ddea")]);
    save(base, "child.ddea", &nested);
    let errors = reject(base, &root, "resource.missing", "/instances/0/relativePath");
    assert!(errors.0[0].message.contains("left/inner"));
    for (key, value, code) in [
        ("instances", json!({}), "field.array"),
        ("schemaVersion", json!("2.0"), "version.unsupported"),
        ("kind", json!("circuit"), "project.kind"),
    ] {
        let mut invalid = nested.clone();
        invalid[key] = value;
        save(base, "child.ddea", &invalid);
        reject(base, &root, code, &format!("/{key}"));
    }
}

#[test]
fn cross_project_edges_check_each_contract_and_all_affected_connections() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let mut root = model("root");
    root["instances"] = json!([child("a", "x", "x.ddea"), child("b", "x", "x.ddea")]);
    root["connections"] = json!([wire("self", "a"), wire("self", "b")]);
    for (pointer, value, code) in [
        ("/ports/1/portId", json!("Input"), "connection.port"),
        ("/ports/1/kind", json!("trigger"), "connection.kind"),
        ("/ports/1/dtype", json!("float"), "connection.dtype"),
        ("/ports/1/width", json!(2), "connection.width"),
        ("/ports/1/unit", json!("A"), "connection.unit"),
        ("/ports/1/clockId", json!("continuous"), "connection.clock"),
        ("/clocks/0/period", json!(0.002), "connection.clock"),
    ] {
        let mut nested = model("x");
        nested["ports"][0]["directInputs"] = json!(["in"]);
        *nested.pointer_mut(pointer).unwrap() = value;
        save(base, "x.ddea", &nested);
        let errors = reject(base, &root, code, "/connections/0/to/portId");
        if code == "connection.port" {
            assert!(errors.0.iter().any(|d| d.code == "port.dependency"));
        }
        assert!(
            errors
                .0
                .iter()
                .any(|d| d.code == code && d.pointer == "/connections/1/to/portId")
        );
    }
    let mut nested = model("x");
    nested["connections"] = json!([wire("self", "self")]);
    save(base, "x.ddea", &nested);
    let errors = reject(
        base,
        &root,
        "connection.drivers",
        "/connections/0/to/portId",
    );
    assert!(errors.0[0].message.contains("Instance a"));
    save(base, "x.ddea", &model("x"));
    root["connections"][0]["to"]["portId"] = json!("out");
    reject(
        base,
        &root,
        "connection.direction",
        "/connections/0/to/portId",
    );
    root["connections"] = json!([wire("a/inner", "b")]);
    reject(
        base,
        &root,
        "connection.instance",
        "/connections/0/from/instanceId",
    );
}

#[test]
fn physical_terminals_cannot_wire_across_project_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let mut root = model("root");
    let mut nested = model("x");
    for port in [&mut root["ports"][0], &mut nested["ports"][1]] {
        port["kind"] = json!("physical");
        port["direction"] = json!("inout");
        port["clockId"] = json!("continuous");
    }
    root["instances"] = json!([child("one", "x", "x.ddea")]);
    root["connections"] = json!([wire("self", "one")]);
    save(dir.path(), "x.ddea", &nested);
    reject(
        dir.path(),
        &root,
        "connection.physical",
        "/connections/0/to/portId",
    );
}

#[test]
fn depth_and_exponential_expansion_are_bounded() {
    let dir = tempfile::tempdir().unwrap();
    for (depth, branches, edges) in [(64, 1, 0), (65, 1, 0), (14, 2, 0), (12, 2, 13)] {
        for i in 0..=depth {
            let mut doc = model(&i.to_string());
            doc["connections"] = Value::Array(vec![wire("self", "self"); edges]);
            if i < depth {
                let next = (i + 1).to_string();
                doc["instances"] = (0..branches)
                    .map(|b| child(&b.to_string(), &next, &format!("{next}.ddea")))
                    .collect();
            }
            save(dir.path(), &format!("{i}.ddea"), &doc);
        }
        let result = prepare_project(dir.path().join("0.ddea"));
        if depth == 64 {
            result.unwrap();
            continue;
        }
        let errors = result.unwrap_err().downcast::<Diagnostics>().unwrap();
        assert_eq!(errors.0[0].code, "reference.limit");
    }
}
