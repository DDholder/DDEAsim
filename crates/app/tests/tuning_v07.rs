//! End-to-end request/response tests for the Rust `tuning.analyze` boundary.
use ddea_app::{TuningAnalyzeResult, analyze_tuning};
use ddea_control::{DiscretePi, PiConfig, buck_tuning};
use serde_json::{Value, json};

fn desktop(request: Value) -> TuningAnalyzeResult {
    analyze_tuning(&serde_json::from_value(request).unwrap())
}

fn reference() -> Value {
    serde_json::from_str(include_str!("../../../tests/control/c3/buck.json")).unwrap()
}

fn tuned_pi() -> Value {
    let mut d = reference();
    let fields = d.as_object_mut().unwrap();
    fields.remove("derivative");
    fields.remove("prewarp_rad_s");
    d["method"] = json!("zoh");
    d["kp"] = json!(0.02);
    d["multirate"] = json!({"window_s":0.001,"rates":[
        {"id":"pwm","period_s":1e-5}, {"id":"outer","period_s":2e-4}
    ]});
    d
}

#[test]
fn first_order_bode_zoh_and_half_open_clocks() {
    let ts = 0.0001;
    let mut request = json!({
        "plant":{"kind":"firstOrder","gain":1.,"tau":0.001},"ts":ts,
        "method":{"kind":"zoh"},"omegaRadS":[1000.,std::f64::consts::PI/ts],
        "multirate":{"windowS":0.001,"rates":[
            {"id":"inner","periodS":1e-5}, {"id":"outer","periodS":2e-4}
        ]}
    });
    let res = desktop(request.clone());
    assert!(res.ok, "{:?}", res.diagnostics);
    let point = &res.continuous.unwrap().points[0];
    assert!((point.gain_db + 3.0103).abs() < 0.01 && (point.phase_deg + 45.).abs() < 0.1);
    let pole = res.discrete_poles[0].re;
    assert!((pole - (-ts / 0.001).exp()).abs() < 1e-14);
    assert!(!res.discrete.unwrap().points[1].valid);
    let rates = res.multirate.unwrap().rates;
    for (rate, period_ps, count) in [(&rates[0], 10_000_000, 100), (&rates[1], 200_000_000, 5)] {
        assert_eq!(rate.trigger_count, count);
        assert_eq!(
            rate.ticks_ps,
            (0..count).map(|n| n * period_ps).collect::<Vec<_>>()
        );
    }
    request["method"] = json!({"kind":"tustin","prewarpRadS":1000.});
    let warped = &desktop(request).discrete.unwrap().points[0];
    assert!(
        (warped.gain_db - point.gain_db).abs() < 1e-10
            && (warped.phase_deg - point.phase_deg).abs() < 1e-10
    );
    println!(
        "\nV07 {}",
        json!({"case":"first_order","ts_s":ts,"omega_rad_s":1000,"gain_db":point.gain_db,"phase_deg":point.phase_deg,"zoh_pole":pole,"expected_pole":(-ts/0.001).exp(),"tustin_db":warped.gain_db,"tustin_deg":warped.phase_deg,"counts":[rates[0].trigger_count,rates[1].trigger_count],"last_ps":[rates[0].ticks_ps.last(),rates[1].ticks_ps.last()]})
    );
}

#[test]
fn reversed_affine_scc_and_rejected_closed_paths() {
    let mut req = json!({"algebraicLoop":[
        {"id":"y2","terms":{"y1":0.2}},
        {"id":"y1","bias":1.,"terms":{"y2":0.5}}
    ]});
    let res = desktop(req.clone());
    assert!(res.ok);
    let solved = res.algebraic_loop.unwrap();
    assert!(solved.has_cycle && solved.solved);
    assert!((solved.values["y1"] - 10. / 9.).abs() < 1e-13);
    assert!((solved.values["y2"] - 2. / 9.).abs() < 1e-13);
    let mut rejected = Vec::new();
    for (node, code) in [
        (
            json!({"id":"y2","terms":{"y1":2.}}),
            "control.algebraic_singular",
        ),
        (
            json!({"id":"y2","kind":"isr","directInputs":["y1"]}),
            "control.algebraic_isr",
        ),
        (
            json!({"id":"y2","kind":"nonlinear","directInputs":["y1"]}),
            "control.algebraic_nonlinear",
        ),
    ] {
        req["algebraicLoop"][0] = node;
        let result = desktop(req.clone());
        assert!(!result.ok);
        let d = &result.diagnostics[0];
        assert_eq!(d.code, code);
        assert!(
            d.message.ends_with("y1 -> y2 -> y1") || d.message.ends_with("y2 -> y1 -> y2"),
            "{d:?}"
        );
        rejected.push(json!({"code":d.code,"message":d.message}));
    }
    println!(
        "\nV07 {}",
        json!({"case":"algebraic","values":solved.values,"rejected":rejected})
    );
}

#[test]
fn cli_and_desktop_share_coefficients_curves_and_pwm_replay() {
    let design = reference();
    let cli = buck_tuning::analyze(design.clone()).unwrap();
    let res = desktop(json!({"buckDesign":design}));
    assert!(res.ok && res.l1_pi.is_none());
    let wire = serde_json::to_value(&res).unwrap();
    assert_eq!(wire["buckAnalysis"], cli);
    assert_eq!(wire["l1Pi"], Value::Null);
    for (curve, field) in [
        (res.continuous.unwrap(), "continuous_bode"),
        (res.discrete.unwrap(), "sampled_bode"),
    ] {
        for (i, p) in curve.points.iter().enumerate() {
            let expected = |k: &str| {
                cli["plant"][field][i][k].as_f64().unwrap()
                    + cli["controller"][field][i][k].as_f64().unwrap()
            };
            assert_eq!(p.gain_db, expected("gain_db"));
            assert_eq!(p.phase_deg, expected("phase_deg"));
        }
    }
    println!(
        "\nV07 {}",
        json!({"case":"buck_pid","controller_1000":cli["controller"]["sampled_bode"][3],"controller_z":cli["controller"]["sampled"],"samples":cli["trace"].as_array().unwrap().len(),"first":cli["trace"][0]})
    );
}

#[test]
fn mapped_pi_replays_the_c3_measurement_sequence_in_g1() {
    for method in ["zoh", "tustin"] {
        let mut design = tuned_pi();
        if method == "tustin" {
            design["method"] = json!(method);
            design["prewarp_rad_s"] = json!(1000.);
        }
        let cli = buck_tuning::analyze(design.clone()).unwrap();
        let res = desktop(json!({"buckDesign":design}));
        assert!(res.ok, "{:?}", res.diagnostics);
        assert_eq!(res.buck_analysis.as_ref().unwrap(), &cli);
        let pi = res.l1_pi.unwrap();
        assert_eq!(json!(pi), cli["l1_pi"]);
        if method == "zoh" {
            assert_eq!(json!(pi), json!({"kp":0.0199,"ki":10.,"bias":0.5}));
        }
        for (i, r) in res.multirate.unwrap().rates.iter().enumerate() {
            assert_eq!(json!(r.ticks_ps), cli["multirate"]["rates"][i]["ticks_ps"]);
            assert_eq!(r.trigger_count, [100, 5][i]);
        }
        let mut g1 = DiscretePi::new(
            PiConfig {
                kp: pi.kp,
                ki: pi.ki,
                bias: pi.bias,
                lower: 0.05,
                upper: 0.95,
            },
            0.,
        )
        .unwrap();
        let mut max_error = 0_f64;
        for row in cli["trace"].as_array().unwrap() {
            let sample = g1
                .step(12.2, row["voltage_v"].as_f64().unwrap(), 100. * 1e-7)
                .unwrap();
            assert!(!sample.frozen);
            max_error = max_error.max((sample.duty - row["duty"].as_f64().unwrap()).abs());
        }
        assert!(max_error < 1e-14);
        println!(
            "\nV07 {}",
            json!({"case":"buck_pi","method":method,"l1_pi":pi,"max_duty_error":max_error,"samples":cli["trace"].as_array().unwrap().len(),"controller_z":cli["controller"]["sampled"]})
        );
    }
}

#[test]
fn invalid_or_incompatible_design_never_offers_l1_gains() {
    for (key, value) in [
        ("limits", json!([0.1, 0.8])),
        ("kp", json!(0.00001)),
        ("reference_step_v", json!(50.)),
    ] {
        let mut design = tuned_pi();
        design[key] = value;
        design["periods"] = json!(1);
        let res = desktop(json!({"buckDesign":design}));
        assert!(res.ok && res.l1_pi.is_none());
    }
    let mut bad = tuned_pi();
    bad["multirate"]["rates"][0]["period_s"] = json!(1e-10);
    for req in [
        json!({"buckDesign":bad}),
        json!({"buckDesign":tuned_pi(),"ts":1e-4}),
    ] {
        let res = desktop(req);
        assert!(!res.ok && res.buck_analysis.is_none() && res.l1_pi.is_none());
        assert_eq!(res.diagnostics[0].code, "control.design");
    }
}
