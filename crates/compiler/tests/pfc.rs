//! UC26 闭环、有符号反馈、独立积分与整拍拒绝。
use anyhow::Result;
use ddea_compiler::pfc::run;
use ddea_kernel::pfc_plant::{DrivenPlant, GateSegment, Plant, State};
use serde_json::{Value, json};
use std::cell::Cell;

fn check(config: &Value) -> Result<Value> {
    let mut rows = 0;
    let mut first = Value::Null;
    let mut previous = Value::Null;
    let mut peak = 0_f64;
    let mut limited = [0_u64; 2];
    let mut bus_sum = 0.;
    let mut blocked = Vec::new();
    let mut input = 0.;
    let mut output = 0.;
    let mut loss = 0.;
    let mut initial = 0.;
    let storage = |i: &Value, v: &Value| {
        (1e-3 * i.as_f64().unwrap().powi(2) + 680e-6 * v.as_f64().unwrap().powi(2)) / 2.
    };
    let summary = run(config, &|| false, &mut |row| {
        let sample = &row["sample"];
        let tick = sample["tick"].as_u64().unwrap();
        let frame = &row["control"];
        assert_eq!(frame["current_tick"], tick);
        if rows > 0 {
            let feedback = match config["currentSource"].as_str() {
                Some("previousMean") => &previous["mean_current_a"],
                Some("previousTimed") => &previous["timed_current_a"],
                _ => &previous["end"]["current_a"],
            };
            assert!(feedback.is_number());
            assert_eq!(sample["current_a"], *feedback);
            assert_eq!(row["boundary_current_a"], previous["end"]["current_a"]);
            assert_eq!(sample["vdc_v"], previous["end"]["bus_v"]);
            assert_eq!(tick, previous["sample"]["tick"].as_u64().unwrap() + 1);
        } else {
            first = row.clone();
            initial = storage(&row["boundary_current_a"], &sample["vdc_v"]);
            if config["start"] == "cold" {
                assert_eq!(tick, 0);
                assert_eq!(sample["current_a"], 0.);
                assert_eq!(initial, 0.);
            }
        }
        if tick % 500 == 0 {
            let ac = sample["vac_v"].as_f64().unwrap();
            assert_eq!(ac, 0.);
            assert_eq!(ac.is_sign_negative(), tick % 1000 == 500);
        }
        let off = row["gates"]["blocked"] == true;
        if off {
            blocked.push(rows);
            if rows > 0 {
                for name in ["current_integral", "voltage_integral"] {
                    assert_eq!(frame[name], previous["control"][name]);
                }
            }
        }
        let mut cursor = tick * 20_000;
        for segment in row["gates"]["segments"].as_array().unwrap() {
            assert_eq!(segment["start_ns"], cursor);
            let next = segment["end_ns"].as_u64().unwrap();
            assert!(cursor < next);
            for (hi, lo) in [("fast_high", "fast_low"), ("line_high", "line_low")] {
                let (h, l) = (
                    segment[hi].as_bool().unwrap(),
                    segment[lo].as_bool().unwrap(),
                );
                assert!(!(h && l));
                assert!(!off || !(h || l));
            }
            cursor = next;
        }
        assert_eq!(cursor, (tick + 1) * 20_000);
        peak = peak.max(row["peak_abs_current_a"].as_f64().unwrap());
        bus_sum += sample["vdc_v"].as_f64().unwrap();
        limited[0] += u64::from(frame["voltage_limited"] == true);
        limited[1] += u64::from(frame["current_limited"] == true);
        input += row["input_j"].as_f64().unwrap();
        output += row["output_j"].as_f64().unwrap();
        loss += row["loss_j"].as_f64().unwrap();
        previous = row.clone();
        rows += 1;
        Ok(())
    })?;
    assert_eq!(rows, 10_000);
    let last = &summary["warmup_last"];
    if config["start"] == "warm" {
        let feedback = match config["currentSource"].as_str() {
            Some("previousMean") => &last["mean_current_a"],
            Some("previousTimed") => &last["timed_current_a"],
            _ => &last["end"]["current_a"],
        };
        assert_eq!(first["sample"]["current_a"], *feedback);
        assert_eq!(first["boundary_current_a"], last["end"]["current_a"]);
        assert_eq!(first["sample"]["vdc_v"], last["end"]["bus_v"]);
        assert_eq!(
            first["control"]["peak_a"],
            last["control"]["published_peak_a"]
        );
        assert_eq!(
            summary["first_tick"],
            last["sample"]["tick"].as_u64().unwrap() + 1
        );
    } else {
        assert!(last.is_null());
    }
    assert_eq!(summary["design"], *config);
    assert_eq!(summary["solver"]["method"], "segmented_gauss_legendre4");
    assert_eq!(summary["peak_abs_current_a"], peak);
    assert_eq!(summary["voltage_limited_periods"], limited[0]);
    assert_eq!(summary["current_limited_periods"], limited[1]);
    assert_eq!(summary["mean_bus_v"], bus_sum / 10_000.);
    assert_eq!(summary["blocked_periods"], blocked.len());
    let stored = storage(&previous["end"]["current_a"], &previous["end"]["bus_v"]) - initial;
    assert!((input - output - loss - stored).abs() < 1e-7);
    if config["start"] == "cold" {
        assert!(!blocked.is_empty());
        assert_eq!(blocked, (0..blocked.len()).collect::<Vec<_>>());
        assert!(summary["thd"].is_null() && summary["thd_reason"].is_string());
    } else if config.get("fault").is_some() {
        assert_eq!(blocked, (4497..4503).collect::<Vec<_>>());
        assert!(summary["thd"].is_null() && summary["thd_reason"].is_string());
    } else {
        assert!(blocked.is_empty());
        assert_eq!(summary["zero_crossings"], 20);
        assert_eq!(
            summary["thd"]["harmonic_peaks_a"].as_array().unwrap().len(),
            39
        );
    }
    println!(
        "工况 {config}，预热 {} 拍，母线 {} V，THD {}，能量误差 {} J",
        summary["first_tick"],
        summary["mean_bus_v"],
        summary["thd"]["ratio"],
        summary["energy"]["imbalance_j"]
    );
    Ok(summary)
}

#[test]
fn uc26_baseline_feedback_fault_and_load() -> Result<()> {
    let nominal = check(&json!({"start":"warm", "load_ohm":160}))?;
    assert!((nominal["mean_bus_v"].as_f64().unwrap() - 399.9991).abs() < 0.003);
    assert!((nominal["thd"]["ratio"].as_f64().unwrap() - 0.0680465).abs() < 0.0001);
    check(&json!({"start":"cold", "load_ohm":160}))?;
    check(&json!({"start":"warm", "load_ohm":160, "fault":[4497,4503]}))?;
    let heavy = check(&json!({"start":"warm", "load_ohm":144}))?;
    let light = check(&json!({"start":"warm", "load_ohm":176}))?;
    assert!(heavy["energy"]["output_j"].as_f64() > light["energy"]["output_j"].as_f64());
    Ok(())
}

#[test]
fn uc26_sampling_and_gains() -> Result<()> {
    for cfg in [
        json!({"start":"warm","load_ohm":160,"currentSource":"previousMean"}),
        json!({"start":"warm","load_ohm":160,"currentSource":"previousTimed","sampleAtNs":10000}),
        json!({"start":"warm","load_ohm":160,"voltageKp":0.08,"voltageKi":2.0}),
    ] {
        check(&cfg)?;
    }
    Ok(())
}

#[test]
fn uc26_invalid_or_cancelled_stops_without_further_emission() {
    for extra in [
        json!({"unused":0}),
        json!({"fault":[0,10001]}),
        json!({"fault":[1,1]}),
        json!({"currentSource":"previousTimed"}),
        json!({"sampleAtNs":10}),
        json!({"currentSource":"previousTimed","sampleAtNs":20000}),
        json!({"currentSource":"previousTimed","sampleAtNs":0}),
        json!({"currentSource":"future"}),
        json!({"voltageKp":-1}),
        json!({"voltageKi":null}),
        json!({"load_ohm":0.}),
        json!({"start":"idle"}),
    ] {
        let mut config = json!({"start":"warm","load_ohm":160});
        config
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(run(&config, &|| false, &mut |_| panic!("非法工况不应提交")).is_err());
    }
    let count = Cell::new(0);
    let cold = json!({"start":"cold","load_ohm":160});
    let error = run(&cold, &|| count.get() >= 3, &mut |_| {
        count.set(count.get() + 1);
        Ok(())
    })
    .unwrap_err();
    assert_eq!(count.get(), 3);
    assert!(error.to_string().contains("取消"));
    assert!(
        run(&cold, &|| false, &mut |_| anyhow::bail!("写入失败"))
            .unwrap_err()
            .to_string()
            .contains("写入失败")
    );
}

#[test]
fn uc26_gauss_timed_sample_and_rk4_reference() -> Result<()> {
    let start = State {
        current_a: 2.,
        bus_v: 400.,
    };
    let mut power = DrivenPlant::new(Plant::default(), start)?;
    let initial = power.clone();
    let charging = GateSegment {
        start_ns: 0,
        end_ns: 20000,
        fast_low: true,
        line_low: true,
        ..Default::default()
    };
    let short = GateSegment {
        end_ns: 19999,
        ..charging
    };
    assert!(power.step_gauss(&[short], Some(12345)).is_err());
    assert_eq!(power, initial);
    assert!(power.step_gauss(&[charging], Some(0)).is_err());
    assert_eq!(power, initial);
    let (cycle, sampled) = power.step_gauss(&[charging], Some(12345))?;
    // 两臂下管导通时功率级解耦，交流侧为正弦激励的 RL，母线侧为 RC 放电。
    let current = |t: f64| {
        let omega = std::f64::consts::TAU * 50.;
        let alpha = 0.35 / 1e-3;
        let decay = (-alpha * t).exp();
        let (s, c) = (omega * t).sin_cos();
        2. * decay
            + 230. * std::f64::consts::SQRT_2 / 1e-3 * (alpha * s - omega * c + omega * decay)
                / (alpha * alpha + omega * omega)
    };
    assert!((sampled.unwrap() - current(12345e-9)).abs() < 1e-11);
    assert!((cycle.end.current_a - current(20e-6)).abs() < 1e-11);
    assert!((cycle.end.bus_v - 400. * (-20e-6_f64 / (160. * 680e-6)).exp()).abs() < 1e-10);

    // 两臂异侧导通和全关断续流分别覆盖同步过零及二极管截止。
    for gate in [
        GateSegment {
            fast_high: true,
            fast_low: false,
            ..charging
        },
        GateSegment {
            end_ns: 20000,
            ..Default::default()
        },
    ] {
        let reference = initial.clone().step(&[gate])?;
        let (actual, held) = initial.clone().step_gauss(&[gate], None)?;
        assert!(held.is_none());
        assert!(actual.roots > 0);
        assert_eq!(actual.zero_crossings, reference.zero_crossings);
        for (x, y) in [
            (actual.end.current_a, reference.end.current_a),
            (actual.end.bus_v, reference.end.bus_v),
            (actual.mean_current_a, reference.mean_current_a),
            (actual.input_j, reference.input_j),
            (actual.output_j, reference.output_j),
            (actual.loss_j, reference.loss_j),
            (actual.stored_delta_j, reference.stored_delta_j),
        ] {
            assert!((x - y).abs() < 1e-10, "四阶解与独立参考超差，{x} 对 {y}");
        }
    }
    Ok(())
}

#[test]
fn uc26_unstable_warmup_never_publishes_thd() {
    let config = json!({"start":"warm","load_ohm":144,"voltageKp":0.,"voltageKi":0.});
    let error = run(&config, &|| false, &mut |_| panic!("预热失败不得发布窗口")).unwrap_err();
    assert!(error.to_string().contains("无法报告 THD"));
}
