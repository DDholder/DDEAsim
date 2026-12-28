//! UC23–24 用受控回调核对真实联合调度。加载和执行 DLL 另由隔离进程专项验证。
use anyhow::Result;
use ddea_app::native_circuit::{NativeCircuit, validate};
use ddea_compiler::{CircuitRun, compile, feedback::FeedbackRun, preflight};
use ddea_project::{Project, prepare_input, read_project};
use serde_json::{Value, json};
use std::{cell::Cell, path::Path};

fn fixture(name: &str) -> Result<Project> {
    let mut p = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/control/unified/joint")
            .join(format!("{name}.ddec")),
    )?;
    let exp = &mut p.document["experiment"];
    exp.as_object_mut().unwrap().remove("step");
    exp["endTime"] = json!(100e-6);
    Ok(p)
}

fn vectors(name: &str) -> Value {
    let mut v = json!({"format":"ddea.cblock-input/1","circuit":{"relativePath":format!("{name}.ddec")},
        "instances":[{"path":["ctrl_pi"],"side":"left","trigger":"periodic","periodTicks":10_000_000,
        "bindings":{"inputs":{"ref":"reference","feedback":"measurement"},"outputs":{"cmd":"duty","on":"enable"}}}]});
    if name == "dual" {
        let a = &mut v["instances"][0];
        a["path"] = json!(["ctrlA"]);
        a["bindings"]["inputs"] =
            json!({"ref":"reference","feedback":["measurement","current"],"fault":"reset"});
        let mut b = a.clone();
        b["path"] = json!(["ctrlB"]);
        v["instances"].as_array_mut().unwrap().push(b);
    }
    v
}

fn reply(row: &Value, duty: f64) -> Value {
    let mut event = row.clone();
    event["source"] = json!("cblock.step");
    event["callCount"] = json!(row["sequence"].as_u64().unwrap() + 1);
    event["eventTime"] = json!(row["tick"].as_u64().unwrap() as f64 / 1e12);
    event["outputs"] = json!({"cmd":duty,"on":if row["reset"]==true {0.} else {1.},"other":[1,2]});
    event
}

fn rows<'a>(events: &'a [Value], name: &'a str) -> impl Iterator<Item = &'a Value> {
    events.iter().filter(move |e| e["source"] == name)
}

#[test]
fn uc23_two_instances_share_measurements_not_commands_or_reset() -> Result<()> {
    let (root, s) = prepare_input(&fixture("dual")?)?;
    let config = vectors("dual");
    validate(&s, &config)?;
    let calls = Cell::new(0);
    let mut run = NativeCircuit::new(&s, &root, &config, |row| {
        calls.set(calls.get() + 1);
        let duty = if row["path"][0] == "ctrlA" {
            0.25
        } else {
            0.75
        };
        Ok(reply(row, duty))
    })?;
    assert_eq!(calls.get(), 0);
    assert_eq!(run.steps(), 21);
    let mut events = Vec::new();
    for i in 1..=run.steps() {
        let frame = run.step()?;
        assert_eq!(frame["s"], i);
        assert_eq!(frame["microstep"], 0);
        assert_eq!(frame.as_object().unwrap().len(), 7);
        assert_eq!(frame["values"][r#"Y["dutyA"]"#], 0.25);
        assert_eq!(frame["values"][r#"Y["dutyB"]"#], 0.75);
        assert_eq!(frame["units"][r#"I["LA"]"#], "A");
        events.extend_from_slice(frame["events"].as_array().unwrap());
    }
    assert_eq!(calls.get(), 20);
    assert!(run.step().is_err());
    assert_eq!(calls.get(), 20);
    for (id, drive, duty, reset) in [("ctrlA", "dutyA", 0.25, 3), ("ctrlB", "dutyB", 0.75, 6)] {
        let calls = rows(&events, "cblock.step")
            .filter(|e| e["path"][0] == id)
            .collect::<Vec<_>>();
        let builtin = rows(&events, "control.sample")
            .filter(|e| e["path"][0] == id)
            .collect::<Vec<_>>();
        assert_eq!((calls.len(), builtin.len()), (10, 10));
        for (i, (e, sample)) in calls.iter().zip(builtin).enumerate() {
            assert_eq!(e["sequence"], i);
            assert_eq!(e["callCount"], i + 1);
            assert_eq!(e["tick"], i * 10_000_000);
            assert_eq!(e["dtTicks"], 10_000_000);
            assert_eq!(e["reset"], i == reset);
            assert_eq!(e["inputs"]["fault"], sample["inputs"]["reset"]);
            assert_eq!(
                e["inputs"]["feedback"],
                json!([sample["inputs"]["measurement"], sample["inputs"]["current"]])
            );
            assert_eq!(e["referenceOutputs"]["cmd"], sample["outputs"]["duty"]);
            assert_eq!(e["referencePorts"]["on"], "enable");
            assert_eq!(e["outputs"]["cmd"], duty);
            assert_eq!(e["outputs"]["other"], json!([1, 2]));
        }
        assert_ne!(calls[0]["referenceOutputs"]["cmd"], duty);
        let loads = rows(&events, "pwm.load")
            .filter(|e| e["drive"] == drive)
            .collect::<Vec<_>>();
        assert_eq!(loads[0]["right"], 50.);
        assert_eq!(loads[1]["right"], 100. * duty);
        let gate = format!("gate.{drive}");
        let falling = rows(&events, &gate)
            .find(|e| e["right"] == 0. && e["eventTime"].as_f64().unwrap() > 10e-6)
            .unwrap();
        assert!((falling["eventTime"].as_f64().unwrap() - (1. + duty) / 100_000.).abs() < 1e-17);
        assert!(
            !rows(&events, &gate)
                .any(|e| e["right"] == 1. && e["eventTime"] == reset as f64 / 100_000.)
        );
    }
    Ok(())
}

#[test]
fn uc23_only_started_interrupts_call_firmware_and_drive_the_shadow() -> Result<()> {
    let mut p = fixture("m3")?;
    let exp = &mut p.document["experiment"];
    exp["coupling"]["drivers"][0]["isr"]["writeDelayTicks"] = json!(250);
    exp["samplePeriod"] = json!(50e-6);
    let (root, s) = prepare_input(&p)?;
    for trigger in ["edge", "periodic"] {
        let mut config = vectors("m3");
        config["instances"][0]["trigger"] = json!(trigger);
        let mut run = NativeCircuit::new(&s, &root, &config, |row| Ok(reply(row, 0.2)))?;
        let mut events = Vec::new();
        for i in 0..run.steps() {
            let frame = run.step()?;
            let frame_events = frame["events"].as_array().unwrap();
            if i == 0 {
                assert_eq!(rows(frame_events, "cblock.step").count(), 0);
            }
            if i == 1 {
                assert_eq!(rows(frame_events, "cblock.step").count(), 2);
            }
            events.extend_from_slice(frame_events);
        }
        assert_eq!(rows(&events, "adc.ready").count(), 10);
        assert_eq!(rows(&events, "isr.drop").count(), 6);
        let calls = rows(&events, "cblock.step").collect::<Vec<_>>();
        assert_eq!(calls.len(), 4);
        let first = if trigger == "edge" { 0 } else { 10_000_000 };
        for (i, e) in calls.iter().enumerate() {
            assert_eq!(e["tick"], (3 + i * 300) * 100_000);
            assert_eq!(e["dtTicks"], if i == 0 { first } else { 30_000_000 });
            assert_eq!(e["sequence"], i);
            let sample = rows(&events, "control.sample").nth(i).unwrap();
            assert_eq!(e["inputs"]["feedback"], sample["inputs"]["measurement"]);
        }
        assert!(rows(&events, "isr.write").all(|e| e["shadow"] == 20));
        let load = rows(&events, "pwm.load").nth(3).unwrap();
        assert_eq!(load["right"], 20);
        assert!(rows(&events, "gate.duty").any(|e| e["right"] == 0. && e["eventTime"] == 32e-6));
    }
    Ok(())
}

#[test]
fn uc23_rejected_trials_and_real_roots_do_not_call_external_control() -> Result<()> {
    for name in ["m2", "m3"] {
        let mut p = fixture(name)?;
        // V02 理想截面每周期在 8 µs 归零。M3 取 ADC 的实际转换值作参考。
        p.document["instances"][0]["overrides"]["bias"] = json!(0.4);
        let coupling = &mut p.document["experiment"]["coupling"];
        coupling["drivers"][0]["initialDuty"] = json!(0.4);
        if name == "m3" {
            coupling["measurements"][0]["initial"] = json!(2048. / 4095. * 24.);
        }
        for part in p.document["components"].as_array_mut().unwrap() {
            part.as_object_mut().unwrap().remove("model");
            if part["id"] == "L1" {
                part["initialCurrent"] = json!(0.);
            }
            if part["id"] == "C1" {
                *part = json!({"id":"clamp","type":"Voltage","p":"out","n":"0","value":12.});
            }
        }
        let (root, s) = prepare_input(&p)?;
        let (mut builtin, _) = CircuitRun::start(&s, &root)?;
        let mut rejected = FeedbackRun::with_rejection(&s, &root)?;
        let mut normal = FeedbackRun::new(&s, &root)?;
        let mut calls = Vec::new();
        let mut regular = Vec::new();
        let mut roots = 0;
        for i in 0..11 {
            let unmodified = builtin.step()?;
            let frame = rejected.step(&mut |_, tick, _, _| {
                calls.push(tick);
                Ok(None)
            })?;
            let reference = normal.step(&mut |_, tick, _, _| {
                regular.push(tick);
                Ok(None)
            })?;
            assert_eq!(frame, reference);
            assert_eq!(frame, unmodified);
            for e in frame["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["kind"] == "root")
            {
                assert_eq!(e["source"], "D1");
                assert!(
                    (e["eventTime"].as_f64().unwrap() - (10. * i as f64 - 2.) * 1e-6).abs() < 1e-9
                );
                roots += 1;
            }
        }
        assert_eq!(roots, 10);
        assert_eq!(calls.len(), 10);
        assert_eq!(calls, regular);
    }
    Ok(())
}

#[test]
fn uc23_m3_engineering_diode_releases_under_a_voltage_clamp() -> Result<()> {
    let mut p = fixture("m3")?;
    p.document["instances"][0]["overrides"]["bias"] = json!(0.2);
    for part in p.document["components"].as_array_mut().unwrap() {
        if part["id"] == "L1" {
            part["initialCurrent"] = json!(0.);
        }
        if part["id"] == "C1" {
            *part = json!({"id":"clamp","type":"Voltage","p":"out","n":"0","value":12.});
        }
    }
    let (root, s) = prepare_input(&p)?;
    let (mut run, _) = CircuitRun::start(&s, &root)?;
    let mut native = NativeCircuit::new(&s, &root, &vectors("m3"), |row| Ok(reply(row, 0.2)))?;
    for i in 0..11 {
        let frame = run.step()?;
        let comparison = native.step()?;
        let raw = frame["events"].as_array().unwrap();
        let actual = comparison["events"].as_array().unwrap();
        let expected_roots: Vec<_> = raw.iter().filter(|e| e["kind"] == "root").collect();
        let roots: Vec<_> = actual.iter().filter(|e| e["kind"] == "root").collect();
        assert_eq!(roots, expected_roots);
        if i > 0 {
            assert_eq!(roots.len(), 1);
            assert_eq!(roots[0]["source"], "D1");
            assert_eq!(roots[0]["after"], "Off");
        }
    }
    Ok(())
}

#[test]
fn uc24_after_accepted_call_physical_failure_is_terminal() -> Result<()> {
    let mut p = fixture("m2")?;
    // 零时刻同步初值为关断，10 µs 首次装载时理想开关会短接直流电源。
    let doc = &mut p.document;
    doc["experiment"]["coupling"]["drivers"][0]["initialDuty"] = json!(0.);
    let q = doc["components"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|q| q["id"] == "Q1")
        .unwrap();
    q.as_object_mut().unwrap().remove("model");
    q["n"] = json!("0");
    let (root, s) = prepare_input(&p)?;
    let config = vectors("m2");
    let calls = Cell::new(0);
    validate(&s, &config)?;
    compile(&s, &root)?;
    preflight(&s, &root)?;
    let mut run = NativeCircuit::new(&s, &root, &config, |row| {
        calls.set(calls.get() + 1);
        Ok(reply(row, 0.25))
    })?;
    assert_eq!(calls.get(), 0);
    let first = run.step()?;
    assert_eq!(first["s"], 1);
    assert_eq!(calls.get(), 1);
    let reason = run.step().unwrap_err().to_string();
    let (mut builtin, _) = CircuitRun::start(&s, &root)?;
    builtin.step()?;
    assert_eq!(reason, builtin.step().unwrap_err().to_string());
    assert_eq!(calls.get(), 2);
    assert!(run.step().unwrap_err().to_string().contains("不得重试"));
    assert_eq!(calls.get(), 2);
    Ok(())
}

#[test]
fn uc24_invalid_bindings_and_callback_errors_are_not_retried() -> Result<()> {
    let (root, s) = prepare_input(&fixture("m2")?)?;
    for (pointer, value) in [
        ("/path", json!(["unknown"])),
        ("/periodTicks", json!(100)),
        ("/side", json!("right")),
        ("/trigger", json!("edge")),
        ("/bindings/inputs/ref", json!("duty")),
        ("/bindings/inputs/feedback", json!(["measurement", "bad"])),
        ("/bindings/outputs", json!({"cmd":"duty"})),
        ("/bindings/outputs/on", json!("duty")),
    ] {
        let mut config = vectors("m2");
        *config["instances"][0].pointer_mut(pointer).unwrap() = value;
        assert!(validate(&s, &config).is_err(), "错误接受 {pointer}");
    }
    let calls = Cell::new(0);
    let mut run = NativeCircuit::new(&s, &root, &vectors("m2"), |_| {
        calls.set(calls.get() + 1);
        anyhow::bail!("固件调用失败")
    })?;
    assert!(run.step().unwrap_err().to_string().contains("固件调用失败"));
    assert!(run.step().is_err());
    assert_eq!(calls.get(), 1);
    Ok(())
}
