//! UC11–UC12 从正式工程编译并执行，解析式与独立差分方程均不读求解器状态。
use ddea_control::{
    bode::{self, Timing},
    unified::{Machine, linear_models},
};
use ddea_project::{control_plan, prepare_input, read_project};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

fn plan(period: f64, blocks: Value, links: Value) -> Value {
    let mut project = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/control/unified/independent/local-signals.ddea"),
    )
    .unwrap();
    let doc = &mut project.document;
    doc["clocks"][0]["period"] = json!(period);
    doc["experiment"]["samplePeriod"] = json!(period);
    doc["experiment"]["endTime"] = json!(period * 120.);
    doc["components"] = blocks;
    doc["controlLinks"] = links;
    for component in doc["components"].as_array_mut().unwrap() {
        component["clockId"] = json!("sample");
    }
    control_plan(&prepare_input(&project).unwrap().1).unwrap()
}

fn wire(from: &str, to: &str, input: &str) -> Value {
    json!({"from":{"componentId":from,"portId":"out"},"to":{"componentId":to,"portId":input}})
}

fn source_graph(period: f64, kind: &str, mut params: Value, input: f64) -> Value {
    params["id"] = json!("plant");
    params["type"] = json!(kind);
    let port = if kind == "BuckAveragePlant" {
        "duty"
    } else {
        "in"
    };
    plan(
        period,
        json!([{"id":"x","type":"Constant","value":input},params]),
        json!([wire("x", "plant", port)]),
    )
}

fn step(m: &mut Machine) -> Vec<Value> {
    m.fire(m.next_tick().unwrap(), &BTreeMap::new()).unwrap()
}

fn event<'a>(rows: &'a [Value], source: &str) -> &'a Value {
    rows.iter().find(|e| e["source"] == source).unwrap()
}

fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() < tolerance,
        "实际 {actual:.15}，期望 {expected:.15}，容差 {tolerance}"
    );
}

fn val(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

#[test]
fn uc11_first_order_frequency_pole_and_first_hundred_samples() {
    for period in [10e-6, 200e-6] {
        for (kind, params) in [
            (
                "TransferFn",
                json!({"numerator":[1],"denominator":[0.001,1]}),
            ),
            ("TransferFunction", json!({"num":[0,1],"den":[0.001,1]})),
            (
                "StateSpace",
                json!({"a":[[-1000]],"b":[1000],"c":[1],"d":0}),
            ),
        ] {
            let (continuous, discrete) = linear_models(kind, &params, period).unwrap();
            let point = bode::continuous(&continuous.unwrap(), &[1000.], Timing::default())
                .unwrap()
                .points[0];
            near(point.gain_db, -3.0103, 0.01);
            near(point.phase_deg, -45., 0.1);
            near(discrete.a[0][0], (-period / 0.001).exp(), 1e-12);
            let mut m = Machine::compile(&source_graph(period, kind, params, 1.)).unwrap();
            for n in 0..100 {
                let e = step(&mut m);
                let y = event(&e, "plant.out");
                assert_eq!(y["sequence"], n);
                near(
                    val(&y["right"]),
                    1. - (-(n as f64) * period / 0.001).exp(),
                    1e-11,
                );
                assert_eq!(y["state"]["x"].as_array().unwrap().len(), 1);
            }
        }
    }
}

#[test]
fn uc11_direct_feedthrough_and_only_then_commit_the_state() {
    for d in [0., 0.5] {
        let model = json!({"domain":"discrete","a":[[0.5]],"b":[0.2],"c":[1],"d":d,"initialState":[0.25],"initial":-2});
        let (continuous, _) = linear_models("StateSpace", &model, 1e-5).unwrap();
        assert!(continuous.is_none());
        let mut block = model;
        block["id"] = json!("plant");
        block["type"] = json!("StateSpace");
        let graph = plan(
            1e-5,
            json!([
                {"id":"ref","type":"Constant"},
                {"id":"sum","type":"Sum","weights":{"in2":-0.5}},block
            ]),
            json!([
                wire("ref", "sum", "in1"),
                wire("plant", "sum", "in2"),
                wire("sum", "plant", "in")
            ]),
        );
        let mut m = Machine::compile(&graph).unwrap();
        let mut x = 0.25;
        for n in 0..8 {
            let e = step(&mut m);
            let y = event(&e, "plant.out");
            if n == 0 {
                near(val(&y["left"]), -2., 1e-14);
            }
            let u = (1. - 0.5 * x) / (1. + 0.5 * d);
            near(val(&y["inputs"]["in"]), u, 1e-14);
            near(val(&y["right"]), x + d * u, 1e-14);
            x = 0.5 * x + 0.2 * u;
            near(val(&y["state"]["x"][0]), x, 1e-14);
        }
    }
}

#[test]
fn uc11_empty_state_and_already_sampled_transfer() {
    for (kind, params) in [
        ("TransferFn", json!({"num":[4],"den":[2]})),
        (
            "StateSpace",
            json!({"a":[],"b":[],"c":[],"d":2,"method":{"kind":"tustin"}}),
        ),
    ] {
        let mut m = Machine::compile(&source_graph(1e-5, kind, params, -3.)).unwrap();
        let e = step(&mut m);
        let y = event(&e, "plant.out");
        assert_eq!(y["state"]["x"], json!([]));
        near(val(&y["right"]), -6., 1e-14);
    }
    // 传递函数使用 z 的降幂次序，0.25/(z−0.75) 在首拍没有直通。
    let params = json!({"domain":"discrete","num":[0.25],"denominator":[1,-0.75]});
    let mut m = Machine::compile(&source_graph(1e-5, "TransferFn", params, 1.)).unwrap();
    for n in 0..12 {
        near(
            val(&event(&step(&mut m), "plant.out")["right"]),
            1. - 0.75_f64.powi(n),
            1e-14,
        );
    }
}

#[test]
fn uc12_second_order_with_filtered_pid_under_three_discretizations() {
    let period = 200e-6;
    let tau = 0.001;
    let omega = 2500.;
    let (kp, ki, kd) = (0.3, 15., 0.001);
    for (method, h) in [
        (json!({"kind":"zoh"}), None),
        (json!({"kind":"tustin"}), Some(period / 2.)),
        (
            json!({"kind":"tustin","prewarpRadS":5000}),
            Some((5000_f64 * period / 2.).tan() / 5000.),
        ),
    ] {
        let plant = json!({"id":"plant","type":"TransferFn","numerator":[1],"denominator":[1e-6,0.002,1],"method":method});
        let controller = json!({"id":"pid","type":"PID","kp":kp,"ki":ki,"kd":kd,"filterRadS":omega,
            "realization":"c3","bias":0.5,"min":0.05,"max":0.55,"method":method});
        let (continuous, _) = linear_models("TransferFn", &plant, period).unwrap();
        let point = bode::continuous(&continuous.unwrap(), &[1000.], Timing::default())
            .unwrap()
            .points[0];
        near(point.gain_db, -6.0206, 0.01);
        near(point.phase_deg, -90., 0.1);
        let mut m=Machine::compile(&plan(period,json!([
            {"id":"x","type":"Constant"},
            {"id":"rst","type":"PulseGenerator","period":1,"pulseWidth":0.01,"phaseDelay":0.003},
            plant,controller
        ]),json!([wire("x","plant","in"),wire("plant","pid","in"),wire("rst","pid","reset")]))).unwrap();
        let (mut prev, mut older, mut integral, mut z) = (0., 0., 0., 0.);
        let mut frozen_count = 0;
        for n in 0..100 {
            let rows = step(&mut m);
            let y = event(&rows, "plant.out");
            let pid = event(&rows, "pid.out");
            let state = &pid["state"];
            let t = n as f64 * period;
            // ZOH 用连续阶跃解析解，双线性变换用 (1+z⁻¹)² 分子和二重离散极点。
            let e = if let Some(h) = h {
                let r = (tau - h) / (tau + h);
                let scale = (h / (tau + h)).powi(2);
                2. * r * prev - r * r * older
                    + scale
                        * match n {
                            0 => 1.,
                            1 => 3.,
                            _ => 4.,
                        }
            } else {
                1. - (1. + t / tau) * (-t / tau).exp()
            };
            older = prev;
            prev = e;
            near(val(&y["right"]), e, 1e-11);
            near(val(&state["error"]), e, 1e-11);
            if n == 15 {
                assert_eq!(state["reset"], true);
                integral = 0.;
                z = 0.;
                near(val(&pid["right"]), 0.5, 1e-14);
            } else {
                let (beta, derivative, gain) = if let Some(h) = h {
                    (
                        2. * omega * h / (1. + omega * h),
                        kd * omega / (1. + omega * h),
                        2. * ki * h,
                    )
                } else {
                    (1. - (-omega * period).exp(), kd * omega, ki * period)
                };
                let d = derivative * (e - z);
                let half = if h.is_some() { 0.5 * gain * e } else { 0. };
                let trial = 0.5 + kp * e + integral + d + half;
                let frozen = trial > 0.55 && e > 0.;
                let command = if frozen {
                    frozen_count += 1;
                    trial - half
                } else {
                    integral += gain * e;
                    trial
                };
                z += beta * (e - z);
                assert_eq!(state["frozen"], frozen);
                near(val(&state["derivative"]), d, 1e-11);
                near(val(&state["trial"]), trial, 1e-11);
                near(val(&state["unclamped"]), command, 1e-11);
                near(val(&pid["right"]), command.clamp(0.05, 0.55), 1e-11);
            }
            near(val(&state["integral"]), integral, 1e-11);
            near(val(&state["filter"]), z, 1e-11);
        }
        assert!(frozen_count > 50);
    }
}

#[test]
fn uc12_u2_and_c3_preserve_distinct_first_samples_and_anti_windup() {
    for kind in ["PI", "PID"] {
        for (realization, expected) in [("u2", 0.5201), ("zoh", 0.52), ("tustin", 0.52005)] {
            let mut p = json!({"kp":0.02,"ki":10,"bias":0.5,"max":0.95});
            if kind == "PID" {
                p["kd"] = json!(0.00001);
                p["filterRadS"] = json!(2500);
            }
            if realization != "u2" {
                p["realization"] = json!("c3");
                p["method"] = json!({"kind":realization});
            }
            let (_, model) = linear_models(kind, &p, 10e-6).unwrap();
            let mut m = Machine::compile(&source_graph(10e-6, kind, p, 1.)).unwrap();
            let mut x = vec![0.; model.a.len()];
            for n in 0..20 {
                let sample = model.stage(0., &x, 1.).unwrap();
                let y = val(&event(&step(&mut m), "plant.out")["right"]);
                near(y, 0.5 + sample.y, 1e-12);
                if kind == "PI" && n == 0 {
                    near(y, expected, 1e-12);
                }
                x = sample.dx;
            }
        }
    }
    let params = json!({"realization":"c3","method":{"kind":"tustin"},"kp":0.03,"ki":500,"bias":0.5,"max":0.55});
    let mut m = Machine::compile(&source_graph(200e-6, "PI", params, 1.)).unwrap();
    let rows = step(&mut m);
    let p = event(&rows, "plant.out");
    assert_eq!(p["state"]["frozen"], true);
    near(val(&p["state"]["trial"]), 0.58, 1e-14);
    near(val(&p["right"]), 0.53, 1e-14);
}

#[test]
fn uc12_invalid_method_coordinates_and_dimensions_are_rejected() {
    let period = 1e-4;
    let pi = json!({"kp":0.02,"ki":10});
    assert!(
        linear_models("PI", &pi, 0.5e-12)
            .unwrap_err()
            .starts_with("control.clock")
    );
    assert_eq!(
        linear_models("PI", &pi, 0.1 + 0.2),
        linear_models("PI", &pi, 0.3)
    );
    for (kind, params, code) in [
        (
            "StateSpace",
            json!({"a":[[1,2]],"b":[1],"c":[1],"d":0}),
            "control.parameter",
        ),
        (
            "StateSpace",
            json!({"a":[[1]],"b":[1],"c":[1],"d":0,"initialState":[]}),
            "control.parameter",
        ),
        (
            "TransferFn",
            json!({"num":[1,1],"den":[2]}),
            "control.parameter",
        ),
        (
            "TransferFn",
            json!({"num":[1],"den":[0,1]}),
            "control.parameter",
        ),
        (
            "TransferFn",
            json!({"numerator":[1],"num":[2],"den":[1]}),
            "control.parameter",
        ),
        (
            "TransferFn",
            json!({"num":[1],"den":vec![1.;34]}),
            "control.limit",
        ),
        (
            "TransferFn",
            json!({"num":[1],"den":[1],"domain":"discrete","method":{"kind":"zoh"}}),
            "control.parameter",
        ),
        ("PI", json!({"method":{"kind":"zoh"}}), "control.parameter"),
        (
            "PI",
            json!({"realization":"c3","initialIntegral":0.1}),
            "control.parameter",
        ),
        (
            "PID",
            json!({"realization":"c3","filterRadS":10,"initialFilter":1}),
            "control.parameter",
        ),
        (
            "PI",
            json!({"realization":"c3","method":{"kind":"tustin","prewarpRadS":std::f64::consts::PI/period}}),
            "control.prewarp",
        ),
        (
            "TransferFunction",
            json!({"num":[1],"den":[1],"method":{"kind":"tustin","prewarpRadS":-1}}),
            "control.prewarp",
        ),
    ] {
        let error = linear_models(kind, &params, period).unwrap_err();
        assert!(error.starts_with(code), "{kind} {error}");
    }
}

#[test]
fn uc12_c3_zero_feedthrough_closes_without_inventing_delay() {
    let mut blocks = json!([
        {"id":"ref","type":"Constant"},
        {"id":"sum","type":"Sum","signs":[1,-1]},
        {"id":"pi","type":"PI","realization":"c3","kp":0,"ki":1000,"bias":0.5}
    ]);
    let edges = json!([
        wire("ref", "sum", "in1"),
        wire("pi", "sum", "in2"),
        wire("sum", "pi", "in")
    ]);
    let mut m = Machine::compile(&plan(1e-5, blocks.clone(), edges.clone())).unwrap();
    let mut integral = 0.;
    for _ in 0..10 {
        let rows = step(&mut m);
        let pi = event(&rows, "pi.out");
        let error = 0.5 - integral;
        near(val(&pi["right"]), 0.5 + integral, 1e-14);
        near(val(&pi["inputs"]["in"]), error, 1e-14);
        integral += error * 0.01;
        near(val(&pi["state"]["integral"]), integral, 1e-14);
    }
    // Tustin 的当前半步使相同接线成为含限幅的直通环。
    blocks[2]["method"] = json!({"kind":"tustin"});
    let error = Machine::compile(&plan(1e-5, blocks, edges)).err().unwrap();
    assert!(
        error.starts_with("control.loop_nonlinear") && error.contains("pi.in"),
        "{error}"
    );
}

#[test]
fn uc11_state_budget_and_failed_commit_leave_no_partial_output() {
    let mut blocks = vec![json!({"id":"ref","type":"Constant"})];
    let mut routes = vec![];
    for i in 0..32 {
        let id = format!("tf{i}");
        blocks.push(
            json!({"id":id,"type":"TransferFn","domain":"discrete","num":[1.],"den":vec![1.;33]}),
        );
        routes.push(wire("ref", &id, "in"));
    }
    let mut graph = plan(1e-5, blocks.into(), routes.into());
    assert!(Machine::compile(&graph).is_ok());
    // 编译器也校验结构计划的预算，防止调用者绕过工程预检。
    let mut extra = graph["blocks"][1].clone();
    extra["id"] = json!("extra");
    graph["blocks"].as_array_mut().unwrap().push(extra);
    assert!(
        Machine::compile(&graph)
            .err()
            .unwrap()
            .starts_with("control.limit")
    );
    let p = json!({"domain":"discrete","a":[[0]],"b":[f64::MAX],"c":[1],"d":0,"initialState":[1]});
    let mut m = Machine::compile(&source_graph(1e-5, "StateSpace", p, 2.)).unwrap();
    let before = m.values();
    assert!(
        m.fire(0, &BTreeMap::new())
            .unwrap_err()
            .starts_with("control.nonfinite")
    );
    assert_eq!(m.values(), before);
    assert_eq!(m.next_tick(), Some(0));
}

#[test]
fn uc12_buck_absolute_output_and_strict_ccm_rollback() {
    let p = json!({"vin":24,"l":0.0001,"c":0.00022,"rLoad":12,"switchingHz":100000,"duty":0.5});
    let period = 10e-6;
    let mut m =
        Machine::compile(&source_graph(period, "BuckAveragePlant", p.clone(), 0.51)).unwrap();
    assert_eq!(m.values()["plant.vout"], 12.);
    let decay = 1. / (2. * 12. * 0.00022);
    let damped = (1_f64 / (0.0001 * 0.00022) - decay * decay).sqrt();
    for n in 0..40 {
        let rows = step(&mut m);
        let sample = event(&rows, "plant.vout");
        let t = period * n as f64;
        let response =
            1. - (-decay * t).exp() * ((damped * t).cos() + decay / damped * (damped * t).sin());
        near(val(&sample["right"]), 12. + 0.24 * response, 1e-11);
        near(val(&sample["inputs"]["duty"]), 0.51, 1e-14);
        assert_eq!(sample["state"]["x"].as_array().unwrap().len(), 2);
    }
    let mut m = Machine::compile(&source_graph(period, "BuckAveragePlant", p.clone(), 1.)).unwrap();
    assert!(
        m.fire(0, &BTreeMap::new())
            .unwrap_err()
            .starts_with("control.ccm")
    );
    assert_eq!(m.next_tick(), Some(0));
    assert_eq!(m.values()["plant.vout"], 12.);
    let mut dcm = p;
    dcm["rLoad"] = json!(100);
    assert!(
        linear_models("BuckAveragePlant", &dcm, period)
            .unwrap_err()
            .starts_with("control.ccm")
    );
}
