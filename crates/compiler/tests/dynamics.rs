//! 使用独立状态方程同时核对旧 V06 与统一联合执行夹具。
use anyhow::Result;
use ddea_compiler::CircuitRun;
use ddea_control::unified::Machine;
use ddea_project::{prepare_input, read_project};
use serde_json::{Value, json};
use std::path::Path;

fn fixture(r: f64, feedback: &str) -> Result<(std::path::PathBuf, Value)> {
    let mut project = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec"),
    )?;
    let d = &mut project.document;
    d["experiment"]["workload"]["kind"] = json!("circuit-l1");
    d["experiment"]["feedback"] = json!({"p":feedback,"n":"0"});
    d["experiment"]["observations"] = json!({"version":1,"pairs":[{"p":"out","n":"node_1"}]});
    d["components"].as_array_mut().unwrap().extend([
        json!({"type":"C","id":"C_11","p":"node_1","n":"0","initialVoltage":0,"value":1e-5}),
        json!({"type":"R","id":"Rf","p":"out","n":"node_1","value":r}),
    ]);
    prepare_input(&project)
}

fn joint_fixture(r: f64, p: &str) -> Result<(std::path::PathBuf, Value)> {
    prepare_input(&joint_project(r, p)?)
}

fn joint_project(r: f64, p: &str) -> Result<ddea_project::Project> {
    let mut project = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/joint/buck.ddec"),
    )?;
    let d = &mut project.document;
    d["components"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|v| v["id"] == "Rf")
        .unwrap()["value"] = json!(r);
    feedback(d)["p"] = json!(p);
    Ok(project)
}

fn feedback(d: &mut Value) -> &mut Value {
    d["experiment"]["coupling"]["measurements"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|m| m["portId"] == "measurement")
        .unwrap()
}

// 状态依次为电感电流、输出电压、滤波电压、输入能量、负载及开关损耗。
// 参考解单独积分每个 PWM 区间，包含模型卡给出的反向漏导。
type X = [f64; 5];
fn rhs([i, v, w, _, _]: X, r: f64, load: f64, on: bool) -> X {
    let u = if on {
        24. - 0.01 * i
    } else {
        (-0.7 - 0.01 * (i - 24e-9)) / (1. + 1e-11)
    };
    let source = if on { i } else { (24. - u) * 1e-9 };
    let diode = i - source;
    let branch = (v - w) / r;
    [
        (u - v) / 1e-4,
        (i - v / load - branch) / 220e-6,
        branch / 10e-6,
        source * 24.,
        source * (24. - u) - diode * u + v * v / load + branch * branch * r,
    ]
}
fn rk4(x: X, r: f64, load: f64, on: bool) -> X {
    let step = 1e-7;
    let add = |y: X, h: f64| std::array::from_fn(|i| x[i] + h * y[i]);
    let f = |y| rhs(y, r, load, on);
    let a = f(x);
    let b = f(add(a, step / 2.));
    let c = f(add(b, step / 2.));
    let d = f(add(c, step));
    std::array::from_fn(|i| x[i] + step * (a[i] + 2. * b[i] + 2. * c[i] + d[i]) / 6.)
}
fn pi(integral: &mut f64, v: f64) -> f64 {
    let err = 12. - v;
    let inc = 1e-4 * err;
    let trial = 0.5 + 0.01 * err + *integral + inc;
    if !((trial > 0.95 && inc > 0.) || (trial < 0.05 && inc < 0.)) {
        *integral += inc;
    }
    (0.5 + 0.01 * err + *integral).clamp(0.05, 0.95)
}
fn energy(x: X) -> f64 {
    0.5 * (1e-4 * x[0].powi(2) + 220e-6 * x[1].powi(2) + 1e-5 * x[2].powi(2))
}
#[test]
fn checked_initialization_preserves_plan_and_rejects_wrong_fields() -> Result<()> {
    for (root, snapshot) in [fixture(10., "node_1")?, joint_fixture(10., "node_1")?] {
        let plan = ddea_compiler::compile_static(&snapshot)?;
        for key in ["planDigest", "samples", "channels", "endTime"] {
            let mut wrong = plan.clone();
            wrong[key] = Value::Null;
            let err = CircuitRun::initialize_checked(&snapshot, &root, &wrong)
                .err()
                .expect("不应接受不一致的计划");
            assert!(err.to_string().contains(key));
        }
        let (mut checked, actual) =
            CircuitRun::initialize_checked(&snapshot, &root, &plan)?.accept_initial()?;
        let (mut original, expected) = CircuitRun::start(&snapshot, &root)?;
        assert_eq!(actual, expected);
        for _ in 0..3 {
            assert_eq!(checked.step()?, original.step()?);
        }
    }
    Ok(())
}

#[test]
fn q10_kcl_energy_and_independent_reference() -> Result<()> {
    check_dynamics(fixture)
}

#[test]
fn uc16_joint_kcl_energy_and_independent_reference() -> Result<()> {
    check_dynamics(joint_fixture)
}

fn check_dynamics(make: impl Fn(f64, &str) -> Result<(std::path::PathBuf, Value)>) -> Result<()> {
    for r in [10., 20.] {
        let (root, s) = make(r, "out")?;
        let (mut run, p) = CircuitRun::start(&s, &root)?;
        let mut x = [1., 12., 0., 0., 0.];
        let start = energy(x);
        let mut integral = 0.;
        let mut active = 50;
        let mut peak = [0f64; 2];
        let mut mean = [0.; 2];
        let mut max_kcl = 0f64;
        for k in 0..=2000 {
            let frame = run.step()?;
            let get = |id: &str| {
                let index = p["channels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .position(|c| c["id"] == id)
                    .unwrap();
                frame["values"][index].as_f64().unwrap()
            };
            let state = [
                get(r#"I["L1"]"#),
                get(r#"V["out","0"]"#),
                get(r#"V["node_1","0"]"#),
                0.,
                0.,
            ];
            let ir = get(r#"I["Rf"]"#);
            if k == 0 {
                assert!((ir - 12. / r).abs() < 1e-10);
            }
            assert!((get(r#"V["out","node_1"]"#) - r * ir).abs() < 1e-10);
            for residual in [
                state[0] - get(r#"I["C1"]"#) - get(r#"I["load"]"#) - ir,
                ir - get(r#"I["C_11"]"#),
                get(r#"I["Q1"]"#) + get(r#"I["D1"]"#) - state[0],
                get(r#"I["Vin"]"#) + get(r#"I["Q1"]"#),
            ] {
                max_kcl = max_kcl.max(residual.abs());
                assert!(residual.abs() < 1e-6);
            }
            for (j, y) in [x[2], state[2]].into_iter().enumerate() {
                peak[j] = peak[j].max(y);
                if k > 1900 {
                    mean[j] += y / 100.;
                }
            }
            if k == 2000 {
                let residual = (energy(state) - start - x[3] + x[4]).abs();
                println!(
                    "Rf={r} Ω 峰值 {peak:?} 末段均值 {mean:?} 能量残差 {residual:e} J 最大节点残差 {max_kcl:e} A"
                );
                assert!(residual < 1e-9 + 0.001 * x[3]);
                break;
            }
            let next = (pi(&mut integral, x[1]) * 100.).round() as usize;
            for j in 0..100 {
                x = rk4(x, r, if k < 500 { 12. } else { 6. }, j < active);
                assert!(x[0] > 0., "参考模型超出连续导通范围");
            }
            active = next;
        }
        for [a, b] in [peak, mean] {
            assert!((a - b).abs() < 1e-6 + 0.005 * a.abs());
        }
    }
    Ok(())
}
#[test]
fn q11_feedback_reads_selected_node_and_rejected_trial_is_invisible() -> Result<()> {
    let (root, s) = fixture(10., "node_1")?;
    let (mut run, p) = CircuitRun::start(&s, &root)?;
    let (mut rejected, _) = CircuitRun::with_rejection(&s, &root)?;
    let node = p["channels"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["id"] == r#"V["node_1","0"]"#)
        .unwrap();
    let mut integral = 0.;
    let mut expected = 0.5;
    let mut duty = 0.5;
    let mut calls = 0;
    let mut loaded = 0;
    for k in 0..=2000 {
        let frame = run.step()?;
        assert_eq!(frame, rejected.step()?);
        for e in frame["events"].as_array().unwrap() {
            match e["source"].as_str().unwrap() {
                "adc.latch" => {
                    let v = frame["values"][node].as_f64().unwrap();
                    assert!((v - e["left"].as_f64().unwrap()).abs() < 1e-9);
                    expected = pi(&mut integral, v);
                    if k == 0 {
                        assert!((expected - 0.6212).abs() < 1e-10);
                    }
                }
                "isr.write" => {
                    duty = e["right"].as_f64().unwrap();
                    assert!((duty - expected).abs() < 1e-10);
                    calls += 1;
                }
                "pwm.load" => {
                    assert_eq!(e["right"].as_f64().unwrap(), (duty * 100.).round());
                    loaded += 1;
                }
                _ => {}
            }
        }
    }
    assert_eq!((calls, loaded), (2000, 2000));
    Ok(())
}

fn independent_pi() -> Result<Machine> {
    let mut controller = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/control/unified/independent/buck-controller.ddea"),
    )?;
    let d = &mut controller.document;
    // 独立根没有实例覆盖，显式应用联合夹具中 PI 积分为零的覆盖。
    d["components"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|b| b["id"] == "controller")
        .unwrap()["initialIntegral"] = json!(0.);
    d["experiment"] = json!({
        "workload":{"kind":"control-unified"}, "endTime":0.02,"samplePeriod":0.00001,
        "inputs":{"reference":{"initial":12},"measurement":{"initial":0}}
    });
    let (_, snapshot) = prepare_input(&controller)?;
    Machine::compile(&ddea_project::control_plan(&snapshot)?).map_err(anyhow::Error::msg)
}

fn reading(frame: &Value, plan: &Value, id: &str) -> f64 {
    let index = plan["channels"]
        .as_array()
        .unwrap()
        .iter()
        .position(|v| v["id"] == id)
        .unwrap_or_else(|| panic!("没有通道 {id}"));
    frame["values"][index].as_f64().unwrap()
}

#[test]
fn uc17_joint_feedback_replay_and_rejected_trial() -> Result<()> {
    let (root, s) = joint_fixture(10., "node_1")?;
    let (mut run, plan) = CircuitRun::start(&s, &root)?;
    let (mut rejected, _) = CircuitRun::with_rejection(&s, &root)?;
    let mut replay = independent_pi()?;
    let mut integral = 0.;
    let mut previous = 0.5_f64;
    let (mut writes, mut loads, mut samples) = (0, 0, 0);
    let path = json!(["ctrl_pi"]);
    let mut left = json!({"duty":0.5,"enable":0.});
    for k in 0..=2000_u64 {
        let frame = run.step()?;
        assert_eq!(frame, rejected.step()?, "拒绝试算影响了第 {k} 拍的提交");
        assert_eq!(frame["done"], k == 2000);
        let events = frame["events"].as_array().unwrap();
        let mut seen = vec![];
        let mut expected = vec![];
        for event in events {
            match event["source"].as_str().unwrap() {
                "pwm.load" => {
                    assert_eq!(event["drive"], "duty");
                    assert_eq!(event["right"].as_f64().unwrap(), (previous * 100.).round());
                    loads += 1;
                    seen.push("装载");
                }
                "control.sample" => {
                    let tick = k * 10_000_000;
                    assert_eq!(event["tick"], tick);
                    assert_eq!(event["path"], path);
                    assert_eq!(event["left"], left);
                    assert_eq!(event["right"], event["outputs"]);
                    let v = reading(&frame, &plan, r#"V["node_1","0"]"#);
                    assert!((event["inputs"]["measurement"].as_f64().unwrap() - v).abs() < 1e-9);
                    assert_eq!(
                        event["inputs"]["measurement"],
                        reading(&frame, &plan, r#"Y["measurement"]"#)
                    );
                    assert_eq!(event["inputs"]["reference"], 12.);
                    let duty = pi(&mut integral, v);
                    if k == 0 {
                        assert!((duty - 0.6212).abs() < 1e-10);
                    }
                    assert!((event["outputs"]["duty"].as_f64().unwrap() - duty).abs() < 1e-10);
                    assert_eq!(
                        event["outputs"]["duty"],
                        reading(&frame, &plan, r#"Y["duty"]"#)
                    );
                    assert_eq!(event["outputs"]["enable"], 1.);
                    left.clone_from(&event["right"]);
                    let inputs = serde_json::from_value(event["inputs"].clone())?;
                    expected = replay.fire(tick, &inputs).map_err(anyhow::Error::msg)?;
                    for e in &mut expected {
                        e["path"] = path.clone();
                    }
                    samples += 1;
                    seen.push("采样");
                }
                "isr.write" => {
                    assert_eq!(event["drive"], "duty");
                    assert_eq!(event["left"], previous);
                    assert_eq!(event["right"], left["duty"]);
                    previous = event["right"].as_f64().unwrap();
                    writes += 1;
                    seen.push("写入");
                }
                _ => {}
            }
        }
        let observed = events
            .iter()
            .filter(|e| e["path"] == path && e["source"] != "control.sample")
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(observed, expected, "第 {k} 拍独立回放分歧");
        if k < 2000 {
            assert_eq!(seen, ["装载", "采样", "写入"]);
            assert_eq!(expected.len(), 3);
        } else {
            assert!(seen.is_empty());
        }
    }
    assert_eq!((writes, loads, samples), (2000, 2000, 2000));
    println!(
        "首拍命令 0.6212，2,001 帧，写入 {writes} 次，装载 {loads} 次，{samples} 拍独立回放与拒步结果均一致。"
    );
    Ok(())
}

#[test]
fn uc17_joint_reversed_voltage_and_missing_feedback() -> Result<()> {
    let mut project = joint_project(10., "0")?;
    feedback(&mut project.document)["n"] = json!("node_1");
    let (root, s) = prepare_input(&project)?;
    let (mut run, plan) = CircuitRun::start(&s, &root)?;
    let mut integral = 0.;
    for k in 0..50 {
        let frame = run.step()?;
        let v = reading(&frame, &plan, r#"V["node_1","0"]"#);
        let input = reading(&frame, &plan, r#"Y["measurement"]"#);
        if k > 0 {
            assert!(input < 0.);
        }
        assert!((input + v).abs() < 1e-9);
        assert!((reading(&frame, &plan, r#"Y["duty"]"#) - pi(&mut integral, -v)).abs() < 1e-10);
    }
    let compile = |p: &ddea_project::Project| {
        prepare_input(p).and_then(|(_, s)| ddea_compiler::compile_static(&s))
    };
    feedback(&mut project.document)["n"] = json!("open");
    assert!(compile(&project).is_err());
    feedback(&mut project.document)["n"] = json!("node_1");
    project.document["connections"]
        .as_array_mut()
        .unwrap()
        .retain(|v| v["from"]["portId"] != "measurement");
    assert!(compile(&project).is_err());
    Ok(())
}

#[test]
fn uc17_joint_current_alias_stimulus_ideal_limits_and_protection() -> Result<()> {
    let mut project = joint_project(10., "out")?;
    let dir = tempfile::tempdir()?;
    let source = project.source.parent().unwrap();
    let mut local = read_project(source.join("controller.ddea"))?.document;
    std::fs::copy(
        source.join("buck-model.json"),
        dir.path().join("buck-model.json"),
    )?;
    // 给测量和命令改根别名，本地端口名不变。测电感反向电流。
    for d in [&mut local, &mut project.document] {
        for port in d["ports"].as_array_mut().unwrap() {
            if port["unit"] == "V" {
                port["unit"] = json!("A");
            }
        }
    }
    for b in local["components"].as_array_mut().unwrap() {
        match b["id"].as_str().unwrap() {
            "error" => b["unit"] = json!("A"),
            "controller" => {
                b["ports"][0]["unit"] = json!("A");
                b["min"] = json!(0.);
                b["max"] = json!(1.);
            }
            "enabled" => {
                *b = json!({"id":"enabled","type":"Step","clockId":"sample",
                "stepTime":0.00003,"initialValue":1,"finalValue":0})
            }
            _ => unreachable!(),
        }
    }
    std::fs::write(
        dir.path().join("controller.ddea"),
        serde_json::to_vec(&local)?,
    )?;
    project.source = dir.path().join("root.ddec");
    let d = &mut project.document;
    let alias = |pin: &mut Value| match pin["portId"].as_str().unwrap() {
        "measurement" => pin["portId"] = json!("i_sense"),
        "duty" => pin["portId"] = json!("command"),
        _ => {}
    };
    for pin in d["ports"].as_array_mut().unwrap() {
        alias(pin);
    }
    for link in d["connections"].as_array_mut().unwrap() {
        for side in ["from", "to"] {
            if link[side]["instanceId"] == "self" {
                alias(&mut link[side]);
            }
        }
    }
    let exp = &mut d["experiment"];
    exp.as_object_mut().unwrap().remove("step");
    exp["endTime"] = json!(0.00004);
    exp["samplePeriod"] = json!(0.000005);
    exp["faults"] = json!([{"drive":"duty","time":0.00002,"active":true},{"drive":"duty","time":0.000025,"active":false}]);
    exp["coupling"]["measurements"] = json!([
        {"kind":"current","portId":"i_sense","component":"L1","sign":-1},
        {"kind":"stimulus","portId":"reference","initial":1000,"changes":[
            {"time":0.000005,"value":-1000},{"time":0.000015,"value":1000}
        ]}
    ]);
    let drive = &mut exp["coupling"]["drivers"][0];
    drive["mode"] = json!("ideal");
    drive["dutyPort"] = json!("command");
    std::fs::write(&project.source, serde_json::to_vec(d)?)?;
    let (root, snapshot) = prepare_input(&project)?;
    let (mut run, plan) = CircuitRun::start(&snapshot, &root)?;
    for (k, gate) in [1., 1., 0., 0., 0., 1., 0., 0., 0.].into_iter().enumerate() {
        let frame = run.step()?;
        assert_eq!(
            reading(&frame, &plan, r#"G["duty"]"#),
            gate,
            "第 {k} 帧门极不符"
        );
        let duty = if matches!(k, 2 | 3) { 0. } else { 1. };
        assert_eq!(reading(&frame, &plan, r#"Y["command"]"#), duty);
        assert_eq!(
            reading(&frame, &plan, r#"Y["reference"]"#),
            if duty == 1. { 1000. } else { -1000. }
        );
        if k % 2 == 0 && k < 8 {
            let measurement = reading(&frame, &plan, r#"Y["i_sense"]"#);
            assert!((measurement + reading(&frame, &plan, r#"I["L1"]"#)).abs() < 1e-9);
            let events = frame["events"].as_array().unwrap();
            let sample = events
                .iter()
                .find(|e| e["source"] == "control.sample")
                .unwrap();
            assert_eq!(sample["inputs"]["measurement"], measurement);
            assert_eq!(sample["outputs"]["duty"], duty);
            let updates: Vec<_> = events.iter().filter(|v| v["drive"] == "duty").collect();
            assert_eq!(updates.len(), 2);
            assert_eq!(updates[0]["source"], "isr.write");
            assert_eq!(updates[1]["source"], "pwm.load");
            assert_eq!(updates[1]["right"], duty);
        }
    }
    // 同一首拍命令换成同步 PWM 时恰好量化至周期上限。
    // 静态计划、预检、初始化均不触发控制器，只有首次接受时阻断。
    project.document["experiment"]["coupling"]["drivers"][0]["mode"] = json!("synchronous");
    let (root, snapshot) = prepare_input(&project)?;
    ddea_compiler::compile_static(&snapshot)?;
    ddea_compiler::preflight(&snapshot, &root)?;
    let initialized = CircuitRun::initialize(&snapshot, &root)?;
    let reason = initialized.accept_initial().err().unwrap().to_string();
    assert!(reason.contains("周期上限"), "{reason}");
    Ok(())
}
