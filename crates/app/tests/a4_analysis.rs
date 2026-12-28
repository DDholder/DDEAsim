use ddea_app::{
    BatchSuiteSpec, CBlockBuildConfig, CBlockBuildProfile, CBlockToolchain, DoublePulseEvalConfig,
    FrequencyUnit, ParasiticPolicy, PhaseUnit, ReportFormat, SampleSide, ShortWindowSpec,
    SignalDescriptor, SignalQuantity, SignalSeries, SourceKind, SweepCurveInput,
    SweepImportRequest, SweepPointInput, Timescale, WaveformDataset, WaveformSample,
    analyze_sweep_overlay, build_cblock_cache_key, build_comparison_report, compile_cblock_dll,
    compute_double_pulse_metrics, export_comparison_report, import_sweep_curve, load_batch_summary,
    load_waveform_fixture, lower_composite_run, preview_model_diff, preview_short_window,
    run_batch_suite, run_short_window_l2, scan_transitive_includes, validate_cblock_build_config,
};
use ddea_project::{read_json, read_project};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

fn a4_fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/app/fixtures/a4")
        .join(rel)
}

fn a3_fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/app/fixtures/a3")
        .join(rel)
}

#[test]
fn v09_model_diff_covers_valid_and_all_four_error_classes() {
    let v09_dir = a4_fixture("v09_model_diff");

    // 1. Valid L2 bindings on Buck schematic
    let valid_doc = read_json(v09_dir.join("buck_l2_valid.ddec")).unwrap();
    let valid_rep = preview_model_diff(Some(&v09_dir), &valid_doc);
    assert!(
        valid_rep.ok,
        "expected valid diff: {:?}",
        valid_rep.diagnostics
    );
    assert_eq!(valid_rep.items.len(), 2);
    assert_eq!(valid_rep.items[0].component_id, "Q1");
    assert_eq!(valid_rep.items[0].status, "ok");
    assert_eq!(
        valid_rep.items[0].pin_mapping.get("p").map(String::as_str),
        Some("D")
    );
    assert_eq!(
        valid_rep.items[0]
            .pin_mapping
            .get("drive")
            .map(String::as_str),
        Some("G")
    );
    assert_eq!(
        valid_rep.items[0].pin_mapping.get("n").map(String::as_str),
        Some("S")
    );
    assert!(
        valid_rep
            .netlist_preview
            .contains(".INCLUDE \"sic_mosfet_1200v.lib\"")
    );
    assert!(valid_rep.netlist_preview.contains("X_Q1"));
    assert!(valid_rep.netlist_preview.contains("X_D1"));

    // 2. Pin mismatch
    let pin_doc = read_json(v09_dir.join("buck_l2_pin_mismatch.ddec")).unwrap();
    let pin_rep = preview_model_diff(Some(&v09_dir), &pin_doc);
    assert!(!pin_rep.ok);
    assert!(
        pin_rep
            .diagnostics
            .iter()
            .any(|d| d.code == "model.pin_mismatch" && d.component_id == "Q1"),
        "{:?}",
        pin_rep.diagnostics
    );

    // 3. Missing driver / disconnected driveRef
    let drv_doc = read_json(v09_dir.join("buck_l2_missing_driver.ddec")).unwrap();
    let drv_rep = preview_model_diff(Some(&v09_dir), &drv_doc);
    assert!(!drv_rep.ok);
    assert!(
        drv_rep
            .diagnostics
            .iter()
            .any(|d| d.code == "model.missing_driver" && d.component_id == "Q1"),
        "{:?}",
        drv_rep.diagnostics
    );

    // 4. Unreadable model / missing SPICE file
    let unread_doc = read_json(v09_dir.join("buck_l2_unreadable.ddec")).unwrap();
    let unread_rep = preview_model_diff(Some(&v09_dir), &unread_doc);
    assert!(!unread_rep.ok);
    assert!(
        unread_rep
            .diagnostics
            .iter()
            .any(|d| d.code == "model.unreadable" && d.component_id == "Q1"),
        "{:?}",
        unread_rep.diagnostics
    );

    // 5. Folded network conflict (short on shunt capacitances, and open on series inductances)
    let conflict_doc = read_json(v09_dir.join("buck_l2_folded_conflict.ddec")).unwrap();
    let conflict_rep = preview_model_diff(Some(&v09_dir), &conflict_doc);
    assert!(!conflict_rep.ok);
    assert!(
        conflict_rep
            .diagnostics
            .iter()
            .any(|d| d.code == "model.folded_network_conflict" && d.component_id == "Q1"),
        "{:?}",
        conflict_rep.diagnostics
    );

    let mut open_doc = conflict_doc;
    open_doc["components"][1]["l2Config"]["parasiticPolicy"] = json!("open");
    let open_rep = preview_model_diff(Some(&v09_dir), &open_doc);
    assert!(!open_rep.ok);
    assert!(
        open_rep
            .diagnostics
            .iter()
            .any(|d| d.code == "model.folded_network_conflict" && d.component_id == "Q1"),
        "{:?}",
        open_rep.diagnostics
    );
}

#[test]
fn circuit_l1_separates_only_declared_device_models() {
    let mut project = read_project(a4_fixture("v09_model_diff/buck_l2_valid.ddec")).unwrap();
    let doc = &mut project.document;
    doc["ports"] = json!([]);
    doc["components"][1]["drive"] = json!("gate");
    doc["experiment"] = json!({
        "seed": 1, "toolchain": "DDEAsim", "endTime": 0.00004,
        "maxStep": 1e-7, "samplePeriod": 1e-7, "workload": {"kind":"circuit-l1"},
        "drives": [{"id":"gate", "frequency":100000, "duty":0.5}]
    });
    let original = doc.clone();
    let lowered = lower_composite_run(&project).unwrap();
    assert_eq!(project.document, original);
    assert_eq!(lowered.snapshot["resources"].as_array().unwrap().len(), 1);
    assert_eq!(
        lowered.snapshot["resources"][0]["relativePath"],
        "buck-model.json"
    );
    assert!(
        lowered.snapshot["model"]["components"][1]
            .get("l2Config")
            .is_none()
    );

    // 受限库、未引用的外部资源和非内置参数不能借器件卡获得执行权限。
    for (pointer, value) in [
        ("/resources/3/restricted", json!(true)),
        ("/resources/3/relativePath", json!("dpt_waveform.json")),
        ("/components/1/buildCommand", json!("external")),
    ] {
        let mut invalid = project.clone();
        if pointer.ends_with("buildCommand") {
            invalid.document["components"][1]["buildCommand"] = value;
        } else {
            *invalid.document.pointer_mut(pointer).unwrap() = value;
        }
        assert_eq!(
            lower_composite_run(&invalid).unwrap_err().code,
            "trust.denied"
        );
    }
}

#[test]
fn l1_lowering_projects_l2_metadata_without_touching_plain_l1_trust() {
    // Standalone L2-annotated Buck project lowers to clean L1 snapshot
    let l2_proj = read_project(a4_fixture("v09_model_diff/buck_l2_valid.ddec")).unwrap();
    let lowered = lower_composite_run(&l2_proj).unwrap();
    assert_eq!(lowered.format, "ddea.buck-start/1");
    assert_eq!(lowered.workload_kind, "buck-g1");
    let q1 = &lowered.snapshot["model"]["components"][1];
    assert_eq!(q1["id"], "Q1");
    assert!(q1.get("l2Model").is_none());
    assert!(q1.get("l2Config").is_none());
    assert_eq!(
        lowered.snapshot["resources"].as_array().unwrap().len(),
        1,
        "only L1 buck-model.json should remain in L1 snapshot"
    );

    // Composite L2-annotated Buck + PI control entry alias also lowers cleanly
    let tmp = tempfile::tempdir().unwrap();
    let a3_v06 = a3_fixture("v06_buck_coupled");
    for name in [
        "buck-model.json",
        "buck_pi.ddea",
        "buck_coupled.ddec",
        "buck_circuit_entry.ddec",
        "buck_control_entry.ddea",
    ] {
        fs::copy(a3_v06.join(name), tmp.path().join(name)).unwrap();
    }
    fs::copy(
        a4_fixture("v09_model_diff/sic_mosfet_1200v.json"),
        tmp.path().join("sic_mosfet_1200v.json"),
    )
    .unwrap();
    fs::copy(
        a4_fixture("v09_model_diff/sic_mosfet_1200v.lib"),
        tmp.path().join("sic_mosfet_1200v.lib"),
    )
    .unwrap();

    let mut coupled = read_json(tmp.path().join("buck_coupled.ddec")).unwrap();
    coupled["components"][1]["l2Model"] = json!("sic_mosfet_1200v.json");
    coupled["components"][1]["l2Config"] = json!({"driveRef": "S", "parasiticPolicy": "keep"});
    coupled["resources"]
        .as_array_mut()
        .unwrap()
        .push(json!({"relativePath": "sic_mosfet_1200v.lib"}));
    fs::write(
        tmp.path().join("buck_coupled.ddec"),
        serde_json::to_vec_pretty(&coupled).unwrap(),
    )
    .unwrap();

    let ctrl_entry = read_project(tmp.path().join("buck_control_entry.ddea")).unwrap();
    let lowered_ctrl = lower_composite_run(&ctrl_entry).unwrap();
    assert_eq!(lowered_ctrl.format, "ddea.buck-start/1");
    assert_eq!(
        lowered_ctrl.project_root,
        std::path::absolute(tmp.path()).unwrap()
    );

    // Plain L1 project WITHOUT l2Model/l2Config must still fail authorize_builtin if a .lib resource is declared
    let mut plain_bad = read_project(a3_v06.join("buck_coupled.ddec")).unwrap();
    plain_bad.document["resources"]
        .as_array_mut()
        .unwrap()
        .push(json!({"relativePath": "sic_mosfet_1200v.lib"}));
    fs::write(
        tmp.path().join("buck_coupled.ddec"),
        serde_json::to_vec_pretty(&plain_bad.document).unwrap(),
    )
    .unwrap();
    let plain_proj = read_project(tmp.path().join("buck_coupled.ddec")).unwrap();
    let err = lower_composite_run(&plain_proj).unwrap_err();
    assert_eq!(err.code, "trust.denied");
    assert_eq!(err.pointer, "/resources");
}

#[test]
fn v09_dpt_metrics_and_short_window_open_loop_replay() {
    // 1. DPT fixture evaluation
    let dpt_ds = load_waveform_fixture(&a4_fixture("v09_model_diff/dpt_waveform.json")).unwrap();
    let dpt_metrics =
        compute_double_pulse_metrics(&dpt_ds, &DoublePulseEvalConfig::default()).unwrap();
    assert!((dpt_metrics.vds_peak_v - 485.0).abs() < 1e-6);
    assert!(dpt_metrics.dv_dt_v_per_ns > 1.0);
    assert!(dpt_metrics.di_dt_a_per_ns > 0.1);
    assert!(dpt_metrics.e_on_j > 0.0);
    assert!(dpt_metrics.e_off_j > 0.0);

    // 2. L1 waveform with Left/Right jump-preserved gate edges
    let l1_ds = WaveformDataset {
        schema_version: "1.0".into(),
        fixture_id: "l1_buck_committed".into(),
        timescale: Timescale {
            time_unit: "s".into(),
            tick_seconds: 1e-8,
            epoch_seconds: 0.0,
        },
        signals: vec![
            SignalSeries {
                descriptor: SignalDescriptor {
                    id: "vbus".into(),
                    name: "Bus Voltage".into(),
                    quantity: SignalQuantity::Voltage,
                    unit: "V".into(),
                    kind: "analog".into(),
                },
                samples: vec![
                    WaveformSample {
                        time: 0.0,
                        side: SampleSide::Continuous,
                        value: 400.0,
                    },
                    WaveformSample {
                        time: 10e-6,
                        side: SampleSide::Continuous,
                        value: 400.0,
                    },
                ],
            },
            SignalSeries {
                descriptor: SignalDescriptor {
                    id: "iL".into(),
                    name: "Inductor Current".into(),
                    quantity: SignalQuantity::Current,
                    unit: "A".into(),
                    kind: "analog".into(),
                },
                samples: vec![
                    WaveformSample {
                        time: 0.0,
                        side: SampleSide::Continuous,
                        value: 18.0,
                    },
                    WaveformSample {
                        time: 10e-6,
                        side: SampleSide::Continuous,
                        value: 20.0,
                    },
                ],
            },
            SignalSeries {
                descriptor: SignalDescriptor {
                    id: "gate".into(),
                    name: "Committed Gate".into(),
                    quantity: SignalQuantity::Logic,
                    unit: "1".into(),
                    kind: "discrete".into(),
                },
                samples: vec![
                    WaveformSample {
                        time: 0.0,
                        side: SampleSide::Continuous,
                        value: 0.0,
                    },
                    WaveformSample {
                        time: 1.0e-6,
                        side: SampleSide::Left,
                        value: 0.0,
                    },
                    WaveformSample {
                        time: 1.0e-6,
                        side: SampleSide::Right,
                        value: 1.0,
                    },
                    WaveformSample {
                        time: 4.0e-6,
                        side: SampleSide::Left,
                        value: 1.0,
                    },
                    WaveformSample {
                        time: 4.0e-6,
                        side: SampleSide::Right,
                        value: 0.0,
                    },
                    WaveformSample {
                        time: 10.0e-6,
                        side: SampleSide::Continuous,
                        value: 0.0,
                    },
                ],
            },
        ],
        events: Vec::new(),
        analytical_reference: None,
    };

    let spec = ShortWindowSpec {
        start_time: 0.5e-6,
        end_time: 5.0e-6,
        gate_signal_id: "gate".into(),
        bus_voltage_signal_id: Some("vbus".into()),
        inductor_current_signal_id: Some("iL".into()),
        pre_run_s: 200e-9,
        temp_c: 125.0,
        parasitic_policy: ParasiticPolicy::Keep,
        model_id: Some("Q1".into()),
    };

    let preview = preview_short_window(&l1_ds, &spec).unwrap();
    assert!(preview.open_loop_replay);
    assert_eq!(preview.gate_transitions.len(), 2);
    assert!((preview.gate_transitions[0].time - 1.0e-6).abs() < 1e-12);
    assert!(preview.gate_transitions[0].side_preserved);
    assert_eq!(preview.gate_transitions[0].from_level, 0);
    assert_eq!(preview.gate_transitions[0].to_level, 1);
    assert!((preview.gate_transitions[1].time - 4.0e-6).abs() < 1e-12);
    assert!(preview.gate_transitions[1].side_preserved);
    assert!((preview.initial_bus_voltage_v - 400.0).abs() < 1e-9);
    assert!(preview.initial_current_a > 18.0);

    let v09_dir = a4_fixture("v09_model_diff");
    let valid_doc = read_json(v09_dir.join("buck_l2_valid.ddec")).unwrap();
    let res = run_short_window_l2(&l1_ds, &spec, Some(&valid_doc), Some(&v09_dir)).unwrap();
    assert!(res.open_loop_replay);
    assert_eq!(res.open_loop_label, "开环重放（不向 L1 反馈）");
    assert_eq!(res.convergence_status, "converged");
    assert!(
        res.metrics.vds_peak_v > 400.0,
        "expected inductive overshoot > Vbus"
    );
    assert!(res.metrics.dv_dt_v_per_ns > 0.0);
    assert!(res.metrics.di_dt_a_per_ns > 0.0);
    assert!(res.metrics.e_on_j > 0.0);
    assert!(res.metrics.e_off_j > 0.0);
    assert!(res.dataset.find_signal("vds").is_some());
    assert!(res.dataset.find_signal("id").is_some());
    assert!(res.dataset.find_signal("vgs").is_some());

    // Increasing Rg_on reduces dv/dt and increases E_on
    let mut slower_doc = valid_doc.clone();
    slower_doc["components"][1]["l2Config"]["rgOnOhm"] = json!(22.0);
    let slower = run_short_window_l2(&l1_ds, &spec, Some(&slower_doc), Some(&v09_dir)).unwrap();
    assert!(slower.metrics.e_on_j > res.metrics.e_on_j);
}

#[test]
fn v11_sweep_overlay_imports_unwraps_excludes_invalid_and_exports_reports() {
    let v11 = a4_fixture("v11_sweep");

    let l0 = import_sweep_curve(&SweepImportRequest {
        path: Some(v11.join("l0_analytical.json").display().to_string()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(l0.source_kind, SourceKind::L0Analytical);
    assert_eq!(l0.frequency_unit, FrequencyUnit::RadS);

    let l1 = import_sweep_curve(&SweepImportRequest {
        path: Some(v11.join("l1_injection.json").display().to_string()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(l1.source_kind, SourceKind::L1Injection);
    assert_eq!(l1.frequency_unit, FrequencyUnit::Hz);

    let proto = import_sweep_curve(&SweepImportRequest {
        path: Some(v11.join("prototype_measured.csv").display().to_string()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(proto.source_kind, SourceKind::PrototypeMeasured);
    assert_eq!(proto.loop_sign, -1);
    assert!((proto.operating_condition.temp_c.unwrap() - 38.5).abs() < 1e-9);
    assert_eq!(proto.retest_points.len(), 8);

    let overlay = analyze_sweep_overlay(&[l0, l1, proto], FrequencyUnit::Hz);
    assert!(overlay.ok, "{:?}", overlay.diagnostics);
    assert_eq!(overlay.curves.len(), 3);

    // L1 curve must exclude clipped (2500Hz), unlocked (3000Hz), amplitude_mismatch (4500Hz), modeChanged (20000Hz)
    let l1_res = &overlay.curves[1];
    assert_eq!(l1_res.invalid_points.len(), 4);
    let reasons: Vec<&str> = l1_res
        .invalid_points
        .iter()
        .map(|p| p.reason.as_deref().unwrap_or(""))
        .collect();
    assert!(reasons.contains(&"saturated"));
    assert!(reasons.contains(&"unlocked"));
    assert!(reasons.contains(&"amplitude_mismatch"));
    assert!(reasons.contains(&"mode_changed"));
    // Valid bands should NOT bridge across invalid gap (2000 Hz -> 8000 Hz)
    assert!(l1_res.valid_bands.len() >= 2);
    assert!(!l1_res.missing_bands.is_empty());
    assert!(l1_res.primary_phase_margin_deg.is_some());

    // Prototype curve with loopSign=-1 normalizes 47° + 180° = 227° -> -133°, PM ~ 47°
    let proto_res = &overlay.curves[2];
    let pm = proto_res.primary_phase_margin_deg.unwrap();
    assert!(
        pm > 35.0 && pm < 60.0,
        "expected ~47 deg PM after loopSign=-1 alignment, got {pm}"
    );

    // Multi-crossover (-180° mod 360°): -180° and -540° inside single contiguous band
    let multi = SweepCurveInput {
        curve_id: "multi_x".into(),
        label: "Multi Crossover".into(),
        source_kind: SourceKind::L0Analytical,
        frequency_unit: FrequencyUnit::RadS,
        phase_unit: PhaseUnit::Deg,
        loop_sign: 1,
        points: vec![
            SweepPointInput {
                freq: 10.0,
                mag_db: 20.0,
                phase: -90.0,
                ..Default::default()
            },
            SweepPointInput {
                freq: 100.0,
                mag_db: 0.0,
                phase: -135.0,
                ..Default::default()
            },
            SweepPointInput {
                freq: 300.0,
                mag_db: -8.0,
                phase: -180.0,
                ..Default::default()
            },
            SweepPointInput {
                freq: 1000.0,
                mag_db: -18.0,
                phase: -360.0,
                ..Default::default()
            },
            SweepPointInput {
                freq: 3000.0,
                mag_db: -28.0,
                phase: -540.0,
                ..Default::default()
            },
            SweepPointInput {
                freq: 6000.0,
                mag_db: -36.0,
                phase: -600.0,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let multi_res = analyze_sweep_overlay(&[multi], FrequencyUnit::RadS);
    let phase_crosses: Vec<_> = multi_res.curves[0]
        .crossovers
        .iter()
        .filter(|c| c.kind == "phase_neg180")
        .collect();
    assert_eq!(
        phase_crosses.len(),
        2,
        "expected both -180 and -540 crossovers"
    );
    assert!((phase_crosses[0].gain_margin_db.unwrap() - 8.0).abs() < 1e-6);
    assert!((phase_crosses[1].gain_margin_db.unwrap() - 28.0).abs() < 1e-6);

    // Export comparison report to .json, .md, and .html
    let batch = load_batch_summary(&a4_fixture("v10_pfc_batch/pfc_batch_summary.json")).unwrap();
    let report = build_comparison_report("A4 V10/V11 Comparison", Some(overlay), Some(batch));
    let tmp = tempfile::tempdir().unwrap();
    for (fmt, ext) in [
        (ReportFormat::Json, "json"),
        (ReportFormat::Markdown, "md"),
        (ReportFormat::Html, "html"),
    ] {
        let out_path = tmp.path().join(format!("report.{ext}"));
        let res = export_comparison_report(&report, fmt, &out_path).unwrap();
        assert!(res.bytes_written > 200);
        let body = fs::read_to_string(&out_path).unwrap();
        assert!(body.contains("L0_analytical"));
        assert!(body.contains("L1_injection"));
        assert!(body.contains("prototype_measured"));
        assert!(body.contains("amplitude_mismatch"));
        assert!(body.contains("case_01_pfc_nominal"));
    }
}

#[test]
fn v10_batch_summary_and_headless_suite_execution() {
    // 1. Pre-recorded summary loading enforces caseId ordering & allPassed=false guard
    let summary = load_batch_summary(&a4_fixture("v10_pfc_batch/pfc_batch_summary.json")).unwrap();
    let ids: Vec<&str> = summary.cases.iter().map(|c| c.case_id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "case_01_pfc_nominal",
            "case_02_pfc_lowline",
            "case_03_fault",
            "case_04_follow_on"
        ]
    );
    assert!(!summary.all_passed);
    assert_eq!(summary.completed_count, 2);
    assert_eq!(summary.failed_count, 1);
    assert_eq!(summary.not_executed_count, 1);
    assert!(summary.median_elapsed_ms > 0.0);
    assert!(summary.p95_elapsed_ms >= summary.median_elapsed_ms);

    // 2. Headless suite execution on pfc_batch_suite.json (with THD + L2 projection + CBlock failure + dependent not_executed)
    let suite_path = a4_fixture("v10_pfc_batch/pfc_batch_suite.json");
    let executed = load_batch_summary(&suite_path).unwrap();
    let exec_ids: Vec<&str> = executed.cases.iter().map(|c| c.case_id.as_str()).collect();
    assert_eq!(
        exec_ids,
        vec![
            "case_01_pfc_steady",
            "case_02_buck_l2_projected",
            "case_03_cblock_fail",
            "case_04_dep_blocked"
        ]
    );
    assert!(!executed.all_passed);
    assert_eq!(executed.completed_count, 1);
    assert_eq!(executed.failed_count, 1);
    assert_eq!(executed.not_executed_count, 2);

    let pfc = &executed.cases[0];
    assert_eq!(pfc.status, "completed");
    let m = pfc.metrics.as_ref().unwrap();
    assert!(
        (m.thd_percent.unwrap() - 5.0).abs() < 0.05,
        "expected ~5% THD, got {:?}",
        m.thd_percent
    );
    assert!((m.efficiency.unwrap() - 0.98).abs() < 1e-6);
    assert!(m.balance_residual_j.unwrap().abs() < 1e-6);

    assert!(pfc.solver_stats.is_none());
    let converted = &executed.cases[1];
    assert_eq!(converted.status, "not_executed");
    assert!(converted.solver_stats.is_none());
    assert_eq!(converted.output_bytes, 0);
    assert!(
        converted
            .not_executed_reason
            .as_deref()
            .unwrap()
            .contains("未执行求解")
    );
    assert_eq!(executed.cases[2].status, "failed");
    assert_eq!(executed.cases[3].status, "not_executed");
    assert!(
        executed.cases[3]
            .not_executed_reason
            .as_deref()
            .unwrap()
            .contains("case_03_cblock_fail")
    );

    // 3. Cancellation flag marks pending work cancelled
    let suite_json = read_json(&suite_path).unwrap();
    let suite: BatchSuiteSpec = serde_json::from_value(suite_json).unwrap();
    let cancel = AtomicBool::new(true);
    let cancelled = run_batch_suite(suite_path.parent().unwrap(), &suite, Some(&cancel), None);
    assert!(!cancelled.all_passed);
    assert_eq!(cancelled.cancelled_count, 3);
    assert_eq!(cancelled.not_executed_count, 1);
}

#[test]
fn v04_cblock_validation_transitive_closure_and_debug_release_compile() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("inc/sub")).unwrap();
    fs::write(
        root.join("inc/sub/helper.h"),
        "#ifndef HELPER_H\n#define HELPER_H\nstatic inline double clamp_d(double v) { return v > 1.0 ? 1.0 : (v < 0.0 ? 0.0 : v); }\n#endif\n",
    )
    .unwrap();
    fs::write(
        root.join("inc/ctrl_iface.h"),
        "#ifndef CTRL_IFACE_H\n#define CTRL_IFACE_H\n#include \"sub/helper.h\"\ntypedef struct { double kp; } BlockParams;\ntypedef struct { double vout; } BlockInputs;\ntypedef struct { double duty; } BlockOutputs;\ntypedef struct { double integral; } BlockState;\nvoid ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y);\nvoid ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y, BlockState *s, const BlockParams *p);\nvoid ddea_terminate(BlockState *s, const BlockParams *p);\n#endif\n",
    )
    .unwrap();
    fs::write(
        root.join("ctrl.c"),
        "#include \"ctrl_iface.h\"\nvoid ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y) { (void)p; s->integral = 0.0; y->duty = 0.0; }\nvoid ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y, BlockState *s, const BlockParams *p) { (void)t; double e = 12.0 - u->vout; s->integral += e * dt; y->duty = clamp_d(p->kp * e + s->integral); }\nvoid ddea_terminate(BlockState *s, const BlockParams *p) { (void)s; (void)p; }\n",
    )
    .unwrap();

    // Unsafe path/define/option rejections
    let bad_path = CBlockBuildConfig {
        sources: vec!["../outside.c".into()],
        ..Default::default()
    };
    assert_eq!(
        validate_cblock_build_config(root, &bad_path, None)
            .unwrap_err()
            .code,
        "cblock.unsafe_path"
    );

    let bad_define = CBlockBuildConfig {
        sources: vec!["ctrl.c".into()],
        defines: vec!["BAD;CMD=1".into()],
        ..Default::default()
    };
    assert_eq!(
        validate_cblock_build_config(root, &bad_define, None)
            .unwrap_err()
            .code,
        "cblock.invalid_define"
    );

    let bad_opt = CBlockBuildConfig {
        sources: vec!["ctrl.c".into()],
        extra_options: vec!["-Xclang".into()],
        ..Default::default()
    };
    assert_eq!(
        validate_cblock_build_config(root, &bad_opt, None)
            .unwrap_err()
            .code,
        "cblock.disallowed_option"
    );

    // Transitive header closure & cache key invalidation on transitive header edit
    let debug_cfg = CBlockBuildConfig {
        sources: vec!["ctrl.c".into()],
        include_dirs: vec!["inc".into()],
        defines: vec!["DDEA_TEST=1".into()],
        extra_options: vec!["-std=c11".into(), "-Wall".into()],
        toolchain: CBlockToolchain::Auto,
        profile: CBlockBuildProfile::Debug,
    };
    let closure1 = scan_transitive_includes(root, &debug_cfg, Some("inc/ctrl_iface.h")).unwrap();
    let header_paths: Vec<&str> = closure1
        .headers
        .iter()
        .map(|h| h.relative_path.as_str())
        .collect();
    assert!(header_paths.contains(&"inc/ctrl_iface.h"));
    assert!(header_paths.contains(&"inc/sub/helper.h"));

    let plan1 = build_cblock_cache_key(
        root,
        &debug_cfg,
        Some("inc/ctrl_iface.h"),
        "clang-msvc",
        true,
        "x86_64",
    )
    .unwrap();
    let plan2 = build_cblock_cache_key(
        root,
        &debug_cfg,
        Some("inc/ctrl_iface.h"),
        "clang-msvc",
        true,
        "x86_64",
    )
    .unwrap();
    assert_eq!(plan1.cache_key, plan2.cache_key);

    // Mutate transitive header -> cache key MUST change
    fs::write(
        root.join("inc/sub/helper.h"),
        "#ifndef HELPER_H\n#define HELPER_H\nstatic inline double clamp_d(double v) { return v > 0.95 ? 0.95 : (v < 0.05 ? 0.05 : v); }\n#endif\n",
    )
    .unwrap();
    let plan3 = build_cblock_cache_key(
        root,
        &debug_cfg,
        Some("inc/ctrl_iface.h"),
        "clang-msvc",
        true,
        "x86_64",
    )
    .unwrap();
    assert_ne!(plan1.cache_key, plan3.cache_key);

    // Real compilation: Debug (-O0 -g + symbols) and Release (-O2)
    let out_dir = root.join("build");
    let dbg_res = compile_cblock_dll(
        root,
        &debug_cfg,
        Some("inc/ctrl_iface.h"),
        &out_dir,
        "ctrl_pi",
    )
    .unwrap();
    assert!(
        dbg_res.ok,
        "debug compile failed: {}",
        dbg_res.compiler_output
    );
    assert!(
        dbg_res.has_debug_symbols,
        "expected debug symbols (.pdb or DWARF)"
    );
    assert!(dbg_res.symbol_path.as_ref().is_some_and(|p| p.is_file()));
    assert!(dbg_res.dll_path.as_ref().is_some_and(|p| p.is_file()));
    let abi = dbg_res.abi_metadata.unwrap();
    assert!(abi.has_ddea_init && abi.has_ddea_step && abi.has_ddea_terminate);

    let rel_cfg = CBlockBuildConfig {
        profile: CBlockBuildProfile::Release,
        ..debug_cfg
    };
    let rel_res = compile_cblock_dll(
        root,
        &rel_cfg,
        Some("inc/ctrl_iface.h"),
        &out_dir,
        "ctrl_pi",
    )
    .unwrap();
    assert!(
        rel_res.ok,
        "release compile failed: {}",
        rel_res.compiler_output
    );
    assert!(!rel_res.has_debug_symbols);
    assert_ne!(dbg_res.cache_key, rel_res.cache_key);
    assert!(rel_res.dll_path.as_ref().is_some_and(|p| p.is_file()));
}

#[test]
fn v09_electrical_gate_binds_actual_net_and_return() {
    for (kind, reference) in [("IGBT", "E"), ("Mosfet", "S"), ("Switch", "S")] {
        let doc = json!({"projectId":"physical-l2","components":[
            {"id":"Q1","type":kind,"p":"in","n":"sw","gate":"g_net",
                "l2Config":{"parasiticPolicy":"keep"}}
        ]});
        let report = preview_model_diff(None, &doc);
        assert!(report.ok, "{:?}", report.diagnostics);
        assert_eq!(report.items[0].drive_ref, reference);
        assert_eq!(report.items[0].pin_mapping["gate"], "G");
        assert!(report.netlist_preview.contains("X_Q1 in g_net sw "));
    }
}

#[test]
fn v09_project_without_disk_still_validates_inline_l2_config() {
    let doc = json!({
        "projectId": "unsaved-l2",
        "components": [
            {
                "id": "Q1",
                "type": "Switch",
                "p": "in",
                "n": "sw",
                "drive": "duty",
                "l2Config": {
                    "driveRef": "S",
                    "parasiticPolicy": "keep"
                }
            }
        ]
    });
    let rep = preview_model_diff(None, &doc);
    assert!(rep.ok, "{:?}", rep.diagnostics);
    assert_eq!(rep.items.len(), 1);
}
