//! 通用电路小信号注入的解析参考与失效诊断。
use anyhow::Result;
use ddea_compiler::{
    preflight,
    small_signal::{run, run_cancellable},
};
use ddea_project::{Project, prepare_input};
use serde_json::{Value, json};
use std::{f64::consts::TAU, path::PathBuf, sync::atomic::AtomicBool};

fn document(parts: Value) -> Value {
    json!({"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit","projectId":"k5","ports":[],
        "components":parts,"experiment":{"wiringVersion":2,"workload":{"kind":"circuit-l1"},"seed":1,
            "toolchain":"DDEAsim","endTime":3e-5,"samplePeriod":1e-6,"maxStep":1e-6}})
}

fn freeze(document: Value) -> Result<(PathBuf, Value)> {
    prepare_input(&Project {
        source: "sweep.ddec".into(),
        document,
    })
}

fn settings() -> Value {
    json!({"sourceId":"Vin","outputId":r#"V["out","0"]"#,
        "frequenciesHz":[1000.,5000.,12000.],"amplitude":0.01})
}

fn rc() -> Value {
    document(json!([
        {"type":"Voltage","id":"Vin","p":"in","n":"0","value":12.},
        {"type":"R","id":"R1","p":"in","n":"out","value":100.},
        {"type":"C","id":"C1","p":"out","n":"0","value":1e-6}
    ]))
}

fn check(point: &Value, re: f64, im: f64, tolerance: f64) {
    assert_eq!(point["valid"], true, "{point}");
    let expected = re.hypot(im);
    let error = (point["re"].as_f64().unwrap() - re).hypot(point["im"].as_f64().unwrap() - im);
    assert!(error / expected < tolerance, "{point}，期望 {re} + {im}j");
    assert!((point["gainDb"].as_f64().unwrap() - 20. * expected.log10()).abs() < 10. * tolerance);
    let phase = point["phaseDeg"].as_f64().unwrap() - im.atan2(re).to_degrees();
    assert!(phase.to_radians().sin().abs() < tolerance);
}

#[test]
fn rc_gain_phase_bias_and_digests() -> Result<()> {
    let mut doc = rc();
    doc["experiment"]["initialization"] = json!("dc");
    let (root, snapshot) = freeze(doc)?;
    let frozen = snapshot.clone();
    let plan = preflight(&snapshot, &root)?;
    let mut spec = settings();
    spec["bias"] = json!(2.);
    spec["warmupCycles"] = json!(12);
    let result = run(&snapshot, &root, &spec)?;
    assert_eq!(result["bias"], 2.);
    assert_eq!(result["inputUnit"], "V");
    assert_eq!(result["outputUnit"], "V");
    assert_eq!(result["modelDigest"], plan["modelDigest"]);
    assert_eq!(result["planDigest"], plan["planDigest"]);
    assert_eq!(result["points"].as_array().unwrap().len(), 3);
    assert_eq!(frozen, snapshot);
    for p in result["points"].as_array().unwrap() {
        let x = TAU * p["frequencyHz"].as_f64().unwrap() * 1e-4;
        check(p, 1. / (1. + x * x), -x / (1. + x * x), 2e-3);
        assert!(p["relativeMismatch"].as_f64().unwrap() < 1e-9);
        assert!(p["steps"].as_u64().unwrap() > 0);
    }
    Ok(())
}

#[test]
fn rlc_series_resonance() -> Result<()> {
    let (root, snapshot) = freeze(document(json!([
        {"type":"Voltage","id":"Vin","p":"in","n":"0","value":0.},
        {"type":"R","id":"R1","p":"in","n":"a","value":10.},
        {"type":"L","id":"L1","p":"a","n":"out","value":1e-4},
        {"type":"C","id":"C1","p":"out","n":"0","value":1e-6}
    ])))?;
    let mut spec = settings();
    spec["frequenciesHz"] = json!([1e5 / TAU]);
    let result = run(&snapshot, &root, &spec)?;
    check(&result["points"][0], 0., -1., 1e-3);
    Ok(())
}

#[test]
fn current_source_and_current_observation_respect_orientation() -> Result<()> {
    let (root, snapshot) = freeze(document(json!([
        {"type":"Current","id":"Vin","p":"out","n":"0","value":1.},
        {"type":"R","id":"R1","p":"out","n":"0","value":10.}
    ])))?;
    let mut spec = settings();
    spec["frequenciesHz"] = json!([1e4]);
    let result = run(&snapshot, &root, &spec)?;
    assert_eq!(result["inputUnit"], "A");
    check(&result["points"][0], -10., 0., 1e-10);
    spec["outputId"] = json!(r#"I["R1"]"#);
    let result = run(&snapshot, &root, &spec)?;
    assert_eq!(result["outputUnit"], "A");
    check(&result["points"][0], -1., 0., 1e-10);
    Ok(())
}

#[test]
fn rejects_invalid_parameters_and_cancellation() -> Result<()> {
    let (root, snapshot) = freeze(rc())?;
    for (key, bad) in [
        ("sourceId", json!("R1")),
        ("outputId", json!("wrong")),
        ("frequenciesHz", json!([1e-8])),
        ("frequenciesHz", json!([100., 100.])),
        ("amplitude", json!(1e-20)),
        ("warmupCycles", json!(0)),
        ("measureCycles", json!(1)),
        ("samplesPerCycle", json!(15)),
        ("linearityTolerance", json!(1.)),
        ("typo", json!(5)),
    ] {
        let mut spec = settings();
        spec[key] = bad;
        assert!(run(&snapshot, &root, &spec).is_err(), "{key}");
    }
    let cancelled = AtomicBool::new(true);
    let error = run_cancellable(&snapshot, &root, &settings(), &cancelled).unwrap_err();
    assert!(error.to_string().contains("取消"));
    Ok(())
}

#[test]
fn nonlinear_gate_transition_and_quiescent_no_response_are_invalid() -> Result<()> {
    let (root, snapshot) = freeze(document(json!([
        {"type":"Voltage","id":"Vin","p":"g","n":"0","value":5.},
        {"type":"Voltage","id":"bus","p":"v","n":"0","value":12.},
        {"type":"R","id":"R1","p":"v","n":"out","value":10.},
        {"type":"IGBT","id":"q","p":"out","n":"0","gate":"g"}
    ])))?;
    let mut spec = settings();
    spec["frequenciesHz"] = json!([1e4]);
    spec["bias"] = json!(4.993);
    let result = run(&snapshot, &root, &spec)?;
    let point = &result["points"][0];
    assert_eq!(point["valid"], false, "{point}");
    assert_eq!(point["modeChanged"], true, "{point}");
    assert!(point["gainDb"].is_null() && point["phaseDeg"].is_null());
    spec["bias"] = json!(1.);
    let result = run(&snapshot, &root, &spec)?;
    let point = &result["points"][0];
    assert_eq!(point["valid"], false, "{point}");
    assert_eq!(point["modeChanged"], false, "{point}");
    assert!(point["diagnostics"][0].as_str().unwrap().contains("基波"));
    Ok(())
}

#[test]
fn sampled_limit_detects_clipping_without_changing_control_clock() -> Result<()> {
    let mut doc = document(json!([
        {"type":"Voltage","id":"Vin","p":"in","n":"0","value":0.1},
        {"type":"Voltage","id":"actuator","p":"out","n":"0","signalControl":"cmd"},
        {"type":"R","id":"R1","p":"out","n":"0","value":10.}
    ]));
    doc["experiment"]["controls"] = json!([
        {"type":"Limit","id":"cmd","inputs":[r#"V["in","0"]"#],"min":0.,"max":1.}
    ]);
    let (root, snapshot) = freeze(doc)?;
    let mut spec = settings();
    spec["frequenciesHz"] = json!([1e4]);
    spec["samplesPerCycle"] = json!(200);
    let result = run(&snapshot, &root, &spec)?;
    let angle = TAU / 200.;
    check(
        &result["points"][0],
        (1. + angle.cos()) * 0.5,
        -angle.sin() * 0.5,
        1e-9,
    );
    spec["bias"] = json!(0.994);
    spec["samplesPerCycle"] = json!(16);
    let result = run(&snapshot, &root, &spec)?;
    let point = &result["points"][0];
    assert_eq!(point["samplesPerCycle"], 100);
    assert_eq!(point["valid"], false, "{point}");
    assert_eq!(point["limited"], true, "{point}");
    assert!(point["relativeMismatch"].as_f64().unwrap() > 0.02);
    spec["sourceId"] = json!("actuator");
    assert!(run(&snapshot, &root, &spec).is_err());
    Ok(())
}

#[test]
fn pwm_carrier_is_removed_by_the_unperturbed_trace() -> Result<()> {
    let mut doc = document(json!([
        {"type":"Voltage","id":"Vin","p":"in","n":"0","value":12.},
        {"type":"R","id":"R1","p":"in","n":"out","value":10.},
        {"type":"IGBT","id":"q","p":"out","n":"0","gate":"g"},
        {"type":"Voltage","id":"pwm","p":"g","n":"0","pwmDrive":"pwm","value":15.,"lowVoltage":0.}
    ]));
    doc["experiment"]["controls"] = json!([{"type":"Constant","id":"command","value":0.5}]);
    doc["experiment"]["drives"] = json!([{"id":"pwm","frequency":1e5,"control":"command"}]);
    let (root, snapshot) = freeze(doc)?;
    let mut spec = settings();
    spec["frequenciesHz"] = json!([1e4]);
    let result = run(&snapshot, &root, &spec)?;
    check(&result["points"][0], 0.5, 0., 1e-8);
    assert_eq!(result["points"][0]["samplesPerCycle"], 160);
    spec["sourceId"] = json!("pwm");
    assert!(run(&snapshot, &root, &spec).is_err());
    Ok(())
}

#[test]
fn insufficient_warmup_cannot_publish_a_gain() -> Result<()> {
    let (root, snapshot) = freeze(rc())?;
    let mut spec = settings();
    spec["frequenciesHz"] = json!([12000.]);
    spec["warmupCycles"] = json!(1);
    let result = run(&snapshot, &root, &spec)?;
    let point = &result["points"][0];
    assert_eq!(point["valid"], false, "{point}");
    assert!(point["settlingError"].as_f64().unwrap() > 0.02);
    Ok(())
}
