//! UC03–UC05 只核对结构、来源及阻断原因，不调用控制算法或电路求解器。
use ddea_project::{
    Diagnostics, Project, control_plan, prepare_entry, prepare_input, read_project,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/plan")
}
fn case(name: &str) -> Project {
    read_project(dir().join(name)).unwrap()
}
fn plan(p: &Project) -> Value {
    control_plan(&prepare_input(p).unwrap().1).unwrap()
}
fn reject(p: &Project, code: &str) {
    let e = prepare_input(p)
        .and_then(|(_, s)| control_plan(&s))
        .unwrap_err();
    let d = &e.downcast_ref::<Diagnostics>().unwrap().0[0];
    assert_eq!(d.code, code, "{}", d.message);
    assert!(!d.pointer.is_empty());
}

#[test]
fn scope_inputs_follow_their_sources_and_validate_the_configured_count() {
    let mut p = case("standalone.ddea");
    let parts = p.document["components"].as_array_mut().unwrap();
    parts.push(json!({"id":"meter","type":"Scope","clockId":"sample","inputCount":6}));
    parts.push(json!({"id":"time","type":"Clock","clockId":"sample"}));
    parts.push(json!({"id":"empty","type":"Scope","clockId":"sample","inputCount":1}));
    let links = p.document["controlLinks"].as_array_mut().unwrap();
    for (id, input) in [("source", "in2"), ("time", "in6")] {
        links.push(json!({"from":{"componentId":id,"portId":"out"},
            "to":{"componentId":"meter","portId":input}}));
    }
    let compiled = plan(&p);
    let meter = compiled["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == "meter")
        .unwrap();
    assert_eq!(meter["ports"].as_array().unwrap().len(), 6);
    assert_eq!(meter["ports"][5]["unit"], "s");
    assert_eq!(meter["ports"][1]["unit"], "1");
    p.document["components"][3]["inputCount"] = json!(5);
    reject(&p, "connection.port");
    p.document["components"][3]["inputCount"] = json!(0);
    reject(&p, "control.port");
}

#[test]
fn uc14_implicit_pi_template_is_read_only_and_does_not_relax_new_clocks() {
    let mut template =
        read_project(dir().join("../../../app/fixtures/a3/v06_buck_coupled/buck_pi.ddea")).unwrap();
    let version = plan(&template);
    assert_eq!(version["mode"], "legacy");
    assert_eq!(version["blocks"][0]["clockId"], "sample");
    template.document["experiment"] =
        json!({"workload":{"kind":"control-unified"},"endTime":0.001,"samplePeriod":1e-5});
    reject(&template, "control.clock");
}

#[test]
fn uc03_two_entries_and_instance_overrides() {
    let load = |name: &str| {
        let file = dir()
            .join("../../../app/fixtures/a3/v06_buck_coupled")
            .join(name);
        control_plan(&prepare_entry(file).unwrap().1).unwrap()
    };
    let a = load("buck_circuit_entry.ddec");
    assert_eq!(a, load("buck_control_entry.ddea"));
    assert_eq!(a["blocks"][0]["path"], json!(["ctrl_pi"]));
    assert_eq!(a["routes"].as_array().unwrap().len(), 2);
    for name in ["circuit-root.ddec", "control-root.ddea"] {
        let p = case(name);
        let frozen = plan(&p);
        assert_eq!(frozen["routes"].as_array().unwrap().len(), 4);
        assert_eq!(frozen["instances"].as_array().unwrap().len(), 2);
        assert_eq!(frozen["version"], "ddea.control-plan/1");
    }
    let mut circuit = case("circuit-root.ddec");
    let old = plan(&circuit);
    assert_eq!(old["blocks"][0]["parameters"]["gain"], 2.);
    circuit.document["instances"][0]["overrides"]["gain"] = json!(3);
    let changed = plan(&circuit);
    assert_eq!(changed["blocks"][0]["parameters"]["gain"], 3.);
    assert_ne!(old["digest"], changed["digest"]);
    circuit.document["components"][0]["p"] = json!("new");
    let rewired = plan(&circuit);
    assert_eq!(changed["digest"], rewired["digest"]);
    assert_ne!(changed["electricalDigest"], rewired["electricalDigest"]);
}

#[test]
fn uc03_stable_ids_ordered_inputs_and_source_mapping() {
    let mut p = case("standalone.ddea");
    let old = plan(&p);
    p.document["view"] = json!({"zoom":2});
    p.document["components"][0]["position"] = json!([88, 66]);
    p.document["experiment"]["samplePeriod"] = json!(0.00005);
    p.document["components"].as_array_mut().unwrap().reverse();
    p.document["controlLinks"].as_array_mut().unwrap().reverse();
    let next = plan(&p);
    assert_eq!(old["digest"], next["digest"]);
    assert_ne!(old["sources"], next["sources"]);
    p.document["controlLinks"][0]["from"]["componentId"] = json!("source");
    assert_ne!(old["digest"], plan(&p)["digest"]);
    p.document["components"][0] =
        json!({"type":"Sum","id":"sum","clockId":"sample","signs":[1,-1]});
    p.document["controlLinks"][0]["to"] = json!({"componentId":"sum","portId":"in1"});
    p.document["controlLinks"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "from":{"componentId":"gain","portId":"out"},"to":{"componentId":"sum","portId":"in2"}
        }));
    let sum = plan(&p);
    p.document["components"][0]["signs"] = json!([-1, 1]);
    assert_ne!(sum["digest"], plan(&p)["digest"]);
}

#[test]
fn uc03_template_reuse_and_legacy_timing() {
    let mut p = case("circuit-root.ddec");
    let mut copy = p.document["instances"][0].clone();
    copy["instanceId"] = json!("ctrl.2");
    copy["overrides"]["gain"] = json!(3);
    p.document["instances"].as_array_mut().unwrap().push(copy);
    p.document["connections"].as_array_mut().unwrap().push(json!({
        "from":{"instanceId":"self","portId":"sense"},"to":{"instanceId":"ctrl.2","portId":"sense"}
    }));
    let a = plan(&p);
    p.document["instances"].as_array_mut().unwrap().reverse();
    assert_eq!(a["digest"], plan(&p)["digest"]);
    assert_eq!(a["blocks"].as_array().unwrap().len(), 2);
    assert_ne!(a["blocks"][0]["path"], a["blocks"][1]["path"]);
    assert_ne!(a["blocks"][0]["parameters"], a["blocks"][1]["parameters"]);
    let mut legacy = case("../legacy/B.ddec");
    let b = plan(&legacy);
    assert_eq!(b["mode"], "legacy");
    legacy.document["experiment"]["samplePeriod"] = json!(0.00005);
    assert_ne!(b["digest"], plan(&legacy)["digest"]);
    legacy.document["experiment"]["controls"][1]["period"] = json!(0.00001);
    assert_eq!(b["digest"], plan(&legacy)["digest"]);
}

#[test]
fn uc04_endpoints_and_ownership() {
    for (name, code) in [
        ("missing-port.ddea", "connection.port"),
        ("cross-rate.ddea", "connection.clock"),
        ("unknown.ddea", "control.unsupported"),
    ] {
        reject(&case(name), code);
    }
    for (key, value, code) in [
        ("unit", json!("A"), "connection.unit"),
        ("width", json!(3), "connection.width"),
        ("dtype", json!("float"), "connection.dtype"),
    ] {
        let mut p = case("standalone.ddea");
        p.document["components"][0][key] = value;
        reject(&p, code);
    }
    let mut p = case("standalone.ddea");
    p.document["controlLinks"][0]["to"]["portId"] = json!("out");
    reject(&p, "connection.direction");
    let mut p = case("standalone.ddea");
    let edge = p.document["controlLinks"][1].clone();
    p.document["controlLinks"][0] = edge;
    reject(&p, "connection.drivers");
    p.document["controlLinks"] = json!([]);
    reject(&p, "control.input");
    let mut p = case("controller.ddea");
    reject(&p, "control.input");
    p.document["experiment"] =
        json!({"workload":{"kind":"control-unified"},"inputs":{"sense":{"initial":0}}});
    assert_eq!(plan(&p)["routes"].as_array().unwrap().len(), 3);
    p.document["experiment"]["inputs"]["sense"]["initial"] = json!([0, 0]);
    reject(&p, "control.input");
}

#[test]
fn uc11_transfer_state_dimensions_and_direct_inputs() {
    let mut p = case("standalone.ddea");
    let block = json!({"id":"gain","type":"TransferFn","clockId":"sample",
        "numerator":[1],"denominator":[0.001,1],"initialState":[0]});
    p.document["components"][1] = block.clone();
    let base = plan(&p);
    assert_eq!(base["blocks"][1]["ports"][1]["directInputs"], json!([]));
    p.document["components"][1]["method"] = json!({"kind":"tustin"});
    let changed = plan(&p);
    assert_ne!(base["digest"], changed["digest"]);
    assert_eq!(
        changed["blocks"][1]["ports"][1]["directInputs"],
        json!(["in"])
    );
    p.document["components"][1] = json!({"id":"gain","type":"TransferFunction","clockId":"sample",
        "num":[0,2],"den":[1],"initialState":[]});
    assert_eq!(
        plan(&p)["blocks"][1]["ports"][1]["directInputs"],
        json!(["in"])
    );
    for (key, value) in [
        ("num", json!([1])),
        ("denominator", json!([0, 1])),
        ("numerator", json!([1, 2, 3])),
        ("denominator", json!([[1], 1])),
        ("initialState", json!([0, 1])),
        ("domain", json!("s")),
    ] {
        p.document["components"][1] = block.clone();
        p.document["components"][1][key] = value;
        reject(&p, "control.parameter");
    }
    p.document["components"][1] = block;
    p.document["components"][1]["denominator"] = json!(vec![1.; 34]);
    reject(&p, "control.limit");
    let state = json!({"id":"gain","type":"StateSpace","clockId":"sample","domain":"discrete",
        "a":[[1,2],[0,1]],"b":[0,1],"c":[1,0],"d":0,"initialState":[0,0]});
    p.document["components"][1] = state.clone();
    assert_eq!(plan(&p)["blocks"][1]["ports"][1]["directInputs"], json!([]));
    for (key, value) in [
        ("a", json!([[1, 2], [3]])),
        ("b", json!([[1], [2]])),
        ("c", json!([0])),
        ("d", json!([0])),
        ("initialState", json!([null, 0])),
        ("method", json!({"kind":"zoh"})),
    ] {
        p.document["components"][1] = state.clone();
        p.document["components"][1][key] = value;
        reject(&p, "control.parameter");
    }
}

#[test]
fn uc12_nyquist_boundary_and_controller_realization() {
    let mut p = case("standalone.ddea");
    let pid = json!({"id":"gain","type":"PID","clockId":"sample","realization":"c3",
        "filterRadS":1000,"method":{"kind":"tustin","prewarpRadS":1000}});
    p.document["components"][1] = pid.clone();
    assert_eq!(plan(&p)["blocks"][1]["parameters"]["realization"], "c3");
    for w in [0., -1., std::f64::consts::PI / 1e-5, 1e6] {
        p.document["components"][1]["method"]["prewarpRadS"] = json!(w);
        reject(&p, "control.prewarp");
    }
    for (key, value) in [
        ("realization", json!("other")),
        ("initialIntegral", json!(0.1)),
        ("initialFilter", json!(1)),
        ("filterRadS", json!(0)),
        ("min", json!(-1)),
        ("bias", json!(1.2)),
        ("initialState", json!([0, 0])),
        ("method", json!({"kind":"zoh","prewarpRadS":1000})),
        ("method", json!({"kind":"tustin","file":"外部"})),
    ] {
        p.document["components"][1] = pid.clone();
        p.document["components"][1][key] = value;
        reject(&p, "control.parameter");
    }
}

#[test]
fn uc14_buck_operating_point_requires_positive_valley_and_fixed_units() {
    let mut p = case("standalone.ddea");
    p.document["components"][1] = json!({"id":"gain","type":"BuckAveragePlant","clockId":"sample",
        "vin":24,"l":0.0001,"c":0.00022,"rLoad":12,"duty":0.5,"switchingHz":100000});
    p.document["components"][2]["unit"] = json!("V");
    p.document["controlLinks"][0]["to"]["portId"] = json!("duty");
    p.document["controlLinks"][1]["from"]["portId"] = json!("vout");
    let plant = plan(&p);
    assert_eq!(plant["blocks"][1]["ports"][1]["unit"], "V");
    assert_eq!(plant["blocks"][1]["ports"][1]["directInputs"], json!([]));
    for resistance in [40, 50] {
        p.document["components"][1]["rLoad"] = json!(resistance);
        reject(&p, "control.ccm");
    }
    p.document["components"][1]["rLoad"] = json!(12);
    p.document["components"][1]["method"] = json!({"kind":"tustin"});
    reject(&p, "control.parameter");
    p.document["components"][1]["method"] = json!({"kind":"zoh"});
    p.document["components"][1]["ports"] = json!([{"portId":"vout","unit":"1"}]);
    reject(&p, "control.port");
}

#[test]
fn uc04_clocks_and_rates() {
    let mut p = case("cross-rate.ddea");
    p.document["controlLinks"][0]["transfer"] = json!({"kind":"hold"});
    assert_eq!(plan(&p)["routes"][0]["transfer"]["kind"], "hold");
    p.document["components"][0]["clockId"] = json!("fast");
    p.document["components"][1]["clockId"] = json!("slow");
    reject(&p, "control.transfer");
    p.document["controlLinks"][0]["transfer"] =
        json!({"kind":"decimate","phase":19,"filter":"boxcar"});
    assert_eq!(plan(&p)["routes"][0]["transfer"]["phase"], 19);
    p.document["controlLinks"][0]["transfer"]["phase"] = json!(20);
    reject(&p, "control.transfer");
    p.document["clocks"][0]["phase"] = json!(-1);
    reject(&p, "control.clock");
}

#[test]
fn uc05_native_is_declarative_and_frozen_input_is_checked() {
    let (_, mut snapshot) = prepare_input(&case("native.ddea")).unwrap();
    let a = control_plan(&snapshot).unwrap();
    assert_eq!(a["requiresTrust"], true);
    assert_eq!(control_plan(&snapshot).unwrap(), a);
    snapshot["model"]["components"][0]["value"] = json!(7);
    let e = control_plan(&snapshot).unwrap_err();
    assert_eq!(
        e.downcast_ref::<Diagnostics>().unwrap().0[0].code,
        "snapshot.digest"
    );
}

#[test]
fn uc03_continuous_feedthrough_is_separate_from_input_binding() {
    let mut p = case("standalone.ddea");
    p.document["clocks"] = json!([]);
    for component in p.document["components"].as_array_mut().unwrap() {
        component["clockId"] = json!("continuous");
    }
    p.document["components"][1] = json!({
        "id":"gain","type":"StateSpace","clockId":"continuous",
        "A":[[-1]],"B":[1],"C":[1],"D":[[0]]
    });
    p.document["components"][2]["type"] = json!("Gain");
    p.document["components"][2]["gain"] = json!(1);
    let a = plan(&p);
    assert_eq!(a["tasks"][0]["clockId"], "continuous");
    assert_eq!(a["blocks"][1]["id"], "gain");
    assert_eq!(a["blocks"][1]["ports"][1]["directInputs"], json!([]));
    p.document["components"][1]["D"] = json!([[1]]);
    let b = plan(&p);
    assert_eq!(a["routes"], b["routes"]);
    assert_eq!(b["blocks"][1]["ports"][1]["directInputs"], json!(["in"]));
}

#[test]
fn uc04_malformed_declarations_are_diagnostics() {
    for (pointer, value, code) in [
        ("/components/0/clockId", Value::Null, "control.clock"),
        ("/controlLinks", json!(false), "control.schema"),
        ("/controlLinks/1", Value::Null, "connection.port"),
        (
            "/controlLinks/1/to/componentId",
            Value::Null,
            "control.schema",
        ),
        ("/controlLinks/1/to/portId", json!([]), "connection.port"),
    ] {
        let mut p = case("standalone.ddea");
        *p.document.pointer_mut(pointer).unwrap() = value;
        reject(&p, code);
    }
    let mut p = case("native.ddea");
    p.document["components"][1]["cblock"]["inputs"] = json!([null]);
    reject(&p, "control.port");
    let mut p = case("standalone.ddea");
    p.document["components"][2]
        .as_object_mut()
        .unwrap()
        .remove("clockId");
    reject(&p, "control.clock");
    for invalid in [
        Value::Null,
        json!({}),
        json!({"model":false,"resources":[]}),
    ] {
        assert!(control_plan(&invalid).unwrap_err().is::<Diagnostics>());
    }
}

#[test]
fn uc04_reference_cycle_and_template_origin() {
    let mut p = case("circuit-root.ddec");
    let mut template = case("controller.ddea");
    let folder = tempfile::tempdir().unwrap();
    p.source = folder.path().join("circuit-root.ddec");
    let file = folder.path().join("controller.ddea");
    let save =
        |p: &Project| std::fs::write(&file, serde_json::to_vec(&p.document).unwrap()).unwrap();
    template.document["instances"] = json!([{
        "instanceId":"again","targetProjectId":"uc03-controller",
        "relativePath":"controller.ddea","interfaceVersion":"1.0"
    }]);
    save(&template);
    reject(&p, "reference.cycle");
    template.document["instances"] = json!([]);
    template.document["controlLinks"][0]["to"]["portId"] = json!("removed");
    save(&template);
    let (_, s) = prepare_input(&p).unwrap();
    let error = control_plan(&s).unwrap_err();
    let report = ddea_project::control_inspection::failure(
        &error,
        "circuit-root.ddec",
        &s["model"],
        "inspection",
    );
    let d = &report["diagnostics"][0];
    assert_eq!(d["code"], "connection.port");
    assert_eq!(d["source"], "controller.ddea");
    assert_eq!(d["path"], json!(["ctrl"]));
    assert_eq!(d["pointer"], "/controlLinks/0/to/portId");
    assert_eq!(d["portId"], "removed");
    assert_eq!(d["componentId"], "reg");
}

#[test]
fn uc04_external_input_is_typed_and_has_one_writer() {
    let mut p = case("control-root.ddea");
    p.document["experiment"]["inputs"] = json!({"sense":{"initial":1}});
    reject(&p, "connection.drivers");
    p.document["instances"] = json!([]);
    p.document["connections"] = json!([]);
    p.document["ports"][0]["dtype"] = json!("uint8_t");
    p.document["components"][0]["ports"] = json!([{"portId":"in","dtype":"uint8_t"}]);
    let valid = plan(&p);
    p.document["experiment"]["inputs"]["sense"]["initial"] = json!(0);
    assert_ne!(valid["digest"], plan(&p)["digest"]);
    for bad in [json!(-1), json!(256), json!(0.1), json!(null)] {
        p.document["experiment"]["inputs"]["sense"]["initial"] = bad;
        reject(&p, "control.input");
    }
    p.document["ports"][0]["width"] = json!(100001);
    reject(&p, "control.limit");
}
