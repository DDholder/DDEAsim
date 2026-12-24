use ddea_project::{Diagnostics, Project, validate_model, validate_project};
use serde_json::{Value, json};

fn control() -> Project {
    Project {
        source: "loop.ddea".into(),
        document: json!({
            "schemaVersion":"1.0", "interfaceVersion":"1.0", "kind":"control", "projectId":"loop",
            "clocks":[{"clockId":"pwm", "period":0.0001}],
            "ports":[
                {"portId":"out", "name":"输出", "direction":"output", "kind":"signal", "dtype":"double",
                 "width":1, "unit":"V", "clockId":"pwm", "directInputs":["in"]},
                {"portId":"in", "name":"输入", "direction":"input", "kind":"signal", "dtype":"double",
                 "width":1, "unit":"V", "clockId":"pwm"}
            ],
            "connections":[{"from":{"instanceId":"self", "portId":"out"}, "to":{"instanceId":"self", "portId":"in"}}],
            "components":[{"id":"pi", "type":"PI", "kp":1}], "experiment":{}, "instances":[]
        }),
    }
}

fn reject(project: &Project, code: &str, pointer: &str) {
    let errors = validate_project(project)
        .unwrap_err()
        .downcast::<Diagnostics>()
        .unwrap();
    assert!(
        errors
            .0
            .iter()
            .any(|d| d.code == code && d.pointer == pointer && !d.message.is_empty()),
        "expected {code} at {pointer}, got {errors}"
    );
}

#[test]
fn v00_project_contract_and_versions() {
    let mut p = control();
    validate_project(&p).unwrap();
    validate_model(&p.document).unwrap();
    p.source = "buck.ddec".into();
    reject(&p, "project.kind", "/kind");
    p.document = json!({"schemaVersion":"1.123", "interfaceVersion":"1.0", "kind":"circuit", "projectId":"buck", "ports":[]});
    validate_project(&p).unwrap();
    p.document.as_object_mut().unwrap().remove("ports");
    reject(&p, "field.array", "/ports");
    p.document = Value::Null;
    reject(&p, "field.object", "");
    for (pointer, value, code) in [
        ("/schemaVersion", json!("2.0"), "version.unsupported"),
        (
            "/interfaceVersion",
            json!("999999999999999999999999.0"),
            "version.unsupported",
        ),
        ("/schemaVersion", json!("1.0x"), "version.invalid"),
        ("/interfaceVersion", json!(1), "field.required"),
        ("/projectId", json!(" \t"), "field.required"),
        ("/instances", json!([{}]), "reference.unsupported"),
        ("/instances", Value::Null, "field.array"),
        ("/experiment", json!(false), "field.object"),
        ("/components/0/type", json!(1), "field.required"),
        ("/clocks/0/clockId", json!("continuous"), "clock.duplicate"),
        ("/clocks/0/period", json!(0), "clock.period"),
        ("/clocks/0/period", Value::Null, "clock.period"),
    ] {
        let mut p = control();
        *p.document.pointer_mut(pointer).unwrap() = value;
        reject(&p, code, pointer);
    }
}

#[test]
fn component_models_must_link_to_declarations() {
    let mut p = control();
    for model in [Value::Null, json!(""), json!("model.json")] {
        p.document["components"][0]["model"] = model;
        reject(&p, "component.resource", "/components/0/model");
    }
    p.document["resources"] = json!([{"relativePath":"model.json"}]);
    validate_project(&p).unwrap(); // Validation alone does not access the filesystem.
    p.document["resources"][0]["relativePath"] = json!("renamed.json");
    reject(&p, "component.resource", "/components/0/model");
    let components = p.document["components"].as_array_mut().unwrap();
    components.push(components[0].clone());
    reject(&p, "component.duplicate", "/components/1/id");
}

#[test]
fn v00_port_contract_and_direct_inputs() {
    for (pointer, value, code) in [
        ("/ports/1", json!(false), "field.object"),
        ("/ports/1/portId", json!("out"), "port.duplicate"),
        ("/ports/1/name", json!(""), "field.required"),
        ("/ports/1/width", json!(-1), "port.width"),
        ("/ports/1/width", json!(0), "port.width"),
        ("/ports/1/width", json!(2.5), "port.width"),
        ("/ports/1/width", json!(true), "port.width"),
        ("/ports/1/unit", json!("volts?"), "port.unit"),
        ("/ports/1/kind", json!("bad"), "field.invalid"),
        ("/ports/1/direction", json!("inout"), "port.direction"),
        ("/ports/1/dtype", json!("bool"), "field.invalid"),
        ("/ports/1/clockId", json!("missing"), "port.clock"),
        ("/ports/0/directInputs/0", json!("out"), "port.dependency"),
        ("/ports/0/directInputs/0", json!({}), "port.dependency"),
    ] {
        let mut p = control();
        *p.document.pointer_mut(pointer).unwrap() = value;
        reject(&p, code, pointer);
    }
    let mut p = control();
    p.document["ports"][0]["directInputs"] = json!(["in", "in"]);
    reject(&p, "port.dependency", "/ports/0/directInputs/1");
    p.document["ports"][0]
        .as_object_mut()
        .unwrap()
        .remove("directInputs");
    reject(&p, "field.array", "/ports/0/directInputs");
}

#[test]
fn connection_endpoints_domains_drivers_and_physical_nets() {
    for (pointer, value, code) in [
        ("/connections/0/from", json!(0), "field.object"),
        (
            "/connections/0/from/instanceId",
            json!("child"),
            "reference.unsupported",
        ),
        ("/connections/0/to/portId", json!("输入"), "connection.port"),
        (
            "/connections/0/from/portId",
            json!("in"),
            "connection.direction",
        ),
        (
            "/connections/0/to/portId",
            json!("out"),
            "connection.direction",
        ),
    ] {
        let mut p = control();
        *p.document.pointer_mut(pointer).unwrap() = value;
        reject(&p, code, pointer);
    }
    for (key, value, code) in [
        ("width", json!(2), "connection.width"),
        ("kind", json!("trigger"), "connection.kind"),
        ("dtype", json!("float"), "connection.dtype"),
        ("unit", json!("1"), "connection.unit"),
        ("clockId", json!("continuous"), "connection.clock"),
    ] {
        let mut p = control();
        p.document["ports"][1][key] = value;
        reject(&p, code, "/connections/0/to/portId");
    }
    let mut p = control();
    p.document["ports"][0]["unit"] = json!("Ω");
    p.document["ports"][1]["unit"] = json!("Ohm");
    validate_project(&p).unwrap();
    let edges = p.document["connections"].as_array_mut().unwrap();
    edges.push(edges[0].clone());
    reject(&p, "connection.drivers", "/connections/1/to/portId");
    p.source = "net.ddec".into();
    p.document["kind"] = json!("circuit");
    let ports = p.document["ports"].as_array_mut().unwrap();
    for port in ports.iter_mut() {
        port["kind"] = json!("physical");
        port["direction"] = json!("inout");
        port["clockId"] = json!("continuous");
        port.as_object_mut().unwrap().remove("directInputs");
    }
    ports.push(ports[0].clone());
    ports[2]["portId"] = json!("third");
    p.document["connections"][1]["from"]["portId"] = json!("third");
    validate_project(&p).unwrap();
}
