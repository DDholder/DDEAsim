use serde_json::{Value, json};
use std::{fs, process::Command};

const DESIGN: &str = include_str!("../../../tests/control/c3/buck.json");

fn tune(input: &Value, expected: i32) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("整定.json");
    fs::write(&file, input.to_string()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ddea"))
        .arg("tune")
        .arg(file)
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(expected), "{value}");
    assert_eq!(value["ok"], expected == 0);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    value
}

#[test]
fn prewarp_and_pwm_replay_share_the_analyzed_design() {
    let design: Value = serde_json::from_str(DESIGN).unwrap();
    let result = tune(&design, 0);
    assert_eq!(result, tune(&design, 0));
    assert_eq!(result["design"], design);
    assert_eq!(result["operating_point"]["voltage_v"], 12.);
    assert_eq!(result["operating_point"]["current_a"], 1.);
    let pid = &result["controller"];
    for field in ["gain_db", "phase_deg"] {
        let a = pid["continuous_bode"][3][field].as_f64().unwrap();
        let b = pid["sampled_bode"][3][field].as_f64().unwrap();
        assert!((a - b).abs() < 1e-9);
    }
    let trace = result["trace"].as_array().unwrap();
    assert_eq!(trace.len(), 100);
    assert_eq!(trace[0]["active"], 50);
    assert_ne!(trace[0]["shadow"], trace[0]["active"]);
    assert!(trace[1]["voltage_v"].as_f64().unwrap() > 12.);
    for pair in trace.windows(2) {
        assert_eq!(pair[0]["shadow"], pair[1]["active"]);
    }
}

#[test]
fn zoh_pi_marks_limited_samples_outside_the_linearization() {
    let mut input: Value = serde_json::from_str(DESIGN).unwrap();
    input["method"] = json!("zoh");
    input["prewarp_rad_s"] = Value::Null;
    input["derivative"] = Value::Null;
    input["reference_step_v"] = json!(50.0);
    input["periods"] = json!(1);
    let result = tune(&input, 0);
    let first = &result["trace"][0];
    assert_eq!(first["duty"], 0.95);
    assert_eq!(first["integrator_frozen"], true);
    assert_eq!(first["linearization_valid"], false);
}

#[test]
fn reject_invalid_designs_without_publishing_partial_results() {
    for (key, value) in [
        ("method", json!("zoh")),
        ("load_ohm", json!(1200)),
        ("omega_rad_s", json!([400000.])),
        ("periods", json!(5000)),
        ("typo", json!(0)),
    ] {
        let mut input: Value = serde_json::from_str(DESIGN).unwrap();
        input[key] = value;
        let reply = tune(&input, 2);
        assert_eq!(reply["diagnostics"][0]["code"], "control.design");
        assert!(reply.get("trace").is_none());
    }
}
