//! 校验信号接线任务的时间、来源及同拍状态提交。
use anyhow::Result;
use ddea_compiler::{CircuitRun, preflight};
use ddea_project::{Project, prepare_input};
use serde_json::{Value, json};

fn run(exp: Value, parts: Value) -> Result<(Value, Vec<Value>)> {
    let mut experiment = json!({"wiringVersion":2, "workload":{"kind":"circuit-l1"},
        "seed":1,"toolchain":"DDEAsim","endTime":12e-6,"samplePeriod":1e-6,"maxStep":1e-6});
    experiment
        .as_object_mut()
        .unwrap()
        .extend(exp.as_object().unwrap().clone());
    let document = json!({"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit",
        "projectId":"signals","ports":[],"components":parts,"experiment":experiment});
    let (root, snapshot) = prepare_input(&Project {
        source: "signals.ddec".into(),
        document,
    })?;
    let preview = preflight(&snapshot, &root)?;
    let (mut job, plan) = CircuitRun::start(&snapshot, &root)?;
    assert_eq!(plan, preview);
    let frames = (0..plan["samples"].as_u64().unwrap())
        .map(|_| job.step())
        .collect::<Result<Vec<_>>>()?;
    Ok((plan, frames))
}

fn signal(plan: &Value, frame: &Value, id: &str) -> f64 {
    let pos = plan["channels"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("通道 {id} 丢失。"));
    frame["values"][pos].as_f64().unwrap()
}

#[test]
fn adc_interrupt_and_pwm_keep_separate_appointments() -> Result<()> {
    let parts = json!([
        {"id":"source","type":"Voltage","p":"v","n":"0","value":0.6},
        {"id":"load","type":"R","p":"v","n":"0","value":10.},
        {"id":"out","type":"Voltage","p":"g","n":"0","pwmDrive":"out","value":15.},
        {"id":"sink","type":"R","p":"g","n":"0","value":10.}
    ]);
    let mut exp = json!({"controls":[
        {"id":"adc","type":"ADC","inputs":[r#"V["v","0"]"#],"period":1e-5,"phase":0.,"window":1e-7,"latency":2e-7,
            "bits":8,"min":0.,"max":1.},
        {"id":"irq","type":"ISR","inputs":["adc"],"period":1e-5,"phase":3e-7,"latency":8e-7}
    ],"drives":[{"id":"out","frequency":100000,"tickPeriod":1e-7,"control":"irq"}],
    "measurementPlan":{"version":1,"analysis":false,"channels":[r#"Y["irq"]"#,r#"Y["out"]"#,r#"D["out"]"#]}});
    for interval in [1e-6, 2e-6] {
        exp["samplePeriod"] = json!(interval);
        let (plan, frames) = run(exp.clone(), parts.clone())?;
        assert_eq!(plan["channels"].as_array().unwrap().len(), 3);
        let events = frames
            .iter()
            .flat_map(|f| f["events"].as_array().unwrap())
            .collect::<Vec<_>>();
        for (source, at) in [
            ("adc.latch", 1e-7),
            ("adc.ready", 3e-7),
            ("isr.write", 1.1e-6),
            ("pwm.load", 1e-5),
        ] {
            assert_eq!(
                events
                    .iter()
                    .filter(|e| e["source"] == source
                        && (e["eventTime"].as_f64().unwrap() - at).abs() < 1e-15)
                    .count(),
                1,
                "缺少或重复的事件 {source}，时刻 {at}。"
            );
        }
        for frame in frames {
            let time = frame["time"].as_f64().unwrap();
            let command = if time > 1.1e-6 { 0.6 } else { 0. };
            let duty = if time > 9.9e-6 { 0.6 } else { 0. };
            for id in [r#"Y["irq"]"#, r#"Y["out"]"#] {
                assert!((signal(&plan, &frame, id) - command).abs() < 1e-12);
            }
            assert!((signal(&plan, &frame, r#"D["out"]"#) - duty).abs() < 1e-12);
        }
    }
    Ok(())
}

#[test]
fn comparison_disables_source_between_carrier_edges() -> Result<()> {
    let parts = json!([
        {"id":"command","type":"Voltage","p":"c","n":"0","signalControl":"step"},
        {"id":"probe","type":"Ammeter","p":"c","n":"a"},
        {"id":"r","type":"R","p":"a","n":"0","value":1.},
        {"id":"out","type":"Voltage","p":"g","n":"0","pwmDrive":"out","value":15.},
        {"id":"sink","type":"R","p":"g","n":"0","value":10.}
    ]);
    let exp = json!({"controls":[
        {"id":"step","type":"Source","source":{"id":"step","type":"Step","initialValue":1.,"finalValue":3.,"stepTime":1.5e-6}},
        {"id":"threshold","type":"Constant","value":2.},
        {"id":"enable","type":"Comparator","inputs":["threshold",r#"I["probe"]"#],"period":1e-6},
        {"id":"duty","type":"Constant","value":0.75}
    ],"drives":[{"id":"out","frequency":100000,"control":"duty","enable":"enable"}]});
    let (plan, frames) = run(exp, parts)?;
    for (i, frame) in frames.iter().enumerate() {
        let enabled = if i < 2 { 1. } else { 0. };
        assert_eq!(signal(&plan, frame, r#"Y["enable"]"#), enabled);
        assert_eq!(signal(&plan, frame, r#"G["out"]"#), enabled);
        assert_eq!(signal(&plan, frame, r#"D["out"]"#), 0.75);
        assert_eq!(signal(&plan, frame, r#"V["g","0"]"#), 15. * enabled);
    }
    Ok(())
}

#[test]
fn source_math_seeds_load_and_integrates_fractional_last_interval() -> Result<()> {
    let parts = json!([
        {"id":"U","type":"Voltage","p":"v","n":"0","value":12.},
        {"id":"R","type":"VariableResistor","p":"v","n":"0","signalControl":"sum"}
    ]);
    let exp = json!({"controls":[
        {"id":"step","type":"Source","source":{"id":"step","type":"Step","initialValue":6.,"finalValue":3.,"stepTime":3.5e-6}},
        {"id":"base","type":"Constant","value":3.},
        {"id":"sum","type":"Sum","inputs":["step","base"],"weights":[2.,-1.],"bias":3.,"period":2e-6},
        {"id":"energy","type":"Integrator","inputs":["step"],"gain":-1.}
    ],"measurementPlan":{"version":1,"analysis":false,"channels":[r#"I["R"]"#,r#"Y["energy"]"#]}});
    let (plan, frames) = run(exp, parts)?;
    for (i, frame) in frames.iter().enumerate() {
        let t = frame["time"].as_f64().unwrap();
        let energy = -(6. * t.min(3.5e-6) + 3. * (t - 3.5e-6).max(0.));
        assert!((signal(&plan, frame, r#"Y["energy"]"#) - energy).abs() < 1e-14);
        let expected = if i < 4 { 1. } else { 2. };
        assert!((signal(&plan, frame, r#"I["R"]"#) - expected).abs() < 1e-12);
    }
    Ok(())
}

#[test]
fn feedback_only_measurements_do_not_leak_into_scope_records() -> Result<()> {
    let parts = json!([
        {"id":"U","type":"Voltage","p":"v","n":"0","value":12.},
        {"id":"A","type":"Ammeter","p":"v","n":"a"},
        {"id":"R","type":"R","p":"a","n":"0","value":12.},
        {"id":"out","type":"Voltage","p":"g","n":"0","pwmDrive":"out","value":15.},
        {"id":"sink","type":"R","p":"g","n":"0","value":10.}
    ]);
    let exp = json!({"controls":[
        {"id":"watts","type":"Gain","gain":1.,"inputs":[r#"W["A",1,"a","0"]"#],"period":1e-6},
        {"id":"joules","type":"Gain","gain":1.,"inputs":[r#"J["A",-1,"a","0"]"#],"period":1e-6},
        {"id":"gate","type":"ZOH","inputs":[r#"G["out"]"#],"period":1e-6},
        {"id":"duty","type":"ZOH","inputs":[r#"D["out"]"#],"period":1e-6},
        {"id":"command","type":"Constant","value":0.5}
    ],"drives":[{"id":"out","frequency":100000,"control":"command"}],
    "measurementPlan":{"version":1,"analysis":false,"channels":[r#"Y["watts"]"#,r#"Y["joules"]"#,r#"Y["gate"]"#,r#"Y["duty"]"#]}});
    let (plan, frames) = run(exp, parts)?;
    assert_eq!(plan["channels"].as_array().unwrap().len(), 4);
    let sample = &frames[2];
    for (name, expected) in [
        ("watts", 12.),
        ("joules", -24e-6),
        ("gate", 1.),
        ("duty", 0.5),
    ] {
        let actual = signal(&plan, sample, &format!("Y{}", json!([name])));
        assert!(
            (actual - expected).abs() < 1e-12,
            "{name} 应为 {expected}，实测 {actual}"
        );
    }
    Ok(())
}

#[test]
fn weighted_feedback_and_pi_integrate_once_per_declared_sample() -> Result<()> {
    let exp = json!({"controls":[
        {"id":"reference","type":"Constant","value":5.},
        {"id":"error","type":"Sum","inputs":["reference",r#"V["a","0"]"#],"weights":[1.,-1.],"period":2e-6},
        {"id":"pi","type":"PI","inputs":["error"],"kp":0.1,"ki":10000.,"period":2e-6}
    ],"measurementPlan":{"version":1,"analysis":false,"channels":[r#"Y["pi"]"#]}});
    let (plan, frames) = run(
        exp,
        json!([
            {"id":"U","type":"Voltage","p":"a","n":"0","value":4.},
            {"id":"R","type":"R","p":"a","n":"0","value":1.}
        ]),
    )?;
    for (i, frame) in frames.iter().enumerate() {
        let accepted = 1 + i.min(11) / 2;
        let expected = 0.1 + 0.02 * accepted as f64;
        let actual = signal(&plan, frame, r#"Y["pi"]"#);
        assert!(
            (actual - expected).abs() < 1e-12,
            "第 {i} 帧应为 {expected}，实测 {actual}"
        );
    }
    Ok(())
}

#[test]
fn continuous_sources_follow_observer_time_without_resampling_the_controller() -> Result<()> {
    let exp = json!({"samplePeriod":1e-6,"controls":[
        {"id":"clock","type":"Source","source":{"id":"clock","type":"Clock"}},
        {"id":"sample","type":"ZOH","inputs":["clock"],"period":2.5e-6},
        {"id":"ramp","type":"Source","source":{"id":"ramp","type":"Ramp","initialValue":1.,"slope":1e6,"startTime":0.5e-6}},
        {"id":"sine","type":"Source","source":{"id":"sine","type":"SineWave","frequency":250000.,"phase":0.,"bias":0.,"amplitude":1.}},
        {"id":"tri","type":"Source","source":{"id":"tri","type":"TriangleWave","frequency":250000.,"phase":0.,"bias":0.,"amplitude":1.}},
        {"id":"er","type":"Integrator","inputs":["ramp"]},
        {"id":"es","type":"Integrator","inputs":["sine"]},
        {"id":"et","type":"Integrator","inputs":["tri"]}
    ]});
    let (plan, frames) = run(
        exp,
        json!([
            {"id":"U","type":"Voltage","p":"a","n":"0","value":1.},
            {"id":"R","type":"R","p":"a","n":"0","value":1.}
        ]),
    )?;
    let quarter = &frames[1];
    for (key, expected) in [
        ("er", 1.125e-6),
        ("es", 2e-6 / std::f64::consts::PI),
        ("et", -0.5e-6),
    ] {
        let actual = signal(&plan, quarter, &format!("Y{}", json!([key])));
        assert!(
            (actual - expected).abs() < 1e-14,
            "{key} 应为 {expected}，实测 {actual}"
        );
    }
    for (key, expected) in [
        ("clock", 3e-6),
        ("sample", 2.5e-6),
        ("ramp", 3.5),
        ("sine", -1.),
        ("tri", 0.),
    ] {
        let actual = signal(&plan, &frames[3], &format!("Y{}", json!([key])));
        assert!(
            (actual - expected).abs() < 1e-12,
            "{key} 应为 {expected}，实测 {actual}"
        );
    }
    Ok(())
}

#[test]
fn unsupported_nonlinear_loop_reports_path() {
    let result = run(
        json!({"controls":[
            {"id":"a","type":"Comparator","inputs":["b","k"]},
            {"id":"b","type":"Gain","gain":2.,"inputs":["a"]},
            {"id":"k","type":"Constant","value":1.}
        ]}),
        json!([
            {"id":"source","type":"Voltage","p":"v","n":"0","value":1.},
            {"id":"load","type":"R","p":"v","n":"0","value":10.}
        ]),
    );
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains("直通环") && error.contains('a') && error.contains('b'),
        "{error}"
    );
}
