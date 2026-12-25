use super::*;

fn fixture(name: &str) -> Result<Value> {
    let report = run(&Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/g3/pfc")
        .join(name))?;
    assert_eq!(report["ok"], true);
    assert_eq!(report["duration_ns"], 200_000_000);
    assert_eq!(report["replay"]["identical"], true);
    let trace = report["trace"].as_array().unwrap();
    assert_eq!(trace.len(), PERIODS as usize);
    let first_tick = report["first_tick"].as_u64().unwrap();
    for (i, row) in trace.iter().enumerate() {
        let tick = first_tick + i as u64;
        let sample = &row["sample"];
        assert_eq!(sample["tick"], tick);
        if i > 0 {
            let previous = &trace[i - 1]["end"];
            assert_eq!(sample["current_a"], previous["current_a"]);
            assert_eq!(sample["vdc_v"], previous["bus_v"]);
        }
        let mut cursor = tick * 20_000;
        for gate in row["gates"]["segments"].as_array().unwrap() {
            assert_eq!(gate["start_ns"], cursor);
            assert!(gate["end_ns"].as_u64().unwrap() > cursor);
            assert!(gate["fast_high"] != true || gate["fast_low"] != true);
            assert!(gate["line_high"] != true || gate["line_low"] != true);
            cursor = gate["end_ns"].as_u64().unwrap();
        }
        assert_eq!(cursor, (tick + 1) * 20_000);
    }
    let energy = &report["energy"];
    assert!(energy["imbalance_j"].as_f64().unwrap().abs() < 1e-7);
    let stored = |i: &Value, v: &Value| {
        (1e-3 * i.as_f64().unwrap().powi(2) + 680e-6 * v.as_f64().unwrap().powi(2)) / 2.
    };
    let first = &trace[0]["sample"];
    let last = &trace.last().unwrap()["end"];
    let delta =
        stored(&last["current_a"], &last["bus_v"]) - stored(&first["current_a"], &first["vdc_v"]);
    assert!((delta - energy["stored_delta_j"].as_f64().unwrap()).abs() < 1e-10);
    println!(
        "{name}：预热 {first_tick} 拍，封波 {} 拍，能量 {energy}，THD {}，求解统计 {}",
        report["blocked_periods"], report["thd"]["ratio"], report["solver"]
    );
    Ok(report)
}

#[test]
fn warm_closed_loop() -> Result<()> {
    let report = fixture("warm.json")?;
    assert!(report["first_tick"].as_u64().unwrap() >= 3 * CYCLES_PER_LINE);
    assert_eq!(report["locked_periods"], PERIODS);
    assert_eq!(report["blocked_periods"], 0);
    assert_eq!(report["zero_crossings"], 20);
    assert!((6.1..6.3).contains(&report["thd"]["fundamental_peak_a"].as_f64().unwrap()));
    assert_eq!(report["stability"]["window"].as_array().unwrap().len(), 10);
    assert!((199.5..200.5).contains(&report["energy"]["output_j"].as_f64().unwrap()));
    assert!(
        report["trace"][500]["sample"]["vac_v"]
            .as_f64()
            .unwrap()
            .is_sign_negative()
    );
    Ok(())
}

#[test]
fn cold_start_from_zero_with_passive_rectification() -> Result<()> {
    let report = fixture("cold.json")?;
    assert_eq!(report["first_tick"], 0);
    assert_eq!(report["zero_crossings"], 19);
    let trace = &report["trace"];
    assert_eq!(trace[0]["sample"]["vdc_v"], 0.);
    assert_eq!(trace[0]["sample"]["current_a"], 0.);
    assert_eq!(trace[250]["gates"]["blocked"], true);
    assert!(trace[250]["end"]["bus_v"].as_f64().unwrap() > 0.);
    assert_eq!(trace[9999]["gates"]["blocked"], false);
    assert!(report["thd"].is_null());
    Ok(())
}

#[test]
fn fault_at_zero_holds_integrators_and_rearms_after_dead_time() -> Result<()> {
    let report = fixture("fault.json")?;
    assert_eq!(report["blocked_periods"], 6);
    assert!(report["thd"].is_null());
    let trace = report["trace"].as_array().unwrap();
    assert_eq!(trace[4500]["gates"]["zero_crossing"], true);
    for row in &trace[4497..4503] {
        assert_eq!(row["gates"]["blocked"], true);
        for key in ["voltage_integral", "current_integral"] {
            assert_eq!(row["control"][key], trace[4496]["control"][key]);
        }
        let gates = row["gates"]["segments"].as_array().unwrap();
        assert_eq!(gates.len(), 1);
        for level in ["fast_high", "fast_low", "line_high", "line_low"] {
            assert_eq!(gates[0][level], false);
        }
    }
    let resume = &trace[4503];
    assert_eq!(resume["control"]["recovered"], true);
    assert_eq!(resume["gates"]["fault_cleared"], true);
    let blank = &resume["gates"]["segments"][0];
    assert_eq!(
        blank["end_ns"].as_u64().unwrap() - blank["start_ns"].as_u64().unwrap(),
        200
    );
    Ok(())
}

#[test]
fn known_third_harmonic_and_out_of_band_exclusion() -> Result<()> {
    let cells: Vec<_> = (0..PERIODS)
        .map(|k| {
            let theta = TAU * k as f64 / CYCLES_PER_LINE as f64;
            1. + 10. * theta.sin() + 0.3 * (3. * theta).cos() + 0.5 * (41. * theta).sin()
        })
        .collect();
    let spectrum = thd(&cells)?;
    assert!((spectrum["ratio"].as_f64().unwrap() - 0.03).abs() < 1e-12);
    assert!((spectrum["harmonic_peaks_a"][1].as_f64().unwrap() - 0.3).abs() < 1e-12);
    assert!(thd(&cells[1..]).is_err());
    assert!(thd(&vec![0.; PERIODS as usize]).is_err());
    Ok(())
}

#[test]
fn load_perturbation_changes_feedback_and_actual_gates() -> Result<()> {
    let run_load = |load_ohm| {
        let design = Design {
            format: "ddea.g3-pfc/1".into(),
            start: Start::Warm,
            load_ohm,
            fault: None,
        };
        simulate(&design, control_config())
    };
    let (light, _, _) = run_load(176.)?;
    let (heavy, _, _) = run_load(144.)?;
    let delta = |r: &Row| r.drive.gates.segments[1].end_ns - r.drive.gates.input.start_ns;
    assert!(heavy[250].drive.sample.current_a > light[250].drive.sample.current_a + 0.5);
    assert_ne!(delta(&light[250]), delta(&heavy[250]));
    Ok(())
}

#[test]
fn invalid_inputs_are_rejected() {
    let mut design = Design {
        format: "ddea.g3-pfc/1".into(),
        start: Start::Warm,
        load_ohm: 160.,
        fault: None,
    };
    for window in [[4, 4], [9, 3], [1, PERIODS + 1]] {
        design.fault = Some(window);
        assert!(design.validate().is_err());
    }
    design.fault = None;
    design.load_ohm = 0.;
    assert!(design.validate().is_err());
    assert!(
        serde_json::from_value::<Design>(json!({
            "format": "ddea.g3-pfc/1", "start": "cold", "load_ohm": 160., "bus_v": 400.
        }))
        .is_err()
    );
}
