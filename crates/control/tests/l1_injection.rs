//! UC27。用已知信号隔离测量口径，再测试真实的同步器失锁和无效窗口。
use ddea_control::{
    injection::{Sample, Stimulus},
    l1_injection::{analyze, reanalyze, reference, validate},
    synchronization::{PllConfig, SinglePhasePll},
};
use serde_json::{Value, json};
use std::f64::consts::TAU;

fn spec() -> Value {
    json!({
        "format":"ddea.l1-injection/1", "project":"injection-buck.ddec", "instance":["ctrl_pi"],
        "command":"duty", "feedback":"measurement", "enable":"enable", "inductor":"L1",
        "operatingPoint":"24 V / 12 V / 12 Ω", "unit":"1", "direction":"add",
        "quantity":"loop_gain", "frequenciesHz":[500,1000,2000], "amplitude":0.002,
        "periodPs":10000000, "warmupTicks":5000, "stableCycles":2, "maxSettleCycles":80,
        "measureCycles":3, "settleRtol":0.003, "linearityRtol":0.02, "minInput":1e-9
    })
}

fn cycle(s: Stimulus, gain: f64) -> Vec<Sample> {
    let n = (100_000. * s.period_s()).round() as u64;
    (0..=n)
        .map(|k| {
            let t_s = s.period_s() * k as f64 / n as f64;
            let perturb = s.value(t_s);
            Sample {
                t_s,
                input: 0.5 + perturb,
                output: 0.5 + gain * perturb,
                ..Sample::default()
            }
        })
        .collect()
}

fn offline(result: &Value) {
    let encoded = serde_json::to_vec(&result["trials"]).unwrap();
    let trials: Value = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(
        reanalyze(&result["config"], "运行1", &trials).unwrap(),
        *result
    );
}

#[test]
fn uc27_reference_matches_unit_gain_pole() {
    let result = reference().unwrap();
    assert!((result["gainDb"].as_f64().unwrap() + 3.0103).abs() < 0.01);
    assert!((result["phaseDeg"].as_f64().unwrap() + 45.).abs() < 0.1);
    let point = &result["trials"][0];
    assert_eq!(point["omega_rad_s"], 1000.);
    for key in ["full", "half"] {
        assert!(point[key]["window"]["start_cycle"].as_u64().unwrap() >= 3);
        assert_eq!(point[key]["window"]["cycles"], 3);
    }
}

#[test]
fn uc27_paths_sign_and_two_amplitude_windows() {
    for (quantity, gain, source, target) in [
        ("loop_gain", -2., "ctrl_pi/duty:X", "ctrl_pi/duty:C"),
        ("plant", 2., "ctrl_pi/duty:X", "ctrl_pi/measurement:Y"),
        (
            "closed_loop",
            2.,
            "ctrl_pi/duty:delta",
            "ctrl_pi/measurement:Y",
        ),
    ] {
        let mut config = spec();
        config["quantity"] = json!(quantity);
        let mut first = Vec::new();
        let result = analyze(&config, "运行1", &mut |s| {
            if s.cycle == 0 {
                first.push((s.omega_rad_s, s.amplitude));
            }
            Ok(cycle(s, gain))
        })
        .unwrap();
        assert_eq!(first.len(), 6);
        for (j, hz) in [500., 1000., 2000.].iter().enumerate() {
            assert_eq!(first[2 * j], (hz * TAU, 0.002));
            assert_eq!(first[2 * j + 1], (hz * TAU, 0.001));
        }
        let analysis = &result["injected"];
        assert_eq!(result["hardware_status"], "pending");
        assert_eq!(analysis["original"]["source_id"], "运行1");
        assert_eq!(analysis["original"]["quantity"], quantity);
        assert_eq!(analysis["original"]["injection"], source);
        assert_eq!(analysis["original"]["response"], target);
        assert_eq!(analysis["margins"].is_null(), quantity != "loop_gain");
        for point in analysis["points"].as_array().unwrap() {
            assert!(point["value"]["phase_deg"].as_f64().unwrap().abs() < 1e-8);
            assert!(
                (point["value"]["gain_db"].as_f64().unwrap() - 20. * 2_f64.log10()).abs() < 1e-8
            );
        }
        offline(&result);
    }
}

#[test]
fn uc27_real_pll_unlock_and_gap_preservation() {
    let mut pll = SinglePhasePll::new(PllConfig::default()).unwrap();
    for n in 0..15250 {
        pll.step(325. * (TAU * n as f64 / 1000.).sin()).unwrap();
    }
    assert!(pll.step(325.).unwrap().locked);
    let result = analyze(&spec(), "运行1", &mut |s| {
        let mut samples = cycle(
            s,
            if s.omega_rad_s < 1000. * TAU {
                -2.
            } else {
                -0.5
            },
        );
        if s.omega_rad_s == 1000. * TAU && s.cycle == 0 {
            let mut copy = pll.clone();
            for sample in &mut samples {
                sample.lost_lock = !copy.step(0.)?.locked;
            }
        }
        Ok(samples)
    })
    .unwrap();
    assert_eq!(result["trials"][1]["reasons"], json!(["LostLock"]));
    assert!(result["trials"][1]["response"].is_null());
    assert_eq!(result["injected"]["bands"].as_array().unwrap().len(), 2);
    assert_eq!(result["injected"]["margins"]["gain_crossings"], json!([]));
    offline(&result);
}

#[test]
fn uc27_invalid_points_cannot_publish_margins() {
    for reason in [
        "Limited",
        "ModeChanged",
        "AmplitudeMismatch",
        "Nonlinear",
        "Unsettled",
        "ZeroOutput",
        "InvalidSamples",
        "InsufficientInput",
    ] {
        let mut config = spec();
        config["frequenciesHz"] = json!([1000]);
        config["maxSettleCycles"] = json!(5);
        let result = analyze(&config, "运行1", &mut |s| {
            let mut samples = cycle(s, -1.);
            for sample in &mut samples {
                match reason {
                    "Limited" => {
                        sample.limited = sample.output > 0.501;
                        sample.output = sample.output.min(0.501);
                    }
                    "ModeChanged" => sample.mode_changed = s.cycle == 1,
                    "AmplitudeMismatch" if s.amplitude < 0.002 => {
                        sample.input *= 0.8;
                        sample.output *= 0.8;
                    }
                    "Nonlinear" if s.amplitude < 0.002 => sample.output *= 0.7,
                    "Unsettled" => sample.output += s.cycle as f64,
                    "ZeroOutput" => sample.output = 0.,
                    "InvalidSamples" => sample.t_s = 0.,
                    "InsufficientInput" => sample.input = 0.,
                    _ => {}
                }
            }
            Ok(samples)
        })
        .unwrap();
        let p = &result["trials"][0];
        assert!(
            p["reasons"].as_array().unwrap().contains(&json!(reason)),
            "{p}"
        );
        assert!(p["response"].is_null());
        assert_eq!(result["injected"]["bands"], json!([]));
        assert!(result["injected"]["margins"].is_null());
        assert!(result["injected"]["original"]["points"][0]["gap"].is_string());
        offline(&result);
    }
}

#[test]
fn uc27_invalid_spec_never_calls_solver() {
    for (key, value) in [
        ("format", json!("ddea.sweep/1")),
        ("unknown", json!(true)),
        ("unit", json!("V")),
        ("project", json!("../x.ddec")),
        ("project", json!("D:/x.ddec")),
        ("direction", json!("subtract")),
        ("quantity", json!("negated_loop_gain")),
        ("command", json!("enable")),
        ("operatingPoint", json!(" ")),
        ("instance", json!([])),
        ("frequenciesHz", json!([500, 500])),
        ("frequenciesHz", json!([499])),
        ("frequenciesHz", json!([25000])),
        ("frequenciesHz", json!([100])),
        ("frequenciesHz", json!([0])),
        ("frequenciesHz", json!(vec![1; 257])),
        (
            "frequenciesHz",
            json!(
                (8..=221)
                    .rev()
                    .map(|n| 100000. / f64::from(n))
                    .collect::<Vec<_>>()
            ),
        ),
        ("stableCycles", json!(80)),
        ("maxSettleCycles", json!(u64::MAX)),
        ("measureCycles", json!(0)),
        ("periodPs", json!(0)),
        ("warmupTicks", json!(0)),
        ("linearityRtol", json!(1)),
        ("settleRtol", json!(-0.1)),
        ("amplitude", json!(0)),
        ("minInput", json!(0)),
    ] {
        let mut config = spec();
        config[key] = value;
        assert!(validate(&config).is_err(), "{config}");
        assert!(analyze(&config, "运行1", &mut |_| panic!("非法配置触发了求解")).is_err());
    }
    assert!(analyze(&spec(), "", &mut |_| panic!("无运行标识触发了求解")).is_err());
    let err = analyze(&spec(), "运行1", &mut |_| Err("运行已取消".into())).unwrap_err();
    assert_eq!(err, "运行已取消");
}

#[test]
fn uc27_reanalysis_rejects_modified_windows() {
    let config = spec();
    let result = analyze(&config, "运行1", &mut |s| Ok(cycle(s, -2.))).unwrap();
    for (pointer, value) in [
        ("/0/omega_rad_s", json!(500)),
        ("/0/full/amplitude", json!(0.004)),
        ("/0/full/window/start_cycle", json!(1)),
        ("/0/full/window/output/re", json!(123.)),
        ("/0/half/window/response/im", json!(1.)),
        ("/0/response/re", json!(3.)),
        ("/0/reasons", json!(["Limited"])),
        ("/0/quantity", json!("Plant")),
    ] {
        let mut changed = result["trials"].clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        assert!(reanalyze(&config, "运行1", &changed).is_err(), "{pointer}");
    }
}
