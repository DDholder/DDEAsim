//! 独立状态方程。仅在本测试中使用 V06 夹具的数值和名字。
use anyhow::Result;
use ddea_compiler::CircuitRun;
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
fn q10_kcl_energy_and_independent_reference() -> Result<()> {
    for r in [10., 20.] {
        let (root, s) = fixture(r, "out")?;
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
