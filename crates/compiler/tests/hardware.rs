//! 让真实电路、实例输入和 C2 计数器共同前进，不用合成的控制事件代替硬件轨迹。
use anyhow::Result;
use ddea_compiler::CircuitRun;
use ddea_project::{Project, prepare_input, read_project};
use serde_json::{Value, json};
use std::path::Path;

const PS: u64 = 100_000;

fn project(ticks: u64) -> Result<Project> {
    let mut p = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/joint/m3.ddec"),
    )?;
    let e = &mut p.document["experiment"];
    e.as_object_mut().unwrap().remove("step");
    e["samplePeriod"] = json!(1e-7);
    e["endTime"] = json!(ticks as f64 / 1e7);
    e["coupling"]["measurements"][0]["initial"] = json!(15.);
    Ok(p)
}

fn drive(p: &mut Project) -> &mut Value {
    &mut p.document["experiment"]["coupling"]["drivers"][0]
}

fn start(p: &Project) -> Result<(CircuitRun, Value)> {
    let (root, s) = prepare_input(p)?;
    CircuitRun::start(&s, &root)
}

fn events(v: &Value) -> &[Value] {
    v["events"].as_array().unwrap()
}
fn event<'a>(v: &'a Value, source: &str) -> &'a Value {
    events(v)
        .iter()
        .find(|e| e["source"] == source)
        .unwrap_or_else(|| panic!("第 {} 帧缺少 {source}，现有事件 {}", v["seq"], v["events"]))
}

fn value(p: &Value, v: &Value, id: &str) -> f64 {
    let i = p["channels"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["id"] == id)
        .unwrap();
    v["values"][i].as_f64().unwrap()
}

#[test]
fn uc20_adc_isr_shadow_registers_and_rejection() -> Result<()> {
    let p = project(400)?;
    let (root, s) = prepare_input(&p)?;
    let (mut run, plan) = CircuitRun::start(&s, &root)?;
    let (mut retry, _) = CircuitRun::with_rejection(&s, &root)?;
    let mut calls = 0;
    let mut writes = Vec::new();
    let mut raw = 0.;
    let mut adc = 0.;
    let mut duty = 0.5;
    let mut calculated = 0.;
    let mut integral = 0.;
    for k in 0..=400_u64 {
        let frame = run.step()?;
        assert_eq!(frame, retry.step()?);
        let get = |id| value(&plan, &frame, id);
        let row = |id| event(&frame, id);
        if k == 400 {
            assert!(
                frame["done"] == true && events(&frame).iter().all(|e| e.get("tick").is_none())
            );
            break;
        }
        let phase = k % 100;
        let start = k - phase;
        for e in events(&frame).iter().filter(|e| e.get("tick").is_some()) {
            assert_eq!(e["tick"], k * PS);
            if e["drive"] == "duty" {
                assert_eq!(e["hardwareTick"], k);
            }
        }
        match phase {
            0 => {
                assert_eq!(row("pwm.load")["right"], (duty * 100_f64).round() as u64);
                assert_eq!(row("adc.trigger")["right"], 1);
            }
            1 => {
                raw = get(r#"V["out","0"]"#);
                assert!((row("adc.latch")["sample"].as_f64().unwrap() - raw).abs() < 1e-10);
            }
            3 => {
                let code = (raw / 24. * 4095.).round() as u64;
                adc = code as f64 / 4095. * 24.;
                assert_eq!(row("adc.ready")["code"], code);
                let isr = row("isr.start");
                assert_eq!(isr["sourceTick"], start);
                assert_eq!(isr["deadlineTick"], start + 100);
                assert_eq!(isr["dtTicks"], 100);
                assert_eq!(isr["writeTick"], start + 11);
                assert_eq!(isr["missedDeadline"], false);
                let sample = row("control.sample");
                assert_eq!(sample["drive"], "duty");
                assert_eq!(sample["sourceTick"], start);
                assert_eq!(sample["path"], json!(["ctrl_pi"]));
                assert!((sample["inputs"]["measurement"].as_f64().unwrap() - adc).abs() < 1e-12);
                integral += 1e-4 * (15. - adc);
                calculated = 0.5 + 0.01 * (15. - adc) + integral;
                assert!((sample["outputs"]["duty"].as_f64().unwrap() - calculated).abs() < 1e-12);
                let pi = row("controller.out");
                assert_eq!(pi["sequence"], calls);
                assert_eq!(pi.as_object().unwrap().len(), 11);
                assert!((pi["state"]["integral"].as_f64().unwrap() - integral).abs() < 1e-12);
                calls += 1;
            }
            11 => {
                duty = calculated;
                writes.push(k);
                let write = row("isr.write");
                assert_eq!(write["sourceTick"], start);
                assert_eq!(write["shadow"], (duty * 100.).round() as u64);
            }
            _ => {}
        }
        assert!((get(r#"Y["measurement"]"#) - adc).abs() < 1e-12);
        assert!((get(r#"Y["duty"]"#) - duty).abs() < 1e-12);
        assert_eq!(get(r#"Y["reference"]"#), if k < 3 { 0. } else { 15. });
        assert_eq!(
            events(&frame)
                .iter()
                .any(|e| e["source"] == "control.sample"),
            phase == 3
        );
    }
    assert_eq!(calls, 4);
    assert_eq!(writes, [11, 111, 211, 311]);
    println!("ADC 在 3、103、203、303 启动算法，影子写入 {writes:?}，拒步前后逐帧相同。");
    Ok(())
}

fn complementary(p: &mut Project) {
    p.document["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id":"Q2","type":"Switch","p":"sw","n":"0","model":"buck-model.json","drive":"low"
        }));
    drive(p)["lowDrive"] = json!("low");
}

#[test]
fn uc20_two_hardware_clocks_and_mixed_scheduler() -> Result<()> {
    for both in [false, true] {
        let mut p = read_project(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/control/unified/joint/dual.ddec"),
        )?;
        let mut m3 = project(100)?;
        let b = &mut p.document["experiment"]["coupling"];
        // A 的物理 ADC 读电压，B 的物理 ADC 读电流。其余信号跟随同次锁存。
        for sensor in b["measurements"].as_array_mut().unwrap() {
            if sensor["portId"] == "currentA" && both {
                *sensor = json!({"portId":"currentA","kind":"stimulus","initial":1});
            } else if sensor["portId"] == "measurementB" {
                *sensor = json!({"portId":"measurementB","kind":"stimulus","initial":12});
            }
        }
        for d in b["drivers"].as_array_mut().unwrap() {
            let a = d["id"] == "dutyA";
            if !both && a {
                continue;
            }
            let mut config = drive(&mut m3).clone();
            for key in ["id", "dutyPort", "enablePort"] {
                config[key] = d[key].clone();
            }
            config["adc"]["portId"] = json!(if a { "measurementA" } else { "currentB" });
            config["tickSeconds"] = json!(if a { 1e-7 } else { 5e-8 });
            *d = config;
        }
        let (mut run, _) = start(&p)?;
        p.document["instances"].as_array_mut().unwrap().reverse();
        p.document["experiment"]["coupling"]["drivers"]
            .as_array_mut()
            .unwrap()
            .reverse();
        let (mut reordered, _) = start(&p)?;
        let (mut a, mut b) = (0, 0);
        loop {
            let frame = run.step()?;
            assert_eq!(frame, reordered.step()?);
            for s in events(&frame)
                .iter()
                .filter(|e| e["source"] == "control.sample")
            {
                if s["path"] == json!(["ctrlA"]) {
                    assert_eq!(
                        s["tick"],
                        a * 10_000_000_u64 + if both { 300_000 } else { 0 }
                    );
                    if both {
                        assert_eq!(s["dtTicks"], 100);
                        assert_eq!(s["drive"], "dutyA");
                        assert_eq!(s["inputs"]["current"], 1.);
                    } else {
                        assert!(s.get("hardwareTick").is_none());
                    }
                    a += 1;
                } else {
                    assert_eq!(s["path"], json!(["ctrlB"]));
                    assert_eq!(s["tick"], b * 10_000_000_u64 + 150_000);
                    assert_eq!(s["dtTicks"], 200);
                    assert_eq!(s["drive"], "dutyB");
                    assert_eq!(s["inputs"]["measurement"], 12.);
                    b += 1;
                }
            }
            if frame["done"] == true {
                break;
            }
        }
        assert_eq!(a, b);
        assert!(a > 7);
    }
    Ok(())
}

#[test]
fn uc22_left_right_adc_and_overlap() -> Result<()> {
    for side in ["left", "right"] {
        let mut p = project(55)?;
        let adc = &mut drive(&mut p)["adc"];
        adc["windowTicks"] = json!(50);
        adc["side"] = json!(side);
        adc["rounding"] = json!("floor");
        p.document["experiment"]["coupling"]["measurements"][1]["p"] = json!("sw");
        let (mut run, plan) = start(&p)?;
        let mut raw = 0.;
        for k in 0..=52 {
            let frame = run.step()?;
            if k == 50 {
                let e = event(&frame, "adc.latch");
                assert!(e["left"].as_f64().unwrap() > 23.);
                assert!(e["right"].as_f64().unwrap() < 0.);
                assert_eq!(e["sample"], e[side]);
                raw = e[side].as_f64().unwrap();
            }
            if k == 52 {
                let e = event(&frame, "adc.ready");
                assert_eq!(e["sample"], raw);
                assert_eq!(e["code"], (raw.max(0.) / 24. * 4095.).floor() as u64);
                assert_eq!(e["saturated"], side == "right");
                assert_eq!(
                    event(&frame, "control.sample")["inputs"]["measurement"],
                    e["right"]
                );
            } else {
                assert_eq!(value(&plan, &frame, r#"Y["measurement"]"#), 0.);
            }
        }
    }
    // 老转换完成和下一次零窗口采样同刻，不能把新原始值误写到老请求。
    for delay in [100, 101] {
        let mut p = project(202)?;
        let adc = &mut drive(&mut p)["adc"];
        adc["windowTicks"] = json!(0);
        adc["conversionTicks"] = json!(delay);
        let (mut run, _) = start(&p)?;
        let first = run.step()?;
        let raw = event(&first, "adc.latch")["sample"].clone();
        for k in 1..=200 {
            let f = run.step()?;
            if k == 100 && delay == 101 {
                event(&f, "adc.drop");
            }
            if k == delay {
                assert_eq!(event(&f, "adc.ready")["sample"], raw);
                assert_eq!(event(&f, "control.sample")["sourceTick"], 0);
                if delay == 100 {
                    assert_eq!(event(&f, "adc.latch")["sourceTick"], 100);
                    assert_ne!(event(&f, "adc.latch")["sample"], raw);
                }
            }
        }
    }
    Ok(())
}

#[test]
fn uc22_complementary_gates_fault_swallowed_pulse_and_version() -> Result<()> {
    let mut p = project(125)?;
    complementary(&mut p);
    let d = drive(&mut p);
    d["deadTicks"] = json!(4);
    d["initialDuty"] = json!(0.98);
    d["isr"]["writeDelayTicks"] = json!(500);
    d["periodWrites"] = json!([
        {"tick":99,"periodTicks":8,"compareTicks":0},
        {"tick":107,"periodTicks":9,"compareTicks":2}
    ]);
    p.document["experiment"]["faults"] = json!([
        {"time":0.0000004,"drive":"duty","active":true},
        {"time":0.0000008,"drive":"duty","active":false}
    ]);
    let (mut run, plan) = start(&p)?;
    for k in 0..125 {
        let f = run.step()?;
        let high = value(&plan, &f, r#"G["duty"]"#) == 1.;
        let low = value(&plan, &f, r#"G["low"]"#) == 1.;
        assert!(!(high && low));
        assert_eq!(high, (12..98).contains(&k), "第 {k} 拍高管错误");
        // tick 98 开始的低管待开通仅在旧版本有效，变频后必须重新计时。
        assert_eq!(
            low,
            matches!(k,104..=107|114..=116|123..=124),
            "第 {k} 拍低管错误"
        );
        if matches!(k, 0 | 100 | 108 | 117) {
            let load = event(&f, "pwm.load");
            let (version, period) = match k {
                0 => (0, 100),
                100 => (1, 8),
                _ => (2, 9),
            };
            assert_eq!(load["lowDrive"], "low");
            assert_eq!(load["version"], version);
            assert_eq!(load["period"], period);
            event(&f, "adc.trigger");
        }
    }
    Ok(())
}

#[test]
fn uc22_alignment_count_limits_and_write_conflict() -> Result<()> {
    let mut p = project(110)?;
    drive(&mut p)["initialDuty"] = json!(0.995);
    assert!(start(&p).is_err());
    for load in ["peak", "zeroAndPeak", "zero"] {
        drive(&mut p)["alignment"] = json!("center");
        drive(&mut p)["initialDuty"] = json!(1.);
        drive(&mut p)["loadPoint"] = json!(load);
        let (mut run, _) = start(&p)?;
        let mut times = vec![];
        for k in 0..=100 {
            let f = run.step()?;
            if k == 3 {
                assert_eq!(
                    event(&f, "isr.start")["deadlineTick"],
                    if load == "zero" { 100 } else { 50 }
                );
            }
            if k == 11 {
                assert_eq!(event(&f, "isr.write")["shadow"], 27);
            }
            if events(&f).iter().any(|e| e["source"] == "pwm.load") {
                times.push(k);
            }
        }
        let expected = match load {
            "zero" => vec![0, 100],
            "peak" => vec![50],
            _ => vec![0, 50, 100],
        };
        assert_eq!(times, expected);
    }
    drive(&mut p)["periodWrites"] = json!([{"tick":5,"periodTicks":101,"compareTicks":5}]);
    assert!(start(&p).is_err());
    drive(&mut p)["periodWrites"] = json!([{"tick":11,"periodTicks":80,"compareTicks":5}]);
    let conflict = start(&p).and_then(|(mut run, _)| {
        for _ in 0..=11 {
            run.step()?;
        }
        Ok(())
    });
    assert!(conflict.is_err(), "不能同刻双写影子寄存器");
    Ok(())
}

#[test]
fn uc22_record_stride_cannot_skip_peripherals_or_preserve_cancelled_work() -> Result<()> {
    let mut p = project(400)?;
    let (mut abandoned, _) = start(&p)?;
    for _ in 0..5 {
        abandoned.step()?;
    }
    drop(abandoned);
    let (mut fine, _) = start(&p)?;
    p.document["experiment"]["samplePeriod"] = json!(1e-5);
    let (mut coarse, _) = start(&p)?;
    let mut expected = vec![];
    for tick in 0..=400 {
        let f = fine.step()?;
        expected.extend_from_slice(events(&f));
        if tick % 100 == 0 {
            let g = coarse.step()?;
            assert_eq!(g["values"], f["values"]);
            assert_eq!(events(&g), expected);
            expected.clear();
        }
    }
    Ok(())
}

#[test]
fn uc20_three_load_boundaries_and_busy_policies() -> Result<()> {
    for (delay, load) in [(96, 100), (97, 200), (98, 200)] {
        let mut p = project(201)?;
        drive(&mut p)["isr"]["writeDelayTicks"] = json!(delay);
        let (mut run, _) = start(&p)?;
        for k in 0..=200 {
            let frame = run.step()?;
            if k == 3 {
                assert_eq!(event(&frame, "isr.start")["missedDeadline"], delay >= 97);
            }
            if k == delay + 3 {
                assert_eq!(event(&frame, "isr.write")["shadow"], 53);
            }
            if k % 100 == 0 {
                assert_eq!(
                    event(&frame, "pwm.load")["right"],
                    if k < load { 50 } else { 53 }
                );
            }
            if delay == 97 && k == 100 {
                let i = |id: &str| {
                    events(&frame)
                        .iter()
                        .position(|e| e["source"] == id)
                        .unwrap()
                };
                assert!(i("pwm.load") < i("isr.write"));
            }
        }
    }
    for policy in ["drop", "coalesce"] {
        let mut p = project(504)?;
        drive(&mut p)["isr"] = json!({"writeDelayTicks":250,"busy":policy});
        p.document["experiment"]["coupling"]["measurements"][0]["changes"] = json!([
            {"time":0.000023,"value":17.},{"time":0.000047,"value":19.}
        ]);
        let (mut run, _) = start(&p)?;
        let mut trace = vec![];
        let mut skipped = 0;
        for k in 0..=503_u64 {
            let frame = run.step()?;
            for e in events(&frame) {
                match e["source"].as_str().unwrap() {
                    "isr.start" => {
                        assert_eq!(e["missedDeadline"], true);
                        trace.push((
                            k,
                            e["sourceTick"].as_u64().unwrap(),
                            e["dtTicks"].as_u64().unwrap(),
                        ));
                        let sample = event(&frame, "control.sample");
                        let expected = if e["sourceTick"].as_u64().unwrap() >= 300 {
                            17.
                        } else {
                            15.
                        };
                        assert_eq!(sample["inputs"]["reference"], expected);
                    }
                    "isr.drop" | "isr.coalesce" => {
                        skipped += 1;
                        assert_eq!(e["right"], skipped);
                    }
                    _ => {}
                }
            }
        }
        if policy == "drop" {
            assert_eq!(trace, [(3, 0, 100), (303, 300, 300)]);
            assert_eq!(skipped, 4);
        } else {
            assert_eq!(trace, [(3, 0, 100), (253, 200, 250), (503, 400, 250)]);
            assert_eq!(skipped, 2);
        }
    }
    Ok(())
}
