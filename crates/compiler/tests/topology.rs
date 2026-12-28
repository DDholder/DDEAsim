#[test]
fn q03_isolated_secondary_needs_its_own_reference() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut d = doc(json!([
        part("s", "Voltage", "x", "0", 12.),
        part("r", "R", "x", "0", 2000.)
    ]));
    d["instances"] = json!([{"instanceId":"sec","targetProjectId":"secondary","relativePath":"secondary.ddec","interfaceVersion":"1.0","fidelity":"L1","overrides":{}}]);
    let path = dir.path().join("secondary.ddec");
    let sub = json!({"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit","projectId":"secondary","ports":[],"components":[part("s","Voltage","x","0",3.),part("r","R","x","0",1000.),{"type":"Ground","id":"g"}]});
    std::fs::write(&path, sub.to_string())?;
    let prepare = |d: &Value| -> Result<(CircuitRun, Value)> {
        let (root, s) = prepare_input(&Project {
            source: dir.path().join("root.ddec"),
            document: d.clone(),
        })?;
        CircuitRun::start(&s, &root)
    };
    let (mut r, p) = prepare(&d)?;
    assert_eq!(p["referenceDomains"]["x"], "0");
    assert_eq!(p["referenceDomains"]["sec/x"], "sec/0");
    near(read(&p, &r.step()?, r#"V["sec/x","sec/0"]"#), 3., 1e-10);
    d["experiment"]["observations"] = json!({"version":1,"pairs":[{"p":"x","n":"sec/x"}]});
    assert!(prepare(&d).err().unwrap().to_string().contains("参考域"));
    Ok(())
}
#[test]
fn q09_rectifier_and_boost() -> Result<()> {
    // 两个反相电源同时翻转。负载中点接地，使全部二极管截止的初始试算仍有参考。
    let mut d = doc(json!([
        part("u","Voltage","ac1","0",5.), part("v","Voltage","ac2","0",-5.),
        part("rp","R","pos","0",500.), part("rn","R","0","neg",500.),
        {"id":"a","type":"Diode","p":"ac1","n":"pos"},
        {"id":"b","type":"Diode","p":"ac2","n":"pos"},
        {"id":"c","type":"Diode","p":"neg","n":"ac1"},
        {"id":"d","type":"Diode","p":"neg","n":"ac2"}
    ]));
    let e = &mut d["experiment"];
    e["sources"] = json!([{"component":"u","time":5e-6,"value":-5.},
        {"component":"v","time":5e-6,"value":5.}]);
    e["endTime"] = json!(1e-5);
    e["samplePeriod"] = json!(1e-6);
    let (mut r, p) = run(&d)?;
    for i in 0..=10 {
        let f = r.step()?;
        near(read(&p, &f, r#"V["pos","0"]"#), 5., 1e-8);
        near(read(&p, &f, r#"V["neg","0"]"#), -5., 1e-8);
        for (id, early) in [("a", true), ("b", false), ("c", false), ("d", true)] {
            near(
                read(&p, &f, &format!(r#"I["{id}"]"#)),
                if (i < 5) == early { 0.01 } else { 0. },
                1e-9,
            );
        }
    }
    // 升压级以直流电源钳位输出，电感先以 0.1 A/µs 上升再等速下降。
    let mut d = doc(json!([
        part("u","Voltage","in","0",10.),part("v","Voltage","out","0",20.),
        part("coil","L","in","x",1e-4),
        {"id":"s","type":"Switch","p":"x","n":"0","drive":"g"},
        {"id":"d","type":"Diode","p":"x","n":"out"}
    ]));
    let e = &mut d["experiment"];
    e["drives"] = json!([{"id":"g","frequency":1e5,"duty":0.4}]);
    e["endTime"] = json!(1e-5);
    e["samplePeriod"] = json!(1e-6);
    let (mut r, p) = run(&d)?;
    for i in 0..=10 {
        let f = r.step()?;
        let expected = 0.1 * (4.0 - (i as f64 - 4.).abs()).max(0.);
        near(read(&p, &f, r#"I["coil"]"#), expected, 1e-7);
        near(
            read(&p, &f, r#"I["d"]"#),
            if i < 4 { 0. } else { expected },
            1e-7,
        );
    }
    Ok(())
}
#[test]
fn q09_fault_precedes_edge_and_release_uses_current_command() -> Result<()> {
    let mut d = doc(
        json!([part("s","Voltage","a","0",10.),part("r","R","x","0",1000.),
        {"type":"Switch","id":"s1","p":"a","n":"x","drive":"g"}]),
    );
    let e = &mut d["experiment"];
    e["drives"] = json!([{"id":"g","frequency":1e5,"duty":0.5}]);
    e["faults"] =
        json!([{"time":1e-5,"drive":"g","active":true},{"time":1.7e-5,"drive":"g","active":false}]);
    e["endTime"] = json!(2.2e-5);
    e["samplePeriod"] = json!(1e-6);
    let (mut r, p) = run(&d)?;
    for i in 0..=22 {
        let f = r.step()?;
        near(
            read(&p, &f, r#"V["x","0"]"#),
            if (5..20).contains(&i) { 0. } else { 10. },
            1e-9,
        );
        if i == 10 {
            assert_eq!(f["events"].as_array().unwrap().len(), 1);
            assert_eq!(f["events"][0]["source"], "fault.g");
        }
    }
    Ok(())
}
#[test]
fn q06_lc_and_mutual_inductance() -> Result<()> {
    let mut d = doc(
        json!([part("coil","L","x","0",1e-3),{"id":"cap","type":"C","value":1e-5,"p":"x","n":"0","initialVoltage":1}]),
    );
    d["experiment"]["maxStep"] = json!(2.5e-7);
    let (mut r, p) = run(&d)?;
    for i in 0..=100 {
        let t = i as f64 * 0.1;
        let f = r.step()?;
        near(
            read(&p, &f, r#"V["x","0"]"#),
            t.cos(),
            1e-6 + 1e-5 * t.cos().abs(),
        );
        near(read(&p, &f, r#"I["coil"]"#), 0.1 * t.sin(), 1e-6);
    }
    let d = doc(json!([
        part("vin", "Voltage", "a", "0", 1.),
        part("L1", "L", "a", "0", 1e-3),
        part("L2", "L", "b", "0", 1e-3),
        part("sense", "R", "b", "0", 1e3),
        part("M", "Mutual", "L1", "L2", 5e-4)
    ]));
    let (mut r, p) = run(&d)?;
    let f = r.step()?;
    near(read(&p, &f, r#"V["b","0"]"#), 0., 1e-8);
    assert!(read(&p, &last(&mut r)?, r#"I["L1"]"#) > 0.99);
    Ok(())
}
use anyhow::Result;
#[test]
fn q12_coupled_continuous_state_and_instantaneous_feedback() -> Result<()> {
    // u = vin - y，x' = -1000 x + 1000 u，y = x + u/2。
    let mut d = doc(
        json!([part("s","Voltage","vin","0",1.),part("r","R","y","0",1e3),
        {"type":"StateSpace","id":"ss","p":"y","n":"0","controlP":"vin","controlN":"y","a":-1000,"b":1000,"c":1,"d":0.5,"initial":0}]),
    );
    d["experiment"]["maxStep"] = json!(1e-6);
    let (mut r, p) = run(&d)?;
    for k in 0..=100 {
        let f = r.step()?;
        let y = 0.6 - (0.6 - 1. / 3.) * (-(k as f64) / 60.).exp();
        near(read(&p, &f, r#"V["y","0"]"#), y, 1e-6);
        near(read(&p, &f, r#"I["ss"]"#), -y / 1e3, 1e-9);
    }
    Ok(())
}
use ddea_compiler::CircuitRun;
use ddea_project::{Project, prepare_input};
use serde_json::{Value, json};
use std::path::Path;

fn doc(parts: Value) -> Value {
    json!({"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit","projectId":"test","ports":[],"components":parts,"experiment":{"workload":{"kind":"circuit-l1"},"seed":1,"toolchain":"DDEAsim","endTime":0.001,"samplePeriod":1e-5,"maxStep":1e-6}})
}
fn part(id: &str, k: &str, p: &str, n: &str, v: f64) -> Value {
    json!({"type":k,"id":id,"p":p,"n":n,"value":v})
}
fn run(d: &Value) -> Result<(CircuitRun, Value)> {
    let (root, s) = prepare_input(&Project {
        source: "model.ddec".into(),
        document: d.clone(),
    })?;
    let preview = ddea_compiler::preflight(&s, &root);
    let started = CircuitRun::start(&s, &root);
    match (&preview, &started) {
        (Ok(report), Ok((_, actual))) => assert_eq!(report, actual),
        (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string()),
        (Ok(_), Err(e)) => panic!("预检漏报了启动错误：{e}"),
        (Err(e), Ok(_)) => panic!("预检误拒绝了可启动工况：{e}"),
    }
    started
}
fn read(plan: &Value, f: &Value, id: &str) -> f64 {
    let i = plan["channels"]
        .as_array()
        .unwrap()
        .iter()
        .position(|v| v["id"] == id)
        .unwrap_or_else(|| panic!("缺少通道 {id}"));
    f["values"][i].as_f64().unwrap()
}
fn near(x: f64, y: f64, atol: f64) {
    assert!((x - y).abs() < atol, "{x} 与 {y} 不符");
}
fn last(r: &mut CircuitRun) -> Result<Value> {
    loop {
        let f = r.step()?;
        if f["done"] == true {
            return Ok(f);
        }
    }
}

#[test]
fn uc05_static_checks_and_numeric_preview_are_distinct() -> Result<()> {
    let mut project = Project {
        source: "control.ddec".into(),
        document: doc(json!([
            part("V", "Voltage", "x", "0", 1.),
            part("R", "R", "x", "0", 1e3)
        ])),
    };
    for controls in [
        json!([{"type":"Sum","id":"loop","bias":1,"inputs":["loop"]}]),
        json!([{"type":"Constant","value":1,"id":"one"},
               {"type":"StateSpace","id":"overflow","a":1e100,"inputs":["one"]}]),
    ] {
        project.document["experiment"]["controls"] = controls;
        let (root, s) = prepare_input(&project)?;
        assert_eq!(ddea_compiler::compile_static(&s)?["stage"], "structural");
        let err = ddea_compiler::compile(&s, &root).unwrap_err();
        let diagnostics = err.downcast_ref::<ddea_project::Diagnostics>().unwrap();
        assert_eq!(diagnostics.0[0].code, "circuit.initialization");
        assert!(run(&project.document).is_err());
    }
    // 通用 L1 未授权任何原生执行路径，不得为未知算法代入零输出。
    project.document["experiment"]["controls"] =
        json!([{"type":"CBlock","id":"external","source":"never.c"}]);
    let (root, s) = prepare_input(&project)?;
    assert!(ddea_compiler::compile_static(&s).is_err());
    assert!(ddea_compiler::preflight(&s, &root).is_err());
    assert!(CircuitRun::initialize(&s, &root).is_err());
    Ok(())
}

#[test]
fn uc05_preview_checks_zero_time_sources_and_gate_constraints() -> Result<()> {
    let mut d = doc(json!([
        part("V", "Voltage", "x", "0", 10.),
        part("R", "R", "x", "0", 1e3),
        {"type":"Switch","id":"S","p":"x","n":"0","drive":"gate"}
    ]));
    let exp = &mut d["experiment"];
    exp["step"] = json!({"component":"R","time":0.,"value":10.});
    exp["controls"] = json!([{"type":"Gain","id":"command","inputs":["I[\"R\"]"],"gain":1.}]);
    exp["drives"] = json!([{"id":"gate","frequency":100000.,"control":"command"}]);
    // 闭合的理想开关短接电源。若预检只检查初始关断模式，将漏报此冲突。
    assert!(run(&d).is_err());
    d["experiment"]["faults"] = json!([{"time":0.,"drive":"gate","active":true}]);
    let (mut run, report) = run(&d)?;
    let frame = run.step()?;
    near(read(&report, &frame, r#"Y["command"]"#), 1., 1e-12);
    near(read(&report, &frame, r#"G["gate"]"#), 0., 1e-12);
    Ok(())
}

#[test]
fn engineering_winding_copper_loss_uses_current_not_stored_energy() -> Result<()> {
    let mut d = doc(json!([
        part("in", "Voltage", "bus", "0", 10.5),
        {"id":"coil","type":"L","p":"bus","n":"load","value":1e-4,"initialCurrent":10,
            "modelLevel":"engineering","dcr":0.05},
        part("out", "R", "load", "0", 1.)
    ]));
    d["experiment"]["measurementPlan"] =
        json!({"version":1,"channels":[r#"V["load","0"]"#],"analysis":true});
    let (mut engine, plan) = run(&d)?;
    let f = last(&mut engine)?;
    near(read(&plan, &f, r#"V["load","0"]"#), 10., 1e-9);
    near(read(&plan, &f, r#"P["loss","coil"]"#), 5., 1e-9);
    near(read(&plan, &f, r#"E["loss","coil"]"#), 0.005, 1e-11);
    d["experiment"]["sources"] = json!([{"component":"/dcr/coil","time":1e-5,"value":5}]);
    assert!(run(&d).is_err());
    Ok(())
}

#[test]
fn engineering_parallel_supply_counts_absorbed_power_as_negative() -> Result<()> {
    let mut d = doc(json!([
        part("s", "Voltage", "bus", "0", 12.),
        {"id":"battery","type":"Voltage","p":"bus","n":"0","value":10,
            "modelLevel":"engineering","internalResistance":1},
        part("load", "R", "bus", "0", 6.)
    ]));
    d["experiment"]["measurementPlan"] = json!({"version":1,"channels":[],"analysis":true});
    let (mut engine, plan) = run(&d)?;
    let f = engine.step()?;
    for (key, p) in [
        (r#"P["input","s"]"#, 48.),
        (r#"P["input","battery"]"#, -20.),
        (r#"P["loss","battery"]"#, 4.),
        (r#"P["load","load"]"#, 24.),
    ] {
        near(read(&plan, &f, key), p, 1e-9);
    }
    Ok(())
}

#[test]
fn measurements_only_compute_wired_channels_and_preserve_feedback() -> Result<()> {
    let mut d = doc(json!([
        part("s", "Voltage", "bus", "0", 12.),
        {"id":"load","type":"R","p":"bus","n":"0","value":6,"powerRole":"load"},
        {"id":"filter","type":"C","p":"bus","n":"0","value":1e-4,"initialVoltage":12,"modelLevel":"engineering","esr":0.5}
    ]));
    let (mut raw, _) = run(&d)?;
    raw.step()?;
    assert_eq!(raw.measurement_work().analysis_steps, 0);
    for (channels, analysis) in [
        (json!([]), false),
        (
            json!([r#"W["load",1]"#, r#"W["load",1]"#, r#"W["load",-1]"#]),
            false,
        ),
        (json!([r#"W["load",1]"#, r#"J["load",-1]"#]), false),
        (json!([]), true),
    ] {
        d["experiment"]["measurementPlan"] =
            json!({"version":1,"channels":channels,"analysis":analysis});
        let (mut engine, plan) = run(&d)?;
        let frame = last(&mut engine)?;
        let work = engine.measurement_work();
        assert_eq!(work.analysis_steps > 0, analysis);
        assert_eq!(work.capacitor_derivatives, 0);
        assert_eq!(
            work.energy_steps > 0,
            channels.as_array().unwrap().len() == 2
        );
        if channels == json!([]) {
            assert_eq!(work.currents, 0);
            assert_eq!(work.terminal_power, 0);
            if !analysis {
                assert_eq!(frame["values"], json!([]));
            }
        } else {
            near(read(&plan, &frame, r#"W["load",1]"#), 24., 1e-9);
            assert_eq!(plan["channels"].as_array().unwrap().len(), 2);
            if work.energy_steps == 0 {
                near(read(&plan, &frame, r#"W["load",-1]"#), -24., 1e-9);
                assert_eq!(
                    work.terminal_power,
                    plan["samples"].as_u64().unwrap() as usize
                );
                assert_eq!(work.currents, work.terminal_power);
            } else {
                near(read(&plan, &frame, r#"J["load",-1]"#), -0.024, 1e-11);
            }
        }
    }
    d["experiment"]["measurementPlan"] =
        json!({"version":1,"channels":[r#"Y["loop"]"#],"analysis":false});
    d["experiment"]["controls"] =
        json!([{"type":"Gain","id":"loop","inputs":[r#"I["load"]"#],"gain":0.25}]);
    let (mut engine, plan) = run(&d)?;
    assert_eq!(plan["channels"].as_array().unwrap().len(), 1);
    near(read(&plan, &engine.step()?, r#"Y["loop"]"#), 0.5, 1e-12);
    d["experiment"]["measurementPlan"]["channels"] = json!([r#"I["load"]"#, r#"Y["loop"]"#]);
    let (mut engine, plan) = run(&d)?;
    let frame = engine.step()?;
    near(read(&plan, &frame, r#"Y["loop"]"#), 0.5, 1e-12);
    near(read(&plan, &frame, r#"I["load"]"#), 2., 1e-12);
    assert_eq!(engine.measurement_work().currents, 1);
    Ok(())
}

#[test]
fn ammeter_measures_signed_series_current_without_voltage_drop() -> Result<()> {
    for (p, n, sign) in [("a", "b", 1.), ("b", "a", -1.)] {
        let mut d = doc(json!([
            part("s", "Voltage", "a", "0", 12.),
            {"id":"A1","type":"Ammeter","p":p,"n":n},
            part("r", "R", "b", "0", 6.)
        ]));
        let (mut r, plan) = run(&d)?;
        let frame = r.step()?;
        near(read(&plan, &frame, r#"V["b","0"]"#), 12., 1e-12);
        near(read(&plan, &frame, r#"I["A1"]"#), sign * 2., 1e-12);
        d["experiment"]["sources"] = json!([{"component":"A1","time":1e-5,"value":1.}]);
        assert!(run(&d).is_err());
        d["experiment"]["sources"] = json!([]);
        d["components"][1]["value"] = json!(1.);
        assert!(run(&d).is_err());
    }
    Ok(())
}

#[test]
fn divider_polarity_and_bridge() -> Result<()> {
    let mut d = doc(
        json!([part("s","Voltage","a","0",12.),part("R1","R","a","b",1000.),part("R2","R","b","0",2000.),{"id":"g","type":"Ground"}]),
    );
    d["experiment"]["observations"] =
        json!({"version":1,"pairs":[{"p":"0","n":"b"},{"p":"b","n":"b"}]});
    let (mut r, p) = run(&d)?;
    let f = r.step()?;
    for (id, y) in [
        (r#"V["b","0"]"#, 8.),
        (r#"V["0","b"]"#, -8.),
        (r#"V["b","b"]"#, 0.),
        (r#"I["s"]"#, -0.004),
        (r#"I["R2"]"#, 0.004),
    ] {
        near(read(&p, &f, id), y, 1e-12);
    }
    d["components"][2]["value"] = json!(1000.);
    let (mut r, p) = run(&d)?;
    near(read(&p, &last(&mut r)?, r#"V["b","0"]"#), 6., 1e-12);
    let mut b = doc(json!([
        part("s", "Voltage", "top", "0", 10.),
        part("l1", "R", "top", "l", 1e3),
        part("l2", "R", "l", "0", 1e3),
        part("r1", "R", "top", "r", 1e3),
        part("r2", "R", "r", "0", 1e3),
        part("m", "R", "l", "r", 500.)
    ]));
    for (value, left, right, current) in [(1e3, 5., 5., 0.), (2e3, 6., 5.5, 0.001)] {
        b["components"][2]["value"] = json!(value);
        let (mut r, p) = run(&b)?;
        let f = r.step()?;
        near(read(&p, &f, r#"V["l","0"]"#), left, 1e-11);
        near(read(&p, &f, r#"V["r","0"]"#), right, 1e-11);
        near(read(&p, &f, r#"I["m"]"#), current, 1e-12);
        near(
            read(&p, &f, r#"I["l1"]"#) - current - left / value,
            0.,
            1e-12,
        );
    }
    Ok(())
}
#[test]
fn storage_constraints_and_source_edges() -> Result<()> {
    let mut d =
        doc(json!([{"id":"c","type":"C","value":1e-5,"initialVoltage":2,"p":"node_1","n":"0"}]));
    let (mut r, p) = run(&d)?;
    near(read(&p, &last(&mut r)?, r#"V["node_1","0"]"#), 2., 1e-10);
    d["experiment"]["initialization"] = json!("dc");
    assert!(run(&d).is_err());
    d["experiment"]["initialization"] = json!("storage");
    let mut c = d["components"][0].clone();
    c["id"] = json!("c2");
    d["components"].as_array_mut().unwrap().push(c);
    run(&d)?;
    d["components"][1]["initialVoltage"] = json!(-2.);
    assert!(
        run(&d)
            .err()
            .unwrap()
            .to_string()
            .contains("circuit.initial_conflict")
    );
    d["components"][1]["p"] = json!("0");
    d["components"][1]["n"] = json!("node_1");
    run(&d)?;
    let mut d = doc(json!([
        part("s", "Voltage", "in", "0", 12.),
        part("Rf", "R", "in", "node_1", 10.),
        part("C_11", "C", "node_1", "0", 1e-5)
    ]));
    d["experiment"]["endTime"] = json!(1e-4);
    let (mut r, p) = run(&d)?;
    near(read(&p, &r.step()?, r#"I["C_11"]"#), 1.2, 1e-12);
    near(
        read(&p, &last(&mut r)?, r#"V["node_1","0"]"#),
        12. * (1. - (-1f64).exp()),
        1e-5,
    );
    d["experiment"]["sources"] = json!([{"component":"s","time":5e-5,"value":0}]);
    let (mut r, p) = run(&d)?;
    near(
        read(&p, &last(&mut r)?, r#"V["node_1","0"]"#),
        12. * ((-0.5f64).exp() - (-1f64).exp()),
        1e-5,
    );
    d["view"] = json!({"openNets":[{}]});
    assert!(run(&d).is_err());
    Ok(())
}
#[test]
fn commutation() -> Result<()> {
    for synchronous in [false, true] {
        let free = if synchronous {
            json!({"type":"Switch","id":"low","drive":"b","p":"0","n":"sw"})
        } else {
            json!({"type":"Diode","id":"low","p":"0","n":"sw"})
        };
        let mut d = doc(
            json!([part("input","Voltage","in","0",24.),part("clamp","Voltage","out","0",12.),{"type":"Switch","id":"high","p":"in","n":"sw","drive":"a"},free,part("L","L","sw","out",1e-4)]),
        );
        let e = &mut d["experiment"];
        e["drives"] = json!([{"id":"a","frequency":100000,"duty":0.4}]);
        if synchronous {
            e["drives"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"b","frequency":100000,"duty":0.4,"inverted":true}));
        }
        e["endTime"] = json!(1e-5);
        e["samplePeriod"] = json!(1e-6);
        let (mut r, p) = run(&d)?;
        let mut root = None;
        for i in 0..=10 {
            let f = r.step()?;
            let x = read(&p, &f, r#"I["L"]"#);
            if i == 4 {
                near(x, 0.48, 1e-8);
            }
            if i == 10 {
                near(x, if synchronous { -0.24 } else { 0. }, 1e-6);
            }
            for event in f["events"].as_array().unwrap() {
                if event["kind"] == "root" {
                    root = event["eventTime"].as_f64();
                }
            }
        }
        if !synchronous {
            near(root.unwrap(), 8e-6, 1e-9);
        }
    }
    Ok(())
}
#[test]
fn independent_pwm_and_variable_resistor_follow_their_own_sources() -> Result<()> {
    let mut d = doc(json!([
        part("supply", "Voltage", "bus", "0", 10.),
        part("shunt", "R", "bus", "0", 500.),
        {"type":"Switch","id":"Q","p":"bus","n":"tap","drive":"carrier"},
        {"type":"VariableResistor","id":"adjustable","p":"tap","n":"0","resistanceSource":"ohms"}
    ]));
    let e = &mut d["experiment"];
    e["drives"] = json!([{"id":"carrier","frequency":100000.,
        "dutySource":{"type":"Step","id":"command","stepTime":4.5e-6,"initialValue":0.2,"finalValue":0.7}}]);
    e["signals"] = json!([{"type":"Step","id":"ohms","stepTime":1.2345e-6,"initialValue":1000.,"finalValue":500.}]);
    e["step"] = json!({"component":"shunt","time":5.5e-6,"value":250.});
    e["samplePeriod"] = json!(1e-6);
    e["endTime"] = json!(20e-6);
    let (mut r, p) = run(&d)?;
    for i in 0..20 {
        let frame = r.step()?;
        let high = i < 2 || (10..17).contains(&i);
        near(read(&p, &frame, r#"G["carrier"]"#), f64::from(high), 1e-12);
        near(
            read(&p, &frame, r#"I["adjustable"]"#),
            if !high {
                0.
            } else if i < 2 {
                0.01
            } else {
                0.02
            },
            1e-9,
        );
        near(
            read(&p, &frame, r#"I["shunt"]"#),
            if i < 6 { 0.02 } else { 0.04 },
            1e-9,
        );
        if i == 2 {
            assert_eq!(frame["events"][0]["eventTime"], 1.2345e-6);
        }
    }
    d["experiment"]["drives"][0]["duty"] = json!(0.3);
    assert!(run(&d).is_err());
    Ok(())
}

#[test]
fn sampled_pi_uses_bound_ids_parameters_and_differential_input() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let base =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/app/fixtures/a3/v06_buck_coupled");
    let mut parent = ddea_project::read_project(base.join("buck_coupled.ddec"))?;
    let mut child = ddea_project::read_project(base.join("buck_pi.ddea"))?.document;
    parent.source = folder.path().join("main.ddec");
    let d = &mut parent.document;
    d.as_object_mut().unwrap().remove("resources");
    d.as_object_mut().unwrap().remove("probes");
    d["ports"][0]["portId"] = json!("pulse");
    d["ports"][1]["portId"] = json!("reading");
    d["connections"][0]["from"]["portId"] = json!("reading");
    d["connections"][1]["to"]["portId"] = json!("pulse");
    d["components"] = json!([
        part("supply", "Voltage", "bus", "0", 10.),
        part("offset", "Voltage", "reference", "0", 3.),
        part("sink", "R", "tap", "0", 1000.),
        {"type":"Switch","id":"gate","p":"bus","n":"tap","drive":"pulse"}
    ]);
    d["experiment"] = json!({"workload":{"kind":"circuit-l1","mode":"pi"},
        "feedback":{"p":"bus","n":"reference"},"switchFrequency":100000.,
        "samplePeriod":1e-6,"endTime":1.2345e-5});
    child.as_object_mut().unwrap().remove("probes");
    child["components"][0]["target"] = json!(8.);
    child["components"][0]["initialIntegral"] = json!(0.01);
    child["components"][0]["max"] = json!(0.9);
    std::fs::write(folder.path().join("buck_pi.ddea"), child.to_string())?;
    let (root, snapshot) = prepare_input(&parent)?;
    let (mut r, plan) = CircuitRun::start(&snapshot, &root)?;
    assert_eq!(ddea_compiler::preflight(&snapshot, &root)?, plan);
    let first = r.step()?;
    near(read(&plan, &first, r#"V["bus","reference"]"#), 7., 1e-10);
    near(read(&plan, &first, r#"G["pulse"]"#), 1., 1e-10);
    let end = last(&mut r)?;
    near(read(&plan, &end, r#"Y["pulse"]"#), 0.5202, 1e-9);
    // 初始命令四舍五入到整个周期，旧同步通道明确拒绝这种写入。
    child["components"][0]["max"] = json!(1.);
    child["components"][0]["initialIntegral"] = json!(1.);
    std::fs::write(folder.path().join("buck_pi.ddea"), child.to_string())?;
    let (root, snapshot) = prepare_input(&parent)?;
    assert!(ddea_compiler::compile_static(&snapshot).is_ok());
    assert!(ddea_compiler::preflight(&snapshot, &root).is_err());
    assert!(CircuitRun::start(&snapshot, &root).is_err());
    Ok(())
}

#[test]
fn migrated_pi() -> Result<()> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec");
    let mut proj = ddea_project::read_project(source)?;
    let d = &mut proj.document;
    d["experiment"]["workload"]["kind"] = json!("circuit-l1");
    d["components"].as_array_mut().unwrap().extend([
        part("Rf", "R", "out", "node_1", 10.),
        part("C_11", "C", "node_1", "0", 1e-5),
    ]);
    let (root, s) = prepare_input(&proj)?;
    let (mut run, plan) = CircuitRun::start(&s, &root)?;
    assert_eq!(plan["nets"]["node_1"], json!(["C_11.p", "Rf.n"]));
    assert_eq!(plan["samples"], 2001);
    near(read(&plan, &run.step()?, r#"I["Rf"]"#), 1.2, 1e-12);
    let f = last(&mut run)?;
    near(f["time"].as_f64().unwrap(), 0.02, 1e-14);
    Ok(())
}

#[test]
fn q12_affine_delay_and_rates() -> Result<()> {
    let mut d = doc(json!([
        part("V", "Voltage", "x", "0", 1.),
        part("R", "R", "x", "0", 1e3)
    ]));
    let e = &mut d["experiment"];
    e["controls"] = json!([
        {"id":"sum","type":"Sum","inputs":["half"],"bias":1.},
        {"id":"half","type":"Gain","inputs":["sum"],"gain":0.5}
    ]);
    let (mut r, p) = run(&d)?;
    near(read(&p, &r.step()?, r#"Y["sum"]"#), 2., 1e-12);
    d["experiment"]["controls"][1]["gain"] = json!(1.);
    assert!(run(&d).err().unwrap().to_string().contains("sum"));
    d["experiment"]["controls"] = json!([
        {"id":"y","type":"Sum","inputs":["old"],"bias":1.},
        {"id":"old","type":"UnitDelay","inputs":["y"],"initial":0.},
        {"id":"slow","type":"ZOH","period":2e-5,"inputs":["y"]},
        {"id":"plant","type":"StateSpace","inputs":["V[\"x\",\"0\"]"],"a":-1000.,"b":1000.,"c":1.,"d":0.}
    ]);
    let (mut r, p) = run(&d)?;
    // 终点仅提交物理状态，不再启动新的控制任务。
    for step in 0..=100 {
        let k = step.min(99);
        let f = r.step()?;
        near(read(&p, &f, r#"Y["y"]"#), k as f64 + 1., 1e-10);
        near(read(&p, &f, r#"Y["slow"]"#), (k / 2 * 2 + 1) as f64, 1e-10);
        near(
            read(&p, &f, r#"Y["plant"]"#),
            1. - (-0.01 * k as f64).exp(),
            1e-12,
        );
    }
    Ok(())
}
#[test]
fn q09_phase_dead_time_and_sensor_control() -> Result<()> {
    let mut d = doc(
        json!([part("bias","Voltage","vb","0",0.35),part("source","Voltage","a","0",10.),part("r","R","b","0",1e3),
        {"id":"S1","type":"Switch","p":"a","n":"b","drive":"hi"},
        {"id":"S2","type":"Switch","p":"b","n":"0","drive":"lo"}]),
    );
    let e = &mut d["experiment"];
    e["controls"] = json!([{"id":"cmd","type":"Gain","inputs":["V[\"vb\",\"0\"]"],"gain":1.}]);
    e["drives"] = json!([{"id":"hi","frequency":1e5,"control":"cmd","phase":0.2,"deadTime":1e-7},{"id":"lo","frequency":1e5,"control":"cmd","phase":0.2,"deadTime":1e-7,"inverted":true}]);
    e["endTime"] = json!(2e-5);
    e["samplePeriod"] = json!(1e-7);
    let (mut run1, p) = run(&d)?;
    for i in 0..=199 {
        let f = run1.step()?;
        let a = read(&p, &f, r#"G["hi"]"#);
        let b = read(&p, &f, r#"G["lo"]"#);
        assert_eq!(
            a,
            if (21..55).contains(&(i % 100)) {
                1.
            } else {
                0.
            }
        );
        assert_eq!(
            b,
            if (20..56).contains(&(i % 100)) {
                0.
            } else {
                1.
            }
        );
    }
    d["experiment"]["drives"].as_array_mut().unwrap().pop();
    assert!(run(&d).is_err());
    Ok(())
}
#[test]
fn q06_linear_dynamics_and_dependent_sources() -> Result<()> {
    for (kind, dc) in [("C", false), ("L", false), ("L", true)] {
        let mut d = doc(json!([
            part("a", "Voltage", "x", "0", 1.),
            part("r", "R", "x", "y", 10.),
            part("z", kind, "y", "0", if kind == "C" { 1e-5 } else { 1e-3 })
        ]));
        if dc {
            d["experiment"]["initialization"] = json!("dc");
        }
        let (mut r, p) = run(&d)?;
        for i in 0..=100 {
            let f = r.step()?;
            let u = if dc { 0. } else { (-0.1 * i as f64).exp() };
            let exact = if kind == "C" { 1. - u } else { u };
            near(read(&p, &f, r#"V["y","0"]"#), exact, 1e-6 + exact * 1e-5);
        }
    }
    let d = doc(
        json!([part("s","Voltage","in","0",2.),part("r","R","in","0",1e3),
        {"id":"v","type":"VCVS","p":"a","n":"0","value":3,"controlP":"in","controlN":"0"},
        {"id":"g","type":"VCCS","p":"0","n":"b","value":0.001,"controlP":"a","controlN":"0"},part("b1","R","b","0",1e3),
        {"id":"h","type":"CCVS","p":"c","n":"0","value":-1000.,"controlBranch":"s"},
        {"id":"f","type":"CCCS","p":"d","n":"0","value":4.,"controlBranch":"s"},part("d1","R","d","0",1e3)]),
    );
    let (mut r, p) = run(&d)?;
    let f = r.step()?;
    for (node, y) in [("a", 6.), ("b", 6.), ("c", 2.), ("d", 8.)] {
        near(read(&p, &f, &format!("V{}", json!([node, "0"]))), y, 1e-12);
    }
    Ok(())
}
