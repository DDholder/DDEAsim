use serde_json::{Value, json};
use std::{fs, process::Command};

const PFC: &str = include_str!("../../../tests/control/c4/pfc.json");
const SWEEP: &str = include_str!("../../../tests/control/c4/sweep.json");

fn run(command: &str, design: &Value, status: i32) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("控制验证.json");
    let original = design.to_string();
    fs::write(&path, &original).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ddea"))
        .arg(command)
        .arg(&path)
        .output()
        .unwrap();
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(status), "{reply}");
    assert_eq!(reply["ok"], status == 0);
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    if status != 0 {
        assert_eq!(reply["diagnostics"][0]["code"], "control.design");
        for key in ["trace", "trials", "injected", "comparison"] {
            assert!(reply.get(key).is_none());
        }
    }
    reply
}

#[test]
fn deterministic_replay_distinguishes_sample_index_from_absolute_gate_time() {
    let mut design: Value = serde_json::from_str(PFC).unwrap();
    design["periods"] = json!(4);
    design["fault"] = json!([1, 3]);
    let report = run("pfc", &design, 0);
    assert_eq!(report, run("pfc", &design, 0));
    assert_eq!(report["first_tick"], 10000);
    assert_eq!(report["blocked_periods"], 2);
    assert_eq!(
        report["trace"][1]["gates"]["segments"][0]["start_ns"],
        200_020_000
    );
    assert_eq!(report["trace"][3]["gates"]["fault_cleared"], true);
}

#[test]
fn injection_export_round_trips_and_import_never_claims_hardware_validation() {
    let r = run("sweep", &serde_json::from_str(SWEEP).unwrap(), 0);
    assert_eq!(r["hardware_status"], "pending");
    let mut input = json!({"format":"ddea.response/1", "software":r["injected"]["original"]});
    let imported = run("sweep", &input, 0);
    assert_eq!(imported["software"], r["injected"]);
    assert_eq!(imported["hardware_status"], "pending");
    // Synthetic instrument-format rows exercise the importer, not a bench result.
    input["hardware"] = json!({
        "source":"hardware", "source_id":"test-only simulated instrument",
        "operating_point":input["software"]["operating_point"],
        "injection":"loop.input", "response":"loop.return", "quantity":"negated_loop_gain",
        "frequency_unit":"Hz", "gain_unit":"linear", "phase_unit":"rad",
        "points":[{"frequency":1000./std::f64::consts::TAU, "gain":std::f64::consts::SQRT_2,
            "phase":3.*std::f64::consts::FRAC_PI_4}, {"frequency":200., "gap":"no record"}]
    });
    let compared = run("sweep", &input, 0);
    assert_eq!(compared["hardware_status"], "imported");
    let rows = &compared["comparison"]["differences"];
    for key in ["gain_db", "phase_deg"] {
        assert!(rows[0]["delta"][key].as_f64().unwrap().abs() < 1e-4);
    }
    assert!(rows[1]["delta"].is_null());
    input["hardware"]["source"] = json!("software");
    run("sweep", &input, 2);
    input["hardware"]["source"] = json!("hardware");
    input["hardware"]["operating_point"] = json!("different bias");
    run("sweep", &input, 2);
}

#[test]
fn reject_invalid_inputs_without_partial_output() {
    for (command, fixture, key, value) in [
        ("pfc", PFC, "periods", json!(10001)),
        ("pfc", PFC, "line_dropout", json!([12, 11])),
        ("pfc", PFC, "bus_v", json!(100.)),
        ("pfc", PFC, "typo", json!(true)),
        ("sweep", SWEEP, "omega_rad_s", json!([200, 100])),
        ("sweep", SWEEP, "amplitude", json!(0)),
        ("sweep", SWEEP, "hardware", json!({})),
    ] {
        let mut design: Value = serde_json::from_str(fixture).unwrap();
        design[key] = value;
        run(command, &design, 2);
    }
}
