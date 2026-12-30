//! 独立控制执行器定向验收，所有用例都先经过正式工程冻结和结构编译。
use ddea_control::unified::Machine;
use ddea_project::{Project, control_plan, prepare_input, read_project};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

const US: u64 = 1_000_000;

fn case(name: &str) -> Project {
    read_project(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/control/unified/independent")
            .join(name),
    )
    .unwrap()
}

fn project(blocks: Value, links: Value) -> Project {
    let mut p = case("local-signals.ddea");
    p.document["components"] = blocks;
    p.document["controlLinks"] = links;
    p
}

fn plan(project: &Project) -> Value {
    control_plan(&prepare_input(project).unwrap().1).unwrap()
}

fn machine(p: &Project) -> Machine {
    Machine::compile(&plan(p)).unwrap()
}

fn link(from: &str, to: &str, port: &str) -> Value {
    json!({"from":{"componentId":from,"portId":"out"},"to":{"componentId":to,"portId":port}})
}

fn external(p: &mut Project, port: &str, clock: &str, to: &str, input: &str) {
    p.document["ports"].as_array_mut().unwrap().push(json!({
        "portId":port,"direction":"input","name":port,"dtype":"double","width":1,
        "kind":"signal","unit":"1","clockId":clock
    }));
    p.document["experiment"]["inputs"][port] = json!({"initial":0.});
    p.document["controlLinks"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "from":{"portId":port},"to":{"componentId":to,"portId":input}
        }));
}

fn fire(m: &mut Machine, us: u64, pairs: &[(&str, f64)]) -> Vec<Value> {
    let inputs = pairs.iter().map(|(id, v)| (id.to_string(), *v)).collect();
    m.fire(us * US, &inputs).unwrap()
}

fn event<'a>(events: &'a [Value], source: &str) -> &'a Value {
    events.iter().find(|e| e["source"] == source).unwrap()
}

fn near(actual: &Value, expected: f64) {
    assert!(
        (actual.as_f64().unwrap() - expected).abs() < 1e-12,
        "实际 {actual}，期望 {expected}"
    );
}

#[test]
fn uc06_conditional_pi_releases_at_both_limits_and_integrates_on_first_sample() {
    for (sign, initial, first, second) in [
        (1., 0.45, 0.95, 0.9399),
        (-1., -0.45, 0.05, 0.0601),
        (1., 0., 0.5101, 0.49),
    ] {
        let mut p = case("buck-controller.ddea");
        p.document["components"][1]["initialIntegral"] = json!(initial);
        let mut m = machine(&p);
        let e = fire(
            &mut m,
            0,
            &[("reference", 12.), ("measurement", 12. - sign)],
        );
        let pi = event(&e, "controller.out");
        near(&pi["left"], (0.5_f64 + initial).clamp(0.05, 0.95));
        near(&pi["right"], first);
        near(&pi["state"]["trial"], 0.5 + initial + 0.0101 * sign);
        assert_eq!(pi["state"]["frozen"], initial != 0.);
        near(
            &pi["state"]["integral"],
            if initial == 0. { 0.0001 } else { initial },
        );
        let e = fire(
            &mut m,
            10,
            &[("reference", 12.), ("measurement", 12. + sign)],
        );
        let pi = event(&e, "controller.out");
        near(&pi["right"], second);
        assert_eq!(pi["state"]["frozen"], false);
        assert_eq!(pi["sequence"], 1);
        near(&pi["inputs"]["in"], -sign);
    }
}

#[test]
fn uc06_reset_precedes_disable_and_other_controller_keeps_integrating() {
    let mut p = project(
        json!([
            {"id":"ref","type":"Constant","clockId":"sample","value":1},
            {"id":"a","type":"PI","clockId":"sample","initial":0.1},
            {"id":"b","type":"PI","clockId":"sample","initial":0.1}
        ]),
        json!([link("ref", "a", "in"), link("ref", "b", "in")]),
    );
    external(&mut p, "reset", "sample", "a", "reset");
    external(&mut p, "enable", "sample", "a", "enable");
    let mut m = machine(&p);
    for (us, reset, enable, expected) in [
        (0, 0., 1., 0.6101),
        (10, 0., 0., 0.6101),
        (20, 1., 0., 0.6),
        (30, 0., 1., 0.6101),
    ] {
        let events = fire(&mut m, us, &[("reset", reset), ("enable", enable)]);
        let a = event(&events, "a.out");
        near(&a["right"], expected);
        assert_eq!(a["state"]["reset"], reset != 0.);
        assert_eq!(a["state"]["enabled"], enable != 0.);
        near(
            &event(&events, "b.out")["right"],
            0.61 + (us / 10 + 1) as f64 * 0.0001,
        );
    }
}

#[test]
fn uc06_filtered_pid_advances_filter_even_when_integral_is_frozen() {
    let mut p = project(
        json!([
            {"id":"x","type":"Constant","clockId":"sample","value":1},
            {"id":"p","type":"PID","clockId":"sample","initialIntegral":0.45,"kd":0.00001,"nFilter":100000}
        ]),
        json!([link("x", "p", "in")]),
    );
    let mut m = machine(&p);
    for n in 0..3 {
        let e = fire(&mut m, n * 10, &[]);
        let state = &event(&e, "p.out")["state"];
        near(&state["filter"], 1. - (-((n + 1) as f64)).exp());
        near(&state["derivative"], (-(n as f64)).exp());
        near(&state["integral"], 0.45);
        assert_eq!(state["frozen"], true);
    }
    p.document["components"][1]["nFilter"] = json!(0);
    assert!(Machine::compile(&plan(&p)).is_err());
}

#[test]
fn uc07_only_task_period_controls_integration() {
    let mut p = project(
        json!([
            {"id":"ref","type":"Constant","clockId":"sample"},
            {"id":"z","type":"UnitDelay","clockId":"sample"},
            {"id":"pi","type":"PI","clockId":"sample","kp":0,"ki":1000,"bias":0,"min":0,"max":1}
        ]),
        json!([link("ref", "z", "in"), link("z", "pi", "in")]),
    );
    let mut traces = Vec::new();
    for period in [10, 50] {
        p.document["experiment"]["samplePeriod"] = json!(period as f64 * 1e-6);
        p.document["experiment"]["endTime"] = json!(0.00011);
        let mut m = machine(&p);
        let mut events = vec![];
        for frame in (0..=100).step_by(period) {
            while let Some(t) = m.next_tick().filter(|&t| t <= frame as u64 * US) {
                events.extend(m.fire(t, &BTreeMap::new()).unwrap());
            }
        }
        assert_eq!(events.len(), 33);
        assert_eq!(m.next_tick(), Some(110 * US));
        near(&json!(m.values()["pi.out"]), 0.10);
        traces.push(events);
    }
    assert_eq!(traces[0], traces[1]);
}

fn multirate(microstep: u32, priority: i32, phase: f64) -> Project {
    let mut edge = link("z", "gain", "in");
    edge["transfer"] = json!({"kind":"hold"});
    let mut p = project(
        json!([
            {"id":"ref","type":"Constant","clockId":"slow"},
            {"id":"z","type":"UnitDelay","clockId":"slow"},
            {"id":"gain","type":"Gain","clockId":"fast"}
        ]),
        json!([link("ref", "z", "in"), edge]),
    );
    p.document["clocks"] = json!([
        {"clockId":"slow","period":0.0002,"priority":priority,"phase":phase},
        {"clockId":"fast","period":0.00001,"microstep":microstep}
    ]);
    p
}

#[test]
fn uc08_hold_visibility_uses_microstep_not_priority_or_order() {
    for priority in [-1, 0, 1] {
        for microstep in [0, 1] {
            let mut p = multirate(microstep, priority, 0.);
            if priority == 1 {
                p.document["components"].as_array_mut().unwrap().reverse();
                p.document["clocks"].as_array_mut().unwrap().reverse();
            }
            let mut m = machine(&p);
            let mut fast = 0;
            let mut slow = 0;
            while let Some(t) = m.next_tick().filter(|&t| t < 1000 * US) {
                let e = m.fire(t, &BTreeMap::new()).unwrap();
                fast += 1;
                if t % (200 * US) == 0 {
                    assert_eq!(event(&e, "z.out")["sequence"], slow);
                    slow += 1;
                    let first = if microstep == 1 || priority < 0 {
                        "ref.out"
                    } else {
                        "gain.out"
                    };
                    assert_eq!(e[0]["source"], first);
                }
                let f = event(&e, "gain.out");
                assert_eq!(f["sequence"], fast - 1);
                let transition = if microstep == 1 { 200 } else { 210 };
                near(&f["right"], if t >= transition * US { 1. } else { 0. });
            }
            assert_eq!((fast, slow), (100, 5));
        }
    }
    let mut m = machine(&multirate(0, 0, 0.000005));
    assert_eq!(fire(&mut m, 0, &[]).len(), 1);
    assert_eq!(m.next_tick(), Some(5 * US));
    let e = fire(&mut m, 5, &[]);
    assert_eq!(e.len(), 2);
    assert_eq!(e[0]["sequence"], 0);
}

#[test]
fn uc08_partial_average_and_late_failure_restore_all_windows_and_sequences() {
    let edge = |target: &str, phase: u64, filter: &str| {
        let mut e = link("source", target, "in");
        e["transfer"] = json!({"kind":"decimate","phase":phase,"filter":filter});
        e
    };
    let mut p = project(
        json!([
            {"id":"source","type":"Ramp","clockId":"fast","initialValue":1,"slope":100000},
            {"id":"guard","type":"Gain","gain":2,"clockId":"late"},
            {"id":"avg","type":"Hold","clockId":"slow"},
            {"id":"raw","type":"ZOH","clockId":"slow"},
            {"id":"early","type":"Gain","clockId":"slow"}
        ]),
        json!([
            edge("avg", 2, "boxcar"),
            edge("raw", 2, "none"),
            edge("early", 0, "boxcar")
        ]),
    );
    p.document["clocks"] = json!([
        {"clockId":"fast","period":0.00001},
        {"clockId":"slow","period":0.00004,"phase":0.00002,"microstep":1},
        {"clockId":"late","period":0.00001,"microstep":2}
    ]);
    external(&mut p, "guard", "late", "guard", "in");
    let mut m = machine(&p);
    let mut baseline = m.clone();
    for n in 0..=6 {
        if [1, 2, 4].contains(&n) {
            let before = m.values();
            assert!(
                m.fire(n * 10 * US, &[("guard".to_owned(), f64::MAX)].into())
                    .is_err()
            );
            assert_eq!(before, m.values());
            assert_eq!(m.next_tick(), Some(n * 10 * US));
        }
        let e = fire(&mut m, n * 10, &[("guard", 0.)]);
        assert_eq!(e, fire(&mut baseline, n * 10, &[("guard", 0.)]));
        if n == 2 || n == 6 {
            near(
                &event(&e, "avg.out")["right"],
                if n == 2 { 2. } else { 5.5 },
            );
            near(&event(&e, "raw.out")["right"], (n + 1) as f64);
            near(
                &event(&e, "early.out")["right"],
                if n == 2 { 1. } else { 3.5 },
            );
        }
    }
}

#[test]
fn uc09_local_weighted_sum_delay_limit_and_reopen() {
    let p = case("local-signals.ddea");
    let mut m = machine(&p);
    let mut copy = machine(&case("local-signals.ddea"));
    let mut edited = p;
    edited.document["components"][2]["weights"]["in1"] = json!(1);
    let mut other = machine(&edited);
    assert_eq!(m.values()["delay.out"], 0.125);
    assert!(m.fire(10 * US, &BTreeMap::new()).is_err());
    let mut previous = 0.125;
    for n in 0..5 {
        let e = fire(&mut m, n * 10, &[]);
        assert_eq!(e, fire(&mut copy, n * 10, &[]));
        assert_ne!(e, fire(&mut other, n * 10, &[]));
        assert_eq!(e.len(), 6);
        let input = if n < 2 { 1. } else { -1. };
        let sum = 0.125 + 2. * input - 3. * 0.25;
        near(&event(&e, "sum.out")["right"], sum);
        near(&event(&e, "delay.out")["right"], previous);
        near(&event(&e, "delay.out")["state"]["stored"], sum * 0.5);
        near(&event(&e, "limit.out")["right"], previous.clamp(-0.5, 0.5));
        previous = sum * 0.5;
    }
    // T 处仅记录已提交值，保留下一拍，不调用 fire。
    assert_eq!(m.next_tick(), Some(50 * US));
    assert_eq!(m.values()["limit.out"], -0.5);
    assert!(!m.values().contains_key("scope.out"));
}

#[test]
fn uc09_signal_sources_preserve_unclamped_values_and_edges() {
    let p = project(
        json!([
            {"id":"t","type":"Clock","clockId":"sample"},
            {"id":"s","type":"SineWave","clockId":"sample","frequency":25000,"amplitude":2},
            {"id":"tri","type":"TriangleWave","clockId":"sample","frequency":25000},
            {"id":"saw","type":"Sawtooth","clockId":"sample","frequency":25000},
            {"id":"pulse","type":"PulseGenerator","clockId":"sample","period":0.00004,"amplitude":3}
        ]),
        json!([]),
    );
    let mut m = machine(&p);
    for n in 0..5 {
        let e = fire(&mut m, n * 10, &[]);
        near(&event(&e, "t.out")["right"], n as f64 * 1e-5);
        near(
            &event(&e, "s.out")["right"],
            [0., 2., 0., -2., 0.][n as usize],
        );
        near(
            &event(&e, "tri.out")["right"],
            [-1., 0., 1., 0., -1.][n as usize],
        );
        near(
            &event(&e, "saw.out")["right"],
            [-1., -0.5, 0., 0.5, -1.][n as usize],
        );
        near(
            &event(&e, "pulse.out")["right"],
            [3., 3., 0., 0., 3.][n as usize],
        );
    }
}

#[test]
fn uc09_bad_weights_and_missing_external_value_do_not_advance() {
    let too_many_signs: Vec<i32> = (0..257).map(|_| 1).collect();
    for value in [
        json!({"weights":{"in0":1}}),
        json!({"weights":{"in257":1}}),
        json!({"weights":{"in1":"bad"}}),
        json!({"signs":too_many_signs}),
        json!({"weights":{"in1":2},"signs":["bad"]}),
    ] {
        let mut p = case("local-signals.ddea");
        p.document["components"][2]
            .as_object_mut()
            .unwrap()
            .extend(value.as_object().unwrap().clone());
        let error = Machine::compile(&plan(&p)).err().unwrap();
        assert!(
            error.starts_with("control.parameter") && error.contains("sum"),
            "{error}"
        );
    }
    let mut m = machine(&case("buck-controller.ddea"));
    let initial = m.values();
    for input in [
        BTreeMap::new(),
        [
            ("reference".to_string(), 12.),
            ("measurement".to_string(), f64::NAN),
        ]
        .into(),
    ] {
        assert!(m.fire(0, &input).unwrap_err().starts_with("control.input"));
        assert_eq!(m.next_tick(), Some(0));
        assert_eq!(m.values(), initial);
    }
}

#[test]
fn sum_supports_more_than_four_inputs_in_unified_machine() {
    let p = project(
        json!([
            {"id":"c1","type":"Constant","clockId":"sample","value":10.0},
            {"id":"c2","type":"Constant","clockId":"sample","value":3.0},
            {"id":"c3","type":"Constant","clockId":"sample","value":5.0},
            {"id":"c4","type":"Constant","clockId":"sample","value":2.0},
            {"id":"c5","type":"Constant","clockId":"sample","value":8.0},
            {"id":"c6","type":"Constant","clockId":"sample","value":4.0},
            {"id":"sum6","type":"Sum","clockId":"sample","signs":[1,-1,1,-1,1,-1]}
        ]),
        json!([
            link("c1", "sum6", "in1"),
            link("c2", "sum6", "in2"),
            link("c3", "sum6", "in3"),
            link("c4", "sum6", "in4"),
            link("c5", "sum6", "in5"),
            link("c6", "sum6", "in6")
        ]),
    );
    let mut m = machine(&p);
    let events = fire(&mut m, 0, &[]);
    near(&event(&events, "sum6.out")["right"], 14.0);
}

#[test]
fn uc10_hold_and_zoh_sample_now_and_zero_weight_still_records_actual_input() {
    let mut p = project(
        json!([
            {"id":"a","type":"Sum","clockId":"sample","weights":{"in2":0.5}},
            {"id":"b","type":"Hold","clockId":"sample","initialValue":-1},
            {"id":"c","type":"ZOH","clockId":"sample","initialValue":-2},
            {"id":"x","type":"Constant","clockId":"sample"}
        ]),
        json!([
            link("x", "a", "in1"),
            link("c", "a", "in2"),
            link("a", "b", "in"),
            link("b", "c", "in")
        ]),
    );
    for (weight, expected) in [(0.5, 2.), (0., 1.)] {
        p.document["components"][0]["weights"]["in2"] = json!(weight);
        let mut m = machine(&p);
        let e = fire(&mut m, 0, &[]);
        near(&event(&e, "b.out")["left"], -1.);
        near(&event(&e, "c.out")["left"], -2.);
        for id in ["a.out", "b.out", "c.out"] {
            near(&event(&e, id)["right"], expected);
        }
        near(&event(&e, "a.out")["inputs"]["in2"], expected);
    }
}

#[test]
fn uc10_same_task_hold_cannot_hide_a_singular_loop() {
    let mut p = project(
        json!([{"id":"gain","type":"Gain","clockId":"sample","gain":1,"bias":1}]),
        json!([link("gain", "gain", "in")]),
    );
    let mut compiled = plan(&p);
    let error = Machine::compile(&compiled).err().unwrap();
    assert!(error.starts_with("control.loop_singular"), "{error}");
    let hold = json!({"kind":"hold"});
    compiled["routes"][0]["transfer"] = hold.clone();
    let error = Machine::compile(&compiled).err().unwrap();
    assert!(error.starts_with("control.transfer"), "{error}");
    p.document["controlLinks"][0]["transfer"] = hold;
    let error = control_plan(&prepare_input(&p).unwrap().1)
        .unwrap_err()
        .downcast::<ddea_project::Diagnostics>()
        .unwrap();
    assert_eq!(error.0[0].code, "control.transfer");

    // 周期相同的两个独立任务仍按所声明的微步传输。
    let mut separate = multirate(1, 0, 0.);
    separate.document["clocks"][0]["period"] = json!(0.00001);
    let mut m = machine(&separate);
    fire(&mut m, 0, &[]);
    near(&event(&fire(&mut m, 10, &[]), "gain.out")["right"], 1.);
}

#[test]
fn uc10_solve_feedback_and_distinguish_singular_nonlinear_and_isr_paths() {
    let mut p = project(
        json!([
            {"id":"a","type":"Sum","clockId":"sample","signs":[1,-1],"weights":{"in2":0.5}},
            {"id":"b","type":"Gain","clockId":"sample","gain":0.2},
            {"id":"x","type":"Constant","clockId":"sample"}
        ]),
        json!([
            link("x", "a", "in1"),
            link("b", "a", "in2"),
            link("a", "b", "in")
        ]),
    );
    let mut m = machine(&p);
    let e = fire(&mut m, 0, &[]);
    near(&event(&e, "a.out")["right"], 10. / 9.);
    near(&event(&e, "b.out")["right"], 2. / 9.);
    near(&event(&e, "a.out")["inputs"]["in2"], 2. / 9.);
    let e = fire(&mut m, 10, &[]);
    near(&event(&e, "b.out")["left"], 2. / 9.);
    let check = |p: &Project, code: &str, path: &str| {
        let error = Machine::compile(&plan(p)).err().unwrap();
        assert!(error.starts_with(code) && error.contains(path), "{error}");
    };
    p.document["components"][1]["gain"] = json!(2);
    check(
        &p,
        "control.loop_singular",
        "a.out → b.in → b.out → a.in2 → a.out",
    );
    p.document["components"][1] = json!({"id":"b","type":"Limit","clockId":"sample"});
    check(
        &p,
        "control.loop_nonlinear",
        "b.out → a.in2 → a.out → b.in → b.out",
    );
    p.document["components"][1] =
        json!({"id":"b","type":"UnitDelay","clockId":"sample","initialValue":3,"initial":5});
    let mut m = machine(&p);
    let e = fire(&mut m, 0, &[]);
    near(&event(&e, "b.out")["right"], 3.);
    near(&event(&e, "a.out")["right"], 2.5);
    near(&event(&fire(&mut m, 10, &[]), "b.out")["right"], 2.5);
    p.document["components"][1] = json!({"id":"b","type":"ISR","clockId":"sample"});
    p.document["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"clk","type":"ClockSource","clockId":"sample"}));
    p.document["controlLinks"].as_array_mut().unwrap().push(json!({"from":{"componentId":"clk","portId":"trig"},"to":{"componentId":"b","portId":"trig"}}));
    check(
        &p,
        "control.loop_isr",
        "b.out → a.in2 → a.out → b.in → b.out",
    );
    p.document["controlLinks"][1] = link("x", "a", "in2");
    check(&p, "control.unsupported", "ISR");
}
