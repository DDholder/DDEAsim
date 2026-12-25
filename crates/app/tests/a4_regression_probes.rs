use ddea_app::{
    BatchCaseSpec, BatchSuiteSpec, CBlockBuildConfig, CBlockBuildProfile, CBlockToolchain,
    FrequencyUnit, ParasiticPolicy, PhaseUnit, SampleSide, ShortWindowSpec, SignalDescriptor,
    SignalQuantity, SignalSeries, SourceKind, SweepCurveInput, SweepImportRequest, SweepPointInput,
    Timescale, WaveformDataset, WaveformSample, analyze_sweep_overlay, compile_cblock_dll,
    import_sweep_curve, preview_model_diff, preview_short_window, run_batch_suite,
    run_short_window_l2, scan_transitive_includes, validate_cblock_build_config,
};
use serde_json::json;
use std::{fs, process::Command, sync::atomic::AtomicBool};

#[test]
fn cblock_security_rejects_traversal_reparse_and_flag_injection() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("inc")).unwrap();
    fs::create_dir_all(root.join("outside_target")).unwrap();
    fs::write(
        root.join("outside_target/evil.c"),
        "void ddea_step(void){}\n",
    )
    .unwrap();
    fs::write(root.join("inc/good.h"), "#define X 1\n").unwrap();
    fs::write(
        root.join("good.c"),
        "#include \"good.h\"\nvoid ddea_step(void){}\n",
    )
    .unwrap();

    for bad in [
        "../escape.c",
        "inc/../../escape.c",
        r"C:\Windows\System32\calc.c",
        "/etc/passwd",
        r"\\server\share\x.c",
        "good.c\0.h",
        "CON.c",
        "NUL",
        "COM1.c",
    ] {
        let cfg_src = CBlockBuildConfig {
            sources: vec![bad.into()],
            ..Default::default()
        };
        assert_eq!(
            validate_cblock_build_config(root, &cfg_src, None)
                .unwrap_err()
                .code,
            "cblock.unsafe_path",
            "source={bad:?}"
        );

        let cfg_inc = CBlockBuildConfig {
            sources: vec!["good.c".into()],
            include_dirs: vec![bad.into()],
            ..Default::default()
        };
        assert_eq!(
            validate_cblock_build_config(root, &cfg_inc, None)
                .unwrap_err()
                .code,
            "cblock.unsafe_path",
            "includeDir={bad:?}"
        );

        let cfg_gi = CBlockBuildConfig {
            sources: vec!["good.c".into()],
            ..Default::default()
        };
        assert_eq!(
            validate_cblock_build_config(root, &cfg_gi, Some(bad))
                .unwrap_err()
                .code,
            "cblock.unsafe_path",
            "generatedInterface={bad:?}"
        );
    }

    #[cfg(windows)]
    {
        let junction = root.join("inc_junction");
        let target = root.join("outside_target");
        if let Ok(out) = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .output()
            && out.status.success()
        {
            let cfg_j = CBlockBuildConfig {
                sources: vec!["good.c".into()],
                include_dirs: vec!["inc_junction".into()],
                ..Default::default()
            };
            assert_eq!(
                validate_cblock_build_config(root, &cfg_j, None)
                    .unwrap_err()
                    .code,
                "cblock.unsafe_path"
            );
        }
    }

    for opt in ["@response.txt", "-Xclang", "-Wl,/DEBUG", "/link", "-O3"] {
        let cfg = CBlockBuildConfig {
            sources: vec!["good.c".into()],
            extra_options: vec![opt.into()],
            ..Default::default()
        };
        assert_eq!(
            validate_cblock_build_config(root, &cfg, None)
                .unwrap_err()
                .code,
            "cblock.disallowed_option",
            "opt={opt:?}"
        );
    }

    for def in ["1BAD=1", "FOO=", "FOO=a;b", "FOO=a b", "-DFOO"] {
        let cfg = CBlockBuildConfig {
            sources: vec!["good.c".into()],
            defines: vec![def.into()],
            ..Default::default()
        };
        assert_eq!(
            validate_cblock_build_config(root, &cfg, None)
                .unwrap_err()
                .code,
            "cblock.invalid_define",
            "def={def:?}"
        );
    }
}

#[test]
fn regression_cblock_include_scanner_covers_comment_and_angle_includes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("inc")).unwrap();
    fs::write(root.join("inc/secret.h"), "#define SECRET_VAL 42.0\n").unwrap();

    fs::write(
        root.join("comment_inc.c"),
        "#include /* comment */ \"secret.h\"\nvoid ddea_step(double t, double dt, const void *u, double *y, void *s, const void *p){(void)t;(void)dt;(void)u;(void)s;(void)p;*y=SECRET_VAL;}\n",
    )
    .unwrap();
    let cfg_comment = CBlockBuildConfig {
        sources: vec!["comment_inc.c".into()],
        include_dirs: vec!["inc".into()],
        ..Default::default()
    };
    let closure_comment = scan_transitive_includes(root, &cfg_comment, None).unwrap();
    assert!(
        closure_comment
            .headers
            .iter()
            .any(|h| h.relative_path == "inc/secret.h"),
        "compiled header inc/secret.h via #include /* comment */ \"secret.h\" must be in transitive closure, got {:?}",
        closure_comment.headers
    );

    fs::write(
        root.join("angle_inc.c"),
        "#include <secret.h>\nvoid ddea_step(double t, double dt, const void *u, double *y, void *s, const void *p){(void)t;(void)dt;(void)u;(void)s;(void)p;*y=SECRET_VAL;}\n",
    )
    .unwrap();
    let cfg_angle = CBlockBuildConfig {
        sources: vec!["angle_inc.c".into()],
        include_dirs: vec!["inc".into()],
        ..Default::default()
    };
    let closure_angle = scan_transitive_includes(root, &cfg_angle, None).unwrap();
    assert!(
        closure_angle
            .headers
            .iter()
            .any(|h| h.relative_path == "inc/secret.h"),
        "compiled project header inc/secret.h via #include <secret.h> must be in transitive closure, got {:?}",
        closure_angle.headers
    );
}

#[test]
fn regression_cblock_compile_succeeds_with_canonicalized_root_nested_includes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("inc/sub")).unwrap();
    fs::write(root.join("inc/sub/deep.h"), "#define K_SCALE 1.0\n").unwrap();
    fs::write(root.join("inc/helper.h"), "#include \"sub/deep.h\"\n").unwrap();
    fs::write(
        root.join("ctrl.c"),
        "#include \"helper.h\"\nvoid ddea_step(double t, double dt, const void *u, double *y, void *s, const void *p){(void)t;(void)dt;(void)u;(void)s;(void)p;*y=K_SCALE;}\n",
    )
    .unwrap();

    let cfg = CBlockBuildConfig {
        sources: vec!["ctrl.c".into()],
        include_dirs: vec!["inc".into()],
        toolchain: CBlockToolchain::Auto,
        profile: CBlockBuildProfile::Debug,
        ..Default::default()
    };
    let res = compile_cblock_dll(&root, &cfg, None, &root.join("out"), "ctrl").unwrap();
    assert!(res.ok, "{}", res.compiler_output);
}

#[test]
fn regression_short_window_boundary_edge_preserves_pre_run_state() {
    let l1_ds = WaveformDataset {
        schema_version: "1.0".into(),
        fixture_id: "boundary_gate".into(),
        timescale: Timescale {
            time_unit: "s".into(),
            tick_seconds: 1e-8,
            epoch_seconds: 0.0,
        },
        signals: vec![
            SignalSeries {
                descriptor: SignalDescriptor {
                    id: "vbus".into(),
                    name: "Vbus".into(),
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
                        time: 10.0e-6,
                        side: SampleSide::Continuous,
                        value: 400.0,
                    },
                ],
            },
            SignalSeries {
                descriptor: SignalDescriptor {
                    id: "iL".into(),
                    name: "iL".into(),
                    quantity: SignalQuantity::Current,
                    unit: "A".into(),
                    kind: "analog".into(),
                },
                samples: vec![
                    WaveformSample {
                        time: 0.0,
                        side: SampleSide::Continuous,
                        value: 15.0,
                    },
                    WaveformSample {
                        time: 10.0e-6,
                        side: SampleSide::Continuous,
                        value: 15.0,
                    },
                ],
            },
            SignalSeries {
                descriptor: SignalDescriptor {
                    id: "gate".into(),
                    name: "Gate".into(),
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
        start_time: 1.0e-6,
        end_time: 4.0e-6,
        gate_signal_id: "gate".into(),
        bus_voltage_signal_id: Some("vbus".into()),
        inductor_current_signal_id: Some("iL".into()),
        pre_run_s: 200e-9,
        temp_c: 25.0,
        parasitic_policy: ParasiticPolicy::Keep,
        model_id: None,
    };

    let prev = preview_short_window(&l1_ds, &spec).unwrap();
    assert_eq!(prev.gate_transitions.len(), 2);
    assert!(prev.gate_transitions[0].side_preserved);

    let res = run_short_window_l2(&l1_ds, &spec, None, None).unwrap();
    let vgs = res.dataset.find_signal("vgs").unwrap();
    let pre_run_sample = vgs.samples.first().unwrap();
    assert!(
        pre_run_sample.value < 0.0,
        "pre-run vgs before rising edge at t=1us should be off (-4V), got {}",
        pre_run_sample.value
    );
}

#[test]
fn regression_sweep_overlay_deduplicates_exact_zero_db_vertex_and_handles_gaps() {
    // Wrap across MissingBand gap must NOT unwrap or bridge
    let wrap_gap = SweepCurveInput {
        curve_id: "wrap_gap".into(),
        label: "Wrap Across Gap".into(),
        source_kind: SourceKind::L1Injection,
        frequency_unit: FrequencyUnit::Hz,
        phase_unit: PhaseUnit::Deg,
        loop_sign: 1,
        points: vec![
            SweepPointInput {
                freq: 100.0,
                mag_db: 10.0,
                phase: -170.0,
                ..Default::default()
            },
            SweepPointInput {
                freq: 200.0,
                mag_db: 0.0,
                phase: -180.0,
                clipped: Some(true),
                ..Default::default()
            },
            SweepPointInput {
                freq: 400.0,
                mag_db: -10.0,
                phase: 175.0,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let r_gap = analyze_sweep_overlay(&[wrap_gap], FrequencyUnit::Hz);
    assert_eq!(r_gap.curves[0].valid_bands.len(), 2);
    assert_eq!(r_gap.curves[0].missing_bands.len(), 1);
    assert!(r_gap.curves[0].crossovers.is_empty());

    // Malformed CSV rejection
    for csv in [
        "freq_hz,mag_db,phase_deg\n100,abc,-45\n",
        "freq_hz,mag_db,phase_deg\n100,5.0\n",
        "freq_hz,mag_db\n100,5.0\n",
        "",
    ] {
        assert!(
            import_sweep_curve(&SweepImportRequest {
                content_text: Some(csv.into()),
                format: Some("csv".into()),
                ..Default::default()
            })
            .is_err()
        );
    }

    // Exact 0 dB intermediate vertex must emit exactly ONE gain_0db crossover, not two
    let exact_zero_db = SweepCurveInput {
        curve_id: "exact_0db".into(),
        label: "Exact 0 dB vertex".into(),
        source_kind: SourceKind::L0Analytical,
        frequency_unit: FrequencyUnit::Hz,
        phase_unit: PhaseUnit::Deg,
        loop_sign: 1,
        points: vec![
            SweepPointInput {
                freq: 100.0,
                mag_db: 6.0,
                phase: -90.0,
                ..Default::default()
            },
            SweepPointInput {
                freq: 200.0,
                mag_db: 0.0,
                phase: -135.0,
                ..Default::default()
            },
            SweepPointInput {
                freq: 400.0,
                mag_db: -6.0,
                phase: -160.0,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let r_zero = analyze_sweep_overlay(&[exact_zero_db], FrequencyUnit::Hz);
    let gain_xs: Vec<_> = r_zero.curves[0]
        .crossovers
        .iter()
        .filter(|c| c.kind == "gain_0db")
        .collect();
    assert_eq!(
        gain_xs.len(),
        1,
        "expected single gain_0db crossover at 200Hz vertex, got {:?}",
        gain_xs
    );
}

#[test]
fn regression_batch_cancel_propagates_not_executed_regardless_of_case_id_order() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let wf = json!({
        "schemaVersion": "1.0",
        "fixtureId": "dummy",
        "timescale": {"timeUnit": "s", "tickSeconds": 1e-5, "epochSeconds": 0.0},
        "signals": [{
            "descriptor": {"id": "vout", "name": "Vout", "quantity": "voltage", "unit": "V", "kind": "analog"},
            "samples": [{"time": 0.0, "side": "continuous", "value": 12.0}, {"time": 0.001, "side": "continuous", "value": 12.0}]
        }]
    });
    fs::write(dir.join("wf.json"), wf.to_string()).unwrap();

    let suite = BatchSuiteSpec {
        batch_id: Some("cancel-order-probe".into()),
        title: Some("Cancel Order Probe".into()),
        max_concurrency: Some(2),
        cases: vec![
            BatchCaseSpec {
                case_id: "case_00_child".into(),
                project_path: "wf.json".into(),
                depends_on_case_id: Some("case_01_parent".into()),
                ..Default::default()
            },
            BatchCaseSpec {
                case_id: "case_01_parent".into(),
                project_path: "wf.json".into(),
                ..Default::default()
            },
        ],
    };

    let cancel = AtomicBool::new(true);
    let summary = run_batch_suite(dir, &suite, Some(&cancel), None);
    let child = summary
        .cases
        .iter()
        .find(|c| c.case_id == "case_00_child")
        .unwrap();
    assert_eq!(
        child.status, "not_executed",
        "dependent case_00_child must be marked not_executed when parent case_01_parent is cancelled"
    );
}

#[test]
fn model_diff_shorted_d_s_reports_conflict() {
    let doc = json!({
        "projectId": "ds-short",
        "components": [{
            "id": "Q1",
            "type": "Switch",
            "p": "sw",
            "n": "sw",
            "drive": "gate",
            "l2Config": { "driveRef": "S", "parasiticPolicy": "keep" }
        }]
    });
    let rep = preview_model_diff(None, &doc);
    assert!(!rep.ok);
    assert!(
        rep.diagnostics
            .iter()
            .any(|d| d.code == "model.folded_network_conflict")
    );
}
