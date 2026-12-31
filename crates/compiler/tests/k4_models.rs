//! 校验实际数值装配、预检清单和有效参数的优先级。
use anyhow::Result;
use ddea_compiler::{CircuitRun, preflight};
use ddea_project::{Project, circuit_plan, prepare_input};
use serde_json::{Value, json};

fn fixture(part: Value, supply: f64, gate: f64) -> Project {
    Project {
        source: "model.ddec".into(),
        document: json!({"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit",
        "projectId":"temperature","ports":[],"components":[part,
            {"type":"Voltage","id":"Vin","p":"v","n":"0","value":supply},
            {"type":"Voltage","id":"Gate","p":"g","n":"0","value":gate},
            {"type":"R","id":"R","p":"v","n":"a","value":2}],
        "experiment":{"wiringVersion":2,"workload":{"kind":"circuit-l1"},"seed":1,
            "toolchain":"DDEAsim","endTime":2e-6,"samplePeriod":1e-6,"maxStep":1e-6}}),
    }
}

fn device(kind: &str) -> Value {
    let mut p = json!({"id":"Q","type":kind,"p":"a","n":"0","modelLevel":"engineering"});
    if kind != "Diode" {
        p["gate"] = json!("g");
    }
    p
}

fn run(project: &Project, expected: f64) -> Result<Value> {
    let (root, snapshot) = prepare_input(project)?;
    let report = preflight(&snapshot, &root)?;
    let (mut run, actual) = CircuitRun::start(&snapshot, &root)?;
    assert_eq!(report, actual);
    assert_eq!(report["planDigest"], circuit_plan(&snapshot)?["planDigest"]);
    let channel = report["channels"]
        .as_array()
        .unwrap()
        .iter()
        .position(|v| v["id"] == r#"I["Q"]"#)
        .unwrap();
    for _ in 0..3 {
        let current = run.step()?["values"][channel].as_f64().unwrap();
        assert!(
            (current - expected).abs() < 1e-12,
            "实测 {current} A，预期 {expected} A"
        );
    }
    Ok(report)
}
fn entry(report: &Value) -> &Value {
    report["modelAudit"]["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == "Q")
        .unwrap()
}

#[test]
fn knots_and_interpolated_coefficients_drive_the_physical_branch() -> Result<()> {
    for kind in ["Switch", "MOSFET", "Mosfet", "IGBT", "Diode"] {
        let mut q = device(kind);
        q["onResistance"] = json!(4.);
        q["temperatureCurve"] = json!([
          {"temperatureC":-25,"onResistance":0.125},
          {"temperatureC":25,"onResistance":0.25},
          {"temperatureC":125,"onResistance":0.75}]);
        if kind == "IGBT" {
            q["saturationVoltage"] = json!(1.);
        }
        if kind == "Diode" {
            q["forwardVoltage"] = json!(1.);
        }
        let v = if matches!(kind, "IGBT" | "Diode") {
            11.
        } else {
            12.
        };
        for (t, r) in [
            (-25, 0.125),
            (0, 0.1875),
            (25, 0.25),
            (75, 0.5),
            (125, 0.75),
        ] {
            q["temperatureC"] = json!(t);
            let project = fixture(q.clone(), 12., 10.);
            let report = run(&project, v / (2. + r))?;
            assert_eq!(project.document["components"][0]["onResistance"], 4.);
            let row = entry(&report)["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["name"] == "导通电阻")
                .unwrap();
            assert_eq!(row["value"], r);
            assert!(row["source"].as_str().unwrap().contains("温度表"));
        }
    }
    Ok(())
}

#[test]
fn reverse_channel_body_diode_and_leakage_are_separate() -> Result<()> {
    let mut q = device("MOSFET");
    q["onResistance"] = json!(0.25);
    q["temperatureC"] = json!(50);
    q["temperatureCurve"] = json!([
      {"temperatureC":0,"bodyResistance":0.25,"forwardVoltage":0.5,"offConductance":0.},
      {"temperatureC":100,"bodyResistance":0.75,"forwardVoltage":1.5,"offConductance":0.002}]);
    let a = run(&fixture(q.clone(), -12., 0.), -11. / 2.5)?;
    run(&fixture(q.clone(), -12., 10.), -12. / 2.25)?;
    run(&fixture(q.clone(), 12., 0.), 12. / 1002.)?;
    q.as_object_mut().unwrap().remove("temperatureC");
    q.as_object_mut().unwrap().remove("temperatureCurve");
    let ideal_body = run(&fixture(q, -12., 0.), -6.)?;
    assert_eq!(
        a["budget"]["rows"].as_u64().unwrap(),
        ideal_body["budget"]["rows"].as_u64().unwrap() + 2
    );
    Ok(())
}

#[test]
fn invalid_curves_do_not_silently_use_constants() {
    let point = json!({"temperatureC":25,"onResistance":0.1});
    for curve in [
        json!([point]),
        json!([point, point]),
        json!([point,{"temperatureC":24,"onResistance":0.2}]),
        json!([point,{"temperatureC":45,"offConductance":0.2}]),
        json!([point,{"temperatureC":45,"onResistance":-1}]),
        json!([point,{"temperatureC":45,"onResistance":0.2,"drive":1}]),
        json!([{"temperatureC":-280,"onResistance":1},point]),
        json!([{"temperatureC":30,"onResistance":1},{"temperatureC":40,"onResistance":2}]),
        json!([{"temperatureC":0},{"temperatureC":30}]),
        json!(null),
    ] {
        let mut q = device("Switch");
        q["temperatureC"] = json!(25);
        q["temperatureCurve"] = curve;
        q["onResistance"] = json!(1.);
        let project = fixture(q, 12., 10.);
        let error = prepare_input(&project)
            .and_then(|(_, s)| circuit_plan(&s))
            .unwrap_err();
        assert!(error.to_string().contains("温度"), "{error}");
    }
}

#[test]
fn verified_card_is_not_a_generic_igbt_curve() -> Result<()> {
    let temp = tempfile::tempdir()?;
    std::fs::write(
        temp.path().join("card.json"),
        r#"{"switch":{"onResistance":0.5,"offConductance":0},"diode":{"forwardVoltage":0.5,"onResistance":0.1}}"#,
    )?;
    for (ty, expected) in [("IGBT", 6.), ("MOSFET", 12. / 2.5)] {
        let mut project = fixture(
            json!({"type":ty,"id":"Q","p":"a","n":"0","gate":"g","model":"card.json"}),
            12.,
            10.,
        );
        project.source = temp.path().join("case.ddec");
        project.document["resources"] = json!([{"relativePath":"card.json"}]);
        let report = run(&project, expected)?;
        let q = entry(&report);
        if ty == "IGBT" {
            assert!(q["limitations"].to_string().contains("仅核验引用"));
            assert!(!q["parameters"].to_string().contains("card.json"));
        } else {
            assert!(q["parameters"].to_string().contains("card.json"));
            project.document["components"][0]["modelLevel"] = json!("engineering");
            assert!(
                prepare_input(&project)
                    .and_then(|(_, s)| circuit_plan(&s))
                    .is_err()
            );
        }
    }
    Ok(())
}
