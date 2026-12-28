//! 电气接线第二版。所有激励均来自独立电源、信号输入或双端 PWM。
use anyhow::Result;
use ddea_compiler::{CircuitRun, preflight};
use ddea_project::{Project, prepare_input};
use serde_json::{Value, json};

fn circuit(parts: Value) -> Value {
    json!({"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit","projectId":"electrical","ports":[],
        "components":parts,"experiment":{"wiringVersion":2,"workload":{"kind":"circuit-l1"},"seed":1,
        "toolchain":"DDEAsim","endTime":3e-5,"samplePeriod":1e-6,"maxStep":1e-6}})
}

fn run(document: Value) -> Result<(CircuitRun, Value)> {
    let (root, snapshot) = prepare_input(&Project {
        source: "physical.ddec".into(),
        document,
    })?;
    let preview = preflight(&snapshot, &root)?;
    let (run, plan) = CircuitRun::start(&snapshot, &root)?;
    assert_eq!(preview, plan);
    Ok((run, plan))
}

fn check(plan: &Value, frame: &Value, id: &str, expected: f64) {
    let i = plan["channels"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("缺少通道 {id}"));
    let x = frame["values"][i].as_f64().unwrap();
    assert!(
        (x - expected).abs() < 1e-8,
        "{} s 处通道 {id} 应为 {expected}，实测 {x}",
        frame["time"]
    );
}

fn step(id: &str, time: f64, from: f64, to: f64) -> Value {
    json!({"type":"Source","id":id,"source":{"type":"Step","id":id,
        "stepTime":time,"initialValue":from,"finalValue":to}})
}

#[test]
fn high_side_measures_gate_voltage_and_counter_load_separately() -> Result<()> {
    let mut d = circuit(json!([
        {"type":"Voltage","id":"ref","p":"e","n":"0","value":24.},
        {"type":"Voltage","id":"supply","p":"v","n":"e","value":12.},
        {"type":"R","id":"r","p":"v","n":"c","value":12.},
        {"type":"IGBT","id":"q","p":"c","n":"e","gate":"g"},
        {"type":"Voltage","id":"pwm","p":"g","n":"e","pwmDrive":"pwm","value":15.,"lowVoltage":0.}
    ]));
    let e = &mut d["experiment"];
    e["observations"] = json!({"version":1,"pairs":[{"p":"g","n":"e"},{"p":"e","n":"g"}]});
    e["controls"] = json!([{"type":"Constant","id":"command","value":0.333}]);
    e["drives"] = json!([{"id":"pwm","frequency":1e5,"tickPeriod":1e-7,"control":"command"}]);
    let (mut run, plan) = run(d)?;
    let mut falls = Vec::new();
    let mut loads = Vec::new();
    for i in 0..=30 {
        let f = run.step()?;
        let on = if i < 30 && i % 10 < 4 { 1. } else { 0. };
        check(&plan, &f, r#"V["g","0"]"#, 24. + 15. * on);
        check(&plan, &f, r#"V["g","e"]"#, 15. * on);
        check(&plan, &f, r#"V["e","g"]"#, -15. * on);
        check(&plan, &f, r#"G["q"]"#, on);
        check(&plan, &f, r#"I["q"]"#, on);
        check(&plan, &f, r#"G["pwm"]"#, on);
        check(&plan, &f, r#"Y["pwm"]"#, 0.333);
        check(&plan, &f, r#"D["pwm"]"#, 0.33);
        for edge in f["events"].as_array().unwrap() {
            if edge["source"] == "pwm.load" {
                assert_eq!(edge["drive"], "pwm");
                assert_eq!(edge["right"], 33);
                loads.push(edge["eventTime"].as_f64().unwrap());
            }
            if edge["source"] == "gate.q" && edge["right"] == 0. {
                falls.push(edge["eventTime"].as_f64().unwrap());
            }
        }
    }
    assert_eq!(falls.len(), 3);
    assert_eq!(loads.len(), 3);
    for (cycle, at) in falls.iter().enumerate() {
        assert!((at - (cycle as f64 * 10e-6 + 3.3e-6)).abs() < 1e-15);
    }
    Ok(())
}

#[test]
fn shared_gate_has_individual_thresholds_and_strict_equality() -> Result<()> {
    let mut d = circuit(json!([
        {"type":"Voltage","id":"supply","p":"v","n":"0","value":12.},
        {"type":"Voltage","id":"source","p":"a","n":"0","value":5.},
        {"type":"R","id":"rg","p":"a","n":"g","value":10.},
        {"type":"R","id":"r1","p":"v","n":"c","value":12.},
        {"type":"R","id":"r2","p":"v","n":"d","value":12.},
        {"type":"R","id":"r3","p":"v","n":"s","value":12.},
        {"type":"R","id":"r4","p":"v","n":"z","value":12.},
        {"type":"IGBT","id":"q1","p":"c","n":"0","gate":"g","thresholdVoltage":3.},
        {"type":"Mosfet","id":"q2","p":"d","n":"0","gate":"g","thresholdVoltage":7.},
        {"type":"Switch","id":"q3","p":"s","n":"0","gate":"g","thresholdVoltage":5.},
        {"type":"IGBT","id":"q4","p":"z","n":"0","gate":"0"}
    ]));
    d["experiment"]["endTime"] = json!(2e-6);
    let (mut run, plan) = run(d)?;
    for _ in 0..3 {
        let f = run.step()?;
        for (id, expected) in [("q1", 1.), ("q2", 0.), ("q3", 0.), ("q4", 0.)] {
            check(&plan, &f, &format!(r#"G["{id}"]"#), expected);
            check(&plan, &f, &format!(r#"I["{id}"]"#), expected);
        }
    }
    Ok(())
}

#[test]
fn gate_rc_crosses_between_records_without_artificial_delay() -> Result<()> {
    for (cap, max_step, period) in [
        (true, 1e-7, 3e-7),
        (true, 5e-8, 1.5e-7),
        (false, 1e-7, 3e-7),
    ] {
        let mut d = circuit(json!([
            {"type":"Voltage","id":"supply","p":"v","n":"0","value":12.},
            {"type":"Voltage","id":"source","p":"a","n":"0","value":0.,"signalControl":"edge"},
            {"type":"R","id":"rg","p":"a","n":"g","value":10.},
            {"type":"R","id":"r","p":"v","n":"c","value":12.},
            {"type":"IGBT","id":"q","p":"c","n":"0","gate":"g","thresholdVoltage":5.}
        ]));
        if cap {
            d["components"].as_array_mut().unwrap().push(
                json!({"type":"C","id":"cg","p":"g","n":"0","value":1e-8,"initialVoltage":0.}),
            );
        }
        let e = &mut d["experiment"];
        e["controls"] = json!([step("edge", 1e-7, 0., 15.)]);
        e["endTime"] = json!(3e-7);
        e["samplePeriod"] = json!(period);
        e["maxStep"] = json!(max_step);
        let (mut run, plan) = run(d)?;
        let mut rising = Vec::new();
        loop {
            let f = run.step()?;
            for edge in f["events"].as_array().unwrap() {
                if edge["source"] == "gate.q" {
                    rising.push(edge["eventTime"].as_f64().unwrap());
                }
            }
            if f["done"] == true {
                check(&plan, &f, r#"I["q"]"#, 1.);
                break;
            }
        }
        assert_eq!(rising.len(), 1);
        let delay = if cap { 1e-7 * 1.5_f64.ln() } else { 0. };
        assert!(
            (rising[0] - 1e-7 - delay).abs() < if cap { 1e-9 } else { 1e-15 },
            "开通时刻 {rising:?}"
        );
    }
    Ok(())
}

#[test]
fn controlled_voltage_current_and_resistance_use_signal_events() -> Result<()> {
    let mut d = circuit(json!([
        {"type":"Voltage","id":"u","p":"a","n":"0","signalControl":"volts","value":0.},
        {"type":"VariableResistor","id":"r","p":"a","n":"0","signalControl":"ohm"},
        {"type":"Current","id":"i","p":"0","n":"b","signalControl":"amps","value":0.},
        {"type":"R","id":"shunt","p":"b","n":"0","value":10.}
    ]));
    d["experiment"]["controls"] = json!([
        step("volts", 1.5e-6, 12., 6.),
        step("amps", 1.5e-6, 1., -1.),
        step("ohm", 0.5e-6, 12., 6.)
    ]);
    let (mut run, plan) = run(d)?;
    let mut events = Vec::new();
    for (amps, volts) in [(1., 10.), (2., 10.), (1., -10.)] {
        let f = run.step()?;
        events.extend(f["events"].as_array().unwrap().iter().cloned());
        check(&plan, &f, r#"I["r"]"#, amps);
        check(&plan, &f, r#"V["b","0"]"#, volts);
    }
    for (id, t, l, r, unit) in [
        ("r", 0.5e-6, 12., 6., "Ω"),
        ("u", 1.5e-6, 12., 6., "V"),
        ("i", 1.5e-6, 1., -1., "A"),
    ] {
        let found: Vec<_> = events.iter().filter(|e| e["source"] == id).collect();
        assert_eq!(found.len(), 1, "{events:?}");
        assert_eq!(found[0]["eventTime"], t);
        assert_eq!(found[0]["left"], l);
        assert_eq!(found[0]["right"], r);
        assert_eq!(found[0]["unit"], unit);
    }
    Ok(())
}

#[test]
fn switch_current_and_body_diode_keep_device_semantics() -> Result<()> {
    let d = circuit(json!([
        {"type":"Voltage","id":"supply","p":"v","n":"0","value":-12.},
        {"type":"Voltage","id":"source","p":"g","n":"0","value":5.},
        {"type":"R","id":"r1","p":"v","n":"c","value":12.},
        {"type":"R","id":"r2","p":"v","n":"d","value":12.},
        {"type":"R","id":"r3","p":"v","n":"s","value":12.},
        {"type":"IGBT","id":"q1","p":"c","n":"0","gate":"g","thresholdVoltage":3.},
        {"type":"Mosfet","id":"q2","p":"d","n":"0","gate":"g","thresholdVoltage":7.},
        {"type":"Switch","id":"q3","p":"s","n":"0","gate":"g","thresholdVoltage":4.}
    ]));
    let (mut run, plan) = run(d)?;
    let f = run.step()?;
    check(&plan, &f, r#"G["q1"]"#, 1.);
    check(&plan, &f, r#"I["q1"]"#, 0.);
    check(&plan, &f, r#"G["q2"]"#, 0.);
    check(&plan, &f, r#"I["q2"]"#, -1.);
    check(&plan, &f, r#"G["q3"]"#, 1.);
    check(&plan, &f, r#"I["q3"]"#, -1.);
    Ok(())
}

#[test]
fn pwm_turnoff_waits_for_external_gate_capacitor_to_discharge() -> Result<()> {
    let mut d = circuit(json!([
        {"type":"Voltage","id":"supply","p":"v","n":"0","value":12.},
        {"type":"Voltage","id":"pwm","p":"a","n":"0","value":15.,"pwmDrive":"pwm"},
        {"type":"R","id":"rg","p":"a","n":"g","value":10.},
        {"type":"C","id":"cg","p":"g","n":"0","value":1e-8,"initialVoltage":15.},
        {"type":"R","id":"r","p":"v","n":"c","value":12.},
        {"type":"IGBT","id":"q","p":"c","n":"0","gate":"g","thresholdVoltage":5.}
    ]));
    let e = &mut d["experiment"];
    e["controls"] = json!([{"type":"Constant","id":"duty","value":0.8},
        step("protection",5e-7,1.,0.)]);
    e["drives"] = json!([{"id":"pwm","frequency":1e6,"control":"duty","enable":"protection"}]);
    e["endTime"] = json!(7e-7);
    e["samplePeriod"] = json!(5e-8);
    e["maxStep"] = json!(5e-8);
    let (mut run, plan) = run(d)?;
    let mut falling = Vec::new();
    for i in 0..=14 {
        let f = run.step()?;
        check(&plan, &f, r#"G["pwm"]"#, if i < 10 { 1. } else { 0. });
        check(&plan, &f, r#"D["pwm"]"#, 0.8);
        check(&plan, &f, r#"G["q"]"#, if i < 13 { 1. } else { 0. });
        for edge in f["events"].as_array().unwrap() {
            if edge["source"] == "gate.q" && edge["right"] == 0. {
                falling.push(edge["eventTime"].as_f64().unwrap());
            }
        }
    }
    assert_eq!(falling.len(), 1);
    assert!((falling[0] - 5e-7 - 1e-7 * 3_f64.ln()).abs() < 1e-9);
    Ok(())
}

#[test]
fn pwm_levels_and_command_change_independently_of_carrier_load() -> Result<()> {
    let mut d = circuit(json!([
        {"type":"Voltage","id":"slow","p":"a","n":"0","value":5.,"lowVoltage":-3.,"pwmDrive":"slow"},
        {"type":"Voltage","id":"fast","p":"b","n":"0","value":15.,"lowVoltage":-2.,"pwmDrive":"fast"},
        {"type":"R","id":"r","p":"a","n":"b","value":10.}
    ]));
    let e = &mut d["experiment"];
    e["controls"] = json!([step("duty",2.5e-6,0.5,0.25),
        {"type":"Constant","id":"second","value":0.4}]);
    e["drives"] = json!([{"id":"slow","frequency":1e5,"control":"duty"},
        {"id":"fast","frequency":2e5,"control":"second"}]);
    let (mut run, plan) = run(d)?;
    for i in 0..=14 {
        let f = run.step()?;
        check(&plan, &f, r#"Y["slow"]"#, if i < 3 { 0.5 } else { 0.25 });
        check(&plan, &f, r#"D["slow"]"#, if i < 10 { 0.5 } else { 0.25 });
        check(
            &plan,
            &f,
            r#"V["a","0"]"#,
            if i < 5 || (10..13).contains(&i) {
                5.
            } else {
                -3.
            },
        );
        check(
            &plan,
            &f,
            r#"V["b","0"]"#,
            if i % 5 < 2 { 15. } else { -2. },
        );
    }
    Ok(())
}

#[test]
fn invalid_resistance_identifies_the_signal_and_the_event() -> Result<()> {
    let mut d = circuit(json!([
        {"type":"Voltage","id":"u","p":"a","n":"0","value":12.},
        {"type":"VariableResistor","id":"load","p":"a","n":"0","signalControl":"request"}
    ]));
    d["experiment"]["controls"] = json!([step("request", 0.5e-6, 12., 0.)]);
    let (mut run, _) = run(d)?;
    run.step()?;
    let error = run.step().unwrap_err().to_string();
    for detail in ["request", "load", "0.0000005", "0 Ω"] {
        assert!(
            error.contains(detail),
            "错误信息缺少 {detail}，实测 {error}"
        );
    }
    Ok(())
}

#[test]
fn continuous_ramp_drives_gate_at_crossing_and_samples_at_explicit_period_only() -> Result<()> {
    for discrete in [false, true] {
        let mut d = circuit(json!([
            {"type":"Voltage","id":"bus","p":"v","n":"0","value":12.},
            {"type":"Voltage","id":"u","p":"g","n":"0","signalControl":"wave"},
            {"type":"R","id":"r","p":"v","n":"c","value":12.},
            {"type":"Switch","id":"q","p":"c","n":"0","gate":"g","thresholdVoltage":5.}
        ]));
        let e = &mut d["experiment"];
        e["endTime"] = json!(2e-6);
        e["controls"] = json!([{"type":"Source","id":"wave","source":{"id":"wave","type":"Ramp",
            "initialValue":0.,"startTime":0.,"slope":1e7}}]);
        if discrete {
            e["controls"][0]["period"] = json!(8e-7);
        }
        let (mut run, plan) = run(d)?;
        run.step()?;
        let frame = run.step()?;
        let expected = if discrete { 8. } else { 10. };
        check(&plan, &frame, r#"V["g","0"]"#, expected);
        check(&plan, &frame, r#"Y["wave"]"#, expected);
        let edges = frame["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["source"] == "gate.q")
            .collect::<Vec<_>>();
        assert_eq!(edges.len(), 1);
        let at = if discrete { 8e-7 } else { 5e-7 };
        assert!((edges[0]["eventTime"].as_f64().unwrap() - at).abs() < 1e-12);
    }
    Ok(())
}

#[test]
fn continuous_resistor_uses_stage_conductance_and_correct_terminal_current() -> Result<()> {
    // R(t) = 10 + 10⁷t，C = 100 nF，放电解为 V(t) = 1 / (1 + 10⁶t)。
    for period in [1e-6, 2.5e-7] {
        let mut d = circuit(json!([
            {"type":"C","id":"c","p":"a","n":"0","value":1e-7,"initialVoltage":1.},
            {"type":"VariableResistor","id":"r","p":"a","n":"0","signalControl":"wave"}
        ]));
        let e = &mut d["experiment"];
        e["controls"] = json!([{"type":"Source","id":"wave","source":{"id":"wave","type":"Ramp",
            "initialValue":10.,"startTime":0.,"slope":1e7}}]);
        e["endTime"] = json!(1e-6);
        e["samplePeriod"] = json!(period);
        e["maxStep"] = json!(5e-10);
        let (mut run, plan) = run(d)?;
        loop {
            let frame = run.step()?;
            if frame["done"] == true {
                check(&plan, &frame, r#"V["a","0"]"#, 0.5);
                check(&plan, &frame, r#"I["r"]"#, 0.025);
                check(&plan, &frame, r#"I["c"]"#, -0.025);
                check(&plan, &frame, r#"Y["wave"]"#, 20.);
                break;
            }
        }
    }
    Ok(())
}

#[test]
fn sine_current_and_triangle_pwm_use_physical_time_between_record_frames() -> Result<()> {
    let mut d = circuit(json!([
        {"type":"Current","id":"i","p":"0","n":"a","signalControl":"sine"},
        {"type":"R","id":"r","p":"a","n":"0","value":2.},
        {"type":"Voltage","id":"pwm","p":"g","n":"0","pwmDrive":"pwm","value":15.}
    ]));
    let e = &mut d["experiment"];
    e["controls"] = json!([
        {"type":"Source","id":"sine","source":{"id":"sine","type":"SineWave","frequency":2e5,
            "bias":0.,"amplitude":1.,"phase":0.}},
        {"type":"Source","id":"triangle","source":{"id":"triangle","type":"TriangleWave","frequency":2e5,
            "bias":0.5,"amplitude":0.25,"phase":0.}}
    ]);
    e["drives"] = json!([{"id":"pwm","frequency":1e6,"control":"triangle"}]);
    e["endTime"] = json!(2.5e-6);
    e["samplePeriod"] = json!(1.25e-6);
    let (mut run, plan) = run(d)?;
    run.step()?;
    let frame = run.step()?;
    check(&plan, &frame, r#"I["i"]"#, 1.);
    check(&plan, &frame, r#"V["a","0"]"#, 2.);
    check(&plan, &frame, r#"Y["pwm"]"#, 0.5);
    check(&plan, &frame, r#"D["pwm"]"#, 0.45);
    Ok(())
}

#[test]
fn current_source_with_initially_conducting_switch_avoids_false_cutset() -> Result<()> {
    let d = circuit(json!([
        {"type":"Voltage","id":"bias","p":"a","n":"0","value":10.},
        {"type":"Voltage","id":"level","p":"g","n":"a","value":-2.},
        {"type":"Current","id":"in","p":"0","n":"c","value":1.},
        {"type":"Switch","id":"q","p":"c","n":"0","gate":"g","thresholdVoltage":5.}
    ]));
    let (mut run, plan) = run(d)?;
    let f = run.step()?;
    check(&plan, &f, r#"V["g","0"]"#, 8.);
    check(&plan, &f, r#"G["q"]"#, 1.);
    check(&plan, &f, r#"I["q"]"#, 1.);
    Ok(())
}
