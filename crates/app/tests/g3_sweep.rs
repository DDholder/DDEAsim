//! C4 实际计算结果经 JSON 及 A4 宿主形状往返。合成仪器行仅验证格式，不能作为样机证据。
use ddea_app::*;
use ddea_control::sweep;
use serde_json::{Value, json};
use std::f64::consts::TAU;

fn request(value: &Value) -> SweepImportRequest {
    SweepImportRequest {
        content_text: Some(value.to_string()),
        format: Some("json".into()),
        // 模拟面板提交的覆盖值，不能改写自带溯源的 C4 数据。
        source_kind: Some(SourceKind::L1Injection),
        frequency_unit: Some(FrequencyUnit::Hz),
        phase_unit: Some(PhaseUnit::Deg),
        label: Some("不应覆盖文件来源".into()),
        loop_sign: Some(1),
        ..Default::default()
    }
}

fn overlay(value: &Value) -> SweepOverlayResult {
    let curves = import_sweep_curves(&request(value)).unwrap();
    let wire = serde_json::to_value(curves).unwrap();
    let inputs: Vec<SweepCurveInput> = serde_json::from_value(wire).unwrap();
    let result = analyze_sweep_overlay(&inputs, FrequencyUnit::Hz);
    serde_json::from_value(serde_json::to_value(result).unwrap()).unwrap()
}

fn reference_config() -> Value {
    serde_json::from_str(include_str!("../../../tests/control/c4/sweep.json")).unwrap()
}

#[test]
fn actual_c4_reference_keeps_both_curves_without_claiming_l1_or_hardware() {
    let report = sweep::analyze(reference_config()).unwrap();
    assert_eq!(
        import_sweep_curve(&request(&report)).unwrap_err().code,
        "sweep.multiple_curves"
    );
    let result = overlay(&report);
    assert!(result.ok, "{:?}", result.diagnostics);
    let [l0, injected] = result.curves.as_slice() else {
        panic!("应同时导入两条曲线")
    };
    assert_eq!(l0.source_kind, SourceKind::L0Analytical);
    assert_eq!(injected.source_kind, SourceKind::Software);
    assert_ne!(l0.curve_id, injected.curve_id);
    assert_eq!(injected.valid_points.len(), 10);
    assert_eq!(injected.valid_points[0].freq_hz, 100. / TAU);
    let trace = injected.operating_condition.c4.as_ref().unwrap();
    assert_eq!(trace.hardware_status, HardwareStatus::Pending);
    assert_eq!(trace.amplitude, Some(0.02));
    assert_eq!(json!(trace.original), report["injected"]["original"]);
    assert_eq!(
        injected.operating_condition.return_point.as_deref(),
        Some("loop.return")
    );
    let crossing = &report["injected"]["margins"]["gain_crossings"][0];
    assert_eq!(
        injected.primary_gain_crossover_rad_s,
        crossing["omega_rad_s"].as_f64()
    );
    assert_eq!(
        injected.primary_phase_margin_deg,
        crossing["phase_margin_deg"].as_f64()
    );
    assert!(injected.primary_gain_margin_db.is_none());

    let external = json!({"format":"ddea.response/1", "software": report["injected"]["original"]});
    let pending = sweep::analyze(external.clone()).unwrap();
    for value in [&external, &pending, &external["software"]] {
        let input = import_sweep_curve(&request(value)).unwrap();
        assert_eq!(input.source_kind, SourceKind::Software);
        assert_eq!(input.frequency_unit, FrequencyUnit::RadS);
        assert_eq!(
            input.operating_condition.c4.unwrap().hardware_status,
            HardwareStatus::Pending
        );
    }
}

#[test]
fn actual_limited_trial_never_uses_a_single_amplitude_or_cached_margin() {
    let mut config = reference_config();
    config["output_limit"] = json!(0.025);
    let mut report = sweep::analyze(config).unwrap();
    let trial = &report["trials"][0];
    assert!(trial["response"].is_null() && trial["half"]["window"]["response"].is_object());
    let imported = import_sweep_curves(&request(&report)).unwrap();
    assert_eq!(imported[1].points[0].clipped, Some(true));
    assert_eq!(imported[1].points[0].valid, Some(false));
    report["injected"]["margins"] = json!({"gain_crossings":[{"omega_rad_s":100.0}]});
    let result = overlay(&report);
    let c = &result.curves[1];
    assert!(
        c.invalid_points[0]
            .reason
            .as_ref()
            .unwrap()
            .contains("Limited")
    );
    assert_eq!(c.missing_bands[0].start_rad_s, 100.);
    assert!(c.crossovers.iter().all(|x| x.omega_rad_s > 100.));
    assert!(json!(c)["invalidPoints"][0]["magDb"].is_null());
    report["trials"][0]["response"] = report["trials"][0]["half"]["window"]["response"].clone();
    assert!(import_sweep_curves(&request(&report)).is_err());
}

#[test]
fn desktop_shape_round_trip_keeps_null_readings_and_source_checks() {
    let mut curves = import_sweep_curves(&request(&synthetic_pair())).unwrap();
    let result = analyze_sweep_overlay(&curves, FrequencyUnit::RadS);
    let mut wire = json!(result);
    for curve in wire["curves"].as_array_mut().unwrap() {
        curve["points"] = curve["validPoints"].clone();
        for point in curve["invalidPoints"].as_array_mut().unwrap() {
            point["invalidReason"] = point["reason"].clone();
        }
    }
    let restored: SweepOverlayResult = serde_json::from_str(&wire.to_string()).unwrap();
    let exported = json!(build_comparison_report("宿主往返", Some(restored), None));
    let point = &exported["sweepOverlay"]["curves"][1]["invalidPoints"][0];
    assert!(point["magDb"].is_null() && point["phaseDeg"].is_null());
    assert_eq!(point["reason"], "missing gain or phase");
    curves[0].source_kind = SourceKind::PrototypeMeasured;
    assert!(!analyze_sweep_overlay(&curves, FrequencyUnit::RadS).ok);
    assert!(import_sweep_curve(&request(&json!(curves[0]))).is_err());
}

fn synthetic_pair() -> Value {
    // 两条不同的合成测试曲线，不引用任何样机，也不声称通过验收。
    json!({"format":"ddea.response/1",
        "software": {"source":"software", "source_id":"合成模型",
            "operating_point":"48 V，5 A", "injection":"error", "response":"feedback",
            "quantity":"loop_gain", "frequency_unit":"Hz", "gain_unit":"dB", "phase_unit":"deg",
            "points":[{"frequency":1,"gain":6,"phase":-155},{"frequency":4,"gain":-3,"phase":170}]},
        "hardware": {"source":"hardware", "source_id":"仅用于格式回归的合成仪器行",
            "operating_point":"48 V，5 A", "injection":"error", "response":"feedback",
            "quantity":"negated_loop_gain", "frequency_unit":"rad/s", "gain_unit":"linear", "phase_unit":"rad",
            "points":[{"frequency":TAU,"gain":10,"phase":10f64.to_radians()},
                {"frequency":4.*TAU,"gain":1,"phase":(-10f64).to_radians()},
                {"frequency":5.*TAU,"gain":null,"phase":0.},
                {"frequency":6.*TAU,"gain":1,"phase":0.,"gap":"跨模式"},
                {"frequency":8.*TAU,"gain":0.5,"phase":1.},
                {"frequency":9.*TAU,"gap":"限幅"}]}
    })
}

#[test]
fn instrument_format_only_normalizes_units_sign_and_disjoint_bands() {
    let request_data = synthetic_pair();
    let report = sweep::analyze(request_data.clone()).unwrap();
    for value in [&request_data, &report] {
        let result = overlay(value);
        assert!(result.ok);
        let c = &result.curves[1];
        assert_eq!(c.source_kind, SourceKind::PrototypeMeasured);
        assert_eq!(
            c.operating_condition.c4.as_ref().unwrap().hardware_status,
            HardwareStatus::Imported
        );
        assert_eq!(c.loop_sign, -1);
        assert_eq!(c.valid_points[0].mag_db, 20.);
        assert_eq!(c.valid_points[0].phase_deg, -170.);
        assert_eq!(c.valid_points[1].phase_deg, -190.);
        assert_eq!(c.valid_points[2].band_index, 1);
        assert_eq!(c.valid_bands.len(), 2);
        assert_eq!(c.missing_bands.len(), 2);
        assert_eq!(c.invalid_points.len(), 3);
        assert_eq!(c.crossovers.len(), 2);
        assert_eq!(c.primary_phase_margin_deg, Some(-10.));
        assert!((c.primary_gain_margin_db.unwrap() + 10.).abs() < 1e-10);
        assert!((c.primary_phase_crossover_rad_s.unwrap() / TAU - 2.).abs() < 1e-10);
        let comparison = build_comparison_report("合成格式回归", Some(result), None);
        for output in [
            render_comparison_markdown(&comparison),
            render_comparison_html(&comparison),
        ] {
            for expected in ["48 V，5 A", "未验收", "−L", "跨模式", "feedback", "限幅"] {
                assert!(output.contains(expected));
            }
            assert!(!output.contains("NaN"));
        }
    }
}

#[test]
fn plant_and_closed_loop_never_report_stability_margins() {
    let mut curve = synthetic_pair()["software"].clone();
    for quantity in ["plant", "closed_loop"] {
        curve["quantity"] = json!(quantity);
        let result = overlay(&curve);
        assert_eq!(result.curves[0].valid_points.len(), 2);
        assert!(result.curves[0].crossovers.is_empty());
    }
}

#[test]
fn mismatches_and_invalid_grids_fail_without_partial_import() {
    for key in [
        "source",
        "operating_point",
        "injection",
        "response",
        "quantity",
        "gain_unit",
    ] {
        let mut data = synthetic_pair();
        data["hardware"][key] = json!("不匹配");
        assert!(import_sweep_curves(&request(&data)).is_err());
    }
    let mut record = synthetic_pair()["hardware"].clone();
    record["points"][1]["frequency"] = json!(TAU);
    assert!(import_sweep_curves(&request(&record)).is_err());
    let mut report = sweep::analyze(reference_config()).unwrap();
    report["ok"] = json!(false);
    assert!(import_sweep_curves(&request(&report)).is_err());
    assert!(import_sweep_curves(&request(&reference_config())).is_err());
}
