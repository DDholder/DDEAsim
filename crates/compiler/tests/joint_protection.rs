//! UC21 硬件比较器由电气截面触发。电路记录网格和定时器都不量化触发时刻。
use anyhow::Result;
use ddea_compiler::{CircuitRun, compile_static};
use ddea_project::{Project, prepare_input, read_project};
use serde_json::{Value, json};
use std::path::Path;

fn fixture(protection: Value) -> Result<Project> {
    let mut project = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/joint/m3.ddec"),
    )?;
    let exp = &mut project.document["experiment"];
    exp.as_object_mut().unwrap().remove("step");
    exp["endTime"] = json!(20e-6);
    exp["coupling"]["drivers"][0]["protection"] = protection;
    Ok(project)
}

fn capture(project: &Project) -> Result<Vec<Value>> {
    let (root, snapshot) = prepare_input(project)?;
    let (mut run, plan) = CircuitRun::start(&snapshot, &root)?;
    let mut events = Vec::new();
    for _ in 0..plan["samples"].as_u64().unwrap() {
        let frame = run.step()?;
        events.extend_from_slice(frame["events"].as_array().unwrap());
    }
    Ok(events)
}

fn time(event: &Value) -> f64 {
    event["eventTime"].as_f64().unwrap()
}

fn monitor() -> Value {
    json!({"kind":"current","component":"L1","sign":1,"direction":"rising",
        "threshold":0.25,"release":0.05,"latched":true})
}

#[test]
fn uc21_trip_cuts_the_active_pulse_before_root_and_fault() -> Result<()> {
    let mut project = fixture(monitor())?;
    let doc = &mut project.document;
    // 钳位输出以便由 L、导通电阻和实际输入电压独立复算首次触发时刻。
    for part in doc["components"].as_array_mut().unwrap() {
        if part["id"] == "L1" {
            part["initialCurrent"] = json!(0.);
        }
        if part["id"] == "C1" {
            *part = json!({"id":"clamp","type":"Voltage","p":"out","n":"0","value":12});
        }
    }
    doc["experiment"]["faults"] = json!([{"time":8e-6,"drive":"duty","active":true}]);
    let events = capture(&project)?;
    for channels in [
        json!([]),
        json!([r#"I["L1"]"#]),
        json!([r#"I["L1"]"#, r#"I["L1"]"#]),
    ] {
        project.document["experiment"]["measurementPlan"] =
            json!({"version":1,"channels":channels,"analysis":false});
        assert_eq!(capture(&project)?, events);
    }
    let trips = events
        .iter()
        .filter(|e| e["source"] == "protection.duty")
        .collect::<Vec<_>>();
    assert_eq!(trips.len(), 1);
    let trip = trips[0];
    assert_eq!(trip["kind"], "protection");
    assert_eq!(trip["unit"], "A");
    assert_eq!(trip["left"], 0);
    assert_eq!(trip["right"], 1);
    assert!(trip.get("tick").is_none());
    assert!(trip["timeTolerance"].as_f64().unwrap() <= 1e-12);
    assert!((trip["value"].as_f64().unwrap() - 0.25).abs() < 1e-9);
    let exact = -1e-4 / 0.01 * (-0.25_f64 * 0.01 / 12.).ln_1p();
    assert!((time(trip) - exact).abs() < 1e-10);
    let gates = events
        .iter()
        .filter(|e| e["source"] == "gate.duty")
        .collect::<Vec<_>>();
    assert_eq!(gates.len(), 2);
    assert_eq!(time(gates[0]), 0.);
    assert_eq!(gates[0]["right"], 1.);
    assert_eq!(time(gates[1]), time(trip));
    assert_eq!(gates[1]["right"], 0.);
    let root = events
        .iter()
        .find(|e| e["kind"] == "root" && e["source"] == "D1")
        .unwrap();
    let fault = events.iter().find(|e| e["source"] == "fault.duty").unwrap();
    assert!(time(trip) < time(root) && time(root) < time(fault));
    assert_eq!(time(fault), 8e-6);
    Ok(())
}

#[test]
fn uc21_hysteresis_and_release_across_instantaneous_source_changes() -> Result<()> {
    let mut project = fixture(
        json!({"kind":"voltage","p":"sense","n":"0","direction":"rising",
        "threshold":1.,"release":0.5,"latched":false}),
    )?;
    let doc = &mut project.document;
    doc["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"Voltage","id":"test","p":"sense","n":"0","value":0.}));
    doc["experiment"]["sources"] = json!([
        {"time":10e-6,"component":"test","value":1.1},
        {"time":11e-6,"component":"test","value":0.8},
        {"time":12e-6,"component":"test","value":0.4},
        {"time":14.17e-6,"component":"test","value":1.1},
        {"time":16e-6,"component":"test","value":0.25}
    ]);
    let events = capture(&project)?;
    let trips: Vec<_> = events
        .iter()
        .filter(|e| e["source"] == "protection.duty")
        .collect();
    assert_eq!(trips.len(), 4);
    for (i, t) in [10e-6, 12e-6, 14.17e-6, 16e-6].iter().enumerate() {
        let e = trips[i];
        assert!((time(e) - t).abs() < 1e-16);
        assert_eq!(e["unit"], "V");
        assert_eq!(e["right"], u8::from(i % 2 == 0));
        assert_eq!(e["threshold"], if i % 2 == 0 { 1. } else { 0.5 });
    }
    assert!(!events.iter().any(|e| e["source"] == "gate.duty"
        && e["right"] == 1.
        && time(e) >= 10e-6
        && time(e) < 12e-6));
    Ok(())
}

#[test]
fn uc21_initial_overcurrent_and_simultaneous_fault_never_emit_a_spurious_high() -> Result<()> {
    let over = fixture(
        json!({"kind":"current","component":"load","sign":-1,"direction":"falling",
        "threshold":-0.8,"release":-0.5,"latched":true}),
    )?;
    let events = capture(&over)?;
    let trip = events
        .iter()
        .find(|e| e["source"] == "protection.duty")
        .unwrap();
    assert_eq!(time(trip), 0.);
    assert_eq!(trip["value"], -1.);
    assert!(!events.iter().any(|e| e["source"] == "gate.duty"));

    let mut fault = fixture(monitor())?;
    let exp = &mut fault.document["experiment"];
    exp["coupling"]["drivers"][0]["protection"]["threshold"] = json!(10.);
    exp["faults"] = json!([{"time":10e-6,"drive":"duty","active":true}]);
    let events = capture(&fault)?;
    assert!(events.iter().any(|e| e["source"] == "fault.duty"));
    assert!(
        events
            .iter()
            .any(|e| e["source"] == "gate.duty" && e["right"] == 1.)
    );
    assert!(
        !events
            .iter()
            .any(|e| e["source"] == "gate.duty" && time(e) >= 10e-6 && e["right"] == 1.)
    );
    Ok(())
}

#[test]
fn uc21_rejects_unsupported_monitors_before_launch() -> Result<()> {
    for (field, value) in [
        ("component", json!("C1")),
        ("sign", json!(0)),
        ("release", json!(0.25)),
        ("direction", json!("both")),
        ("latched", json!(1)),
    ] {
        let mut p = monitor();
        p[field] = value;
        let (_, snapshot) = prepare_input(&fixture(p)?)?;
        assert!(
            compile_static(&snapshot).is_err(),
            "错误接受了保护参数 {field}"
        );
    }
    Ok(())
}
