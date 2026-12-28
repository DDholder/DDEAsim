//! L1 案例由实际 CLI 生成。两份外部数据是独立合成的格式夹具，无样机验收含义。
use ddea_app::*;
use serde_json::{Value, json};
use std::f64::consts::TAU;
use std::path::Path;

fn load(file: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/control/unified/sweep")
        .join(file);
    ddea_project::parse_json(&std::fs::read(path).unwrap()).unwrap()
}

fn request(v: &Value) -> SweepImportRequest {
    SweepImportRequest {
        content_text: Some(v.to_string()),
        format: Some("json".into()),
        source_kind: Some(SourceKind::PrototypeMeasured),
        label: Some("不得覆盖".into()),
        loop_sign: Some(-1),
        frequency_unit: Some(FrequencyUnit::RadS),
        phase_unit: Some(PhaseUnit::Rad),
        ..Default::default()
    }
}
fn import(v: &Value) -> SweepCurveInput {
    let curve = import_sweep_curve(&request(v)).unwrap();
    serde_json::from_value(json!(curve)).unwrap()
}
fn seal(v: &mut Value) {
    v.as_object_mut().unwrap().remove("manifestSha256");
    v["manifestSha256"] = ddea_project::sha256(v.to_string().as_bytes()).into();
}

#[test]
fn uc28_real_l1_manifest_recomputes_trials_and_rejects_forged_labels_and_cached_results() {
    let original = load("l1-result.json");
    let input = import(&original);
    assert_eq!(input.source_kind, SourceKind::L1Injection);
    assert_eq!(input.loop_sign, 1);
    assert_eq!(input.frequency_unit, FrequencyUnit::Hz);
    assert_eq!(
        input.operating_condition.c4.as_ref().unwrap().amplitude,
        Some(0.002)
    );
    let result = analyze_sweep_overlay(std::slice::from_ref(&input), FrequencyUnit::Hz);
    assert!(result.ok, "{:?}", result.diagnostics);
    assert_eq!(result.comparisons[0].status, "missing");
    let curve = &result.curves[0];
    assert_eq!(curve.valid_points.len(), 2);
    assert_eq!(curve.invalid_points.len(), 1);
    assert_eq!(
        curve.invalid_points[0].reason.as_deref(),
        Some("未达到稳态")
    );
    assert_eq!(curve.crossovers.len(), 1);
    let expected = &original["injected"]["original"]["points"][0];
    assert_eq!(
        curve.valid_points[0].phase_deg,
        expected["phase"].as_f64().unwrap()
    );
    for (key, value) in [
        ("status", json!("failed")),
        ("recordComplete", json!(false)),
        ("S", json!(0)),
        ("runId", json!("")),
        ("sourceKind", json!("software")),
        ("engine", json!("reference")),
        ("hardware_status", json!("imported")),
    ] {
        let mut malformed = original.clone();
        malformed[key] = value;
        seal(&mut malformed);
        assert!(import_sweep_curve(&request(&malformed)).is_err(), "{key}");
    }
    for pointer in [
        "/manifestSha256",
        "/injected/original/points/0/gain",
        "/trials/0/full/amplitude",
    ] {
        let mut malformed = original.clone();
        *malformed.pointer_mut(pointer).unwrap() = json!(123);
        if pointer != "/manifestSha256" {
            seal(&mut malformed);
        }
        assert!(
            import_sweep_curve(&request(&malformed)).is_err(),
            "{pointer}"
        );
    }
    let mut mutated = input;
    mutated
        .operating_condition
        .c4
        .as_mut()
        .unwrap()
        .original
        .points[0]
        .gain = Some(0.);
    assert!(!analyze_sweep_overlay(&[mutated], FrequencyUnit::Hz).ok);
}

#[test]
fn uc28_independent_external_grid_converts_units_unwraps_both_directions_and_never_bridges_gaps() {
    for name in ["external-synthetic.json", "external-hz.json"] {
        let curve = import(&load(name));
        assert_eq!(curve.source_kind, SourceKind::Software);
        let res = analyze_sweep_overlay(&[curve], FrequencyUnit::RadS);
        assert!(res.ok);
        let c = &res.curves[0];
        assert_eq!(
            (
                c.valid_bands.len(),
                c.invalid_points.len(),
                c.crossovers.len()
            ),
            (2, 1, 10)
        );
        assert_eq!(c.invalid_points[0].reason.as_deref(), Some("合成缺测点"));
        assert!((c.valid_points[1].phase_deg + 190.).abs() < 1e-10);
        assert!((c.valid_points[5].phase_deg - 190.).abs() < 1e-10);
        for kind in ["gain_0db", "phase_neg180"] {
            let points: Vec<_> = c.crossovers.iter().filter(|p| p.kind == kind).collect();
            assert_eq!(points.len(), 5);
            for (p, f) in points.iter().zip([125., 250., 500., 2000., 4000.]) {
                // 等幅反号、相角对称，交越一定发生在对数频率中点。
                let expected = f * 2f64.sqrt();
                assert!((p.freq_hz - expected).abs() < 1e-8);
                assert!((p.omega_rad_s - expected * TAU).abs() < 1e-7);
                assert!(!(1000.0..=2000.0).contains(&p.freq_hz));
            }
        }
    }
    for quantity in ["plant", "closed_loop"] {
        let mut v = load("external-hz.json");
        v["curve"]["quantity"] = quantity.into();
        let res = analyze_sweep_overlay(&[import(&v)], FrequencyUnit::Hz);
        assert!(res.ok && res.curves[0].crossovers.is_empty());
        assert!(
            res.curves[0].primary_gain_margin_db.is_none()
                && res.curves[0].primary_phase_margin_deg.is_none()
        );
    }
}

#[test]
fn uc28_reports_separate_external_provenance_and_include_only_aligned_differences() {
    let l1 = import(&load("l1-result.json"));
    let ext = load("external-synthetic.json");
    let compare = |v: &Value| analyze_sweep_overlay(&[l1.clone(), import(v)], FrequencyUnit::Hz);
    let result = compare(&ext);
    let pair = &result.comparisons[0];
    assert_eq!(pair.status, "synthetic");
    assert_eq!(pair.compared, 2);
    assert!(pair.differences[4]["gainDb"].is_null());
    assert!(pair.differences[5]["phaseDeg"].is_null());
    assert!((pair.differences[2]["gainDb"].as_f64().unwrap() - 15.576848301764269).abs() < 1e-9);
    let report = build_comparison_report("UC28 合成导入与 L1 复测", Some(result), None);
    for text in [
        render_comparison_markdown(&report),
        render_comparison_html(&report),
        json!(report).to_string(),
    ] {
        for marker in [
            "合成外部夹具",
            "样机待验",
            "不确定度",
            "合成校准条目-UC28",
            "−C/X",
            "0.002 / 0.001",
            "合成缺测点",
            "未达到稳态",
            "ctrl_pi/duty:X",
            "rad/s",
        ] {
            assert!(text.contains(marker), "{marker}");
        }
    }
    let mut unverified = ext;
    unverified["synthetic"] = false.into();
    unverified["calibration"] = Value::Null;
    assert_eq!(compare(&unverified).comparisons[0].status, "unverified");
    unverified["curve"]["operating_point"] = "其他工况".into();
    assert_eq!(compare(&unverified).comparisons[0].status, "incompatible");
    unverified["uncertainty"]["gainDb"] = (-1.).into();
    assert!(import_sweep_curve(&request(&unverified)).is_err());
}
