use ddea_app::{
    AlgebraicEquationSpec, CBlockField, CBlockSpec, CanvasBlockSpec, CanvasEdgeSpec,
    ControlCanvasSubgraph, DiscretizationMethod, MultirateRequest, PlantModelSpec, RateSpec,
    StateSpace, TuningAnalyzeRequest, analyze_multirate, analyze_tuning, compile_control_canvas,
    discretize_state_space, generate_cblock_header, load_live_run_prefix, lower_composite_run,
    matrix_eigenvalues, parse_and_diff_cblock_header, parse_cblock_header, solve_algebraic_loop,
};
use ddea_project::{Project, lock_project, read_project};
use ddea_record::Recorder;
use serde_json::json;
use std::{
    collections::BTreeMap,
    f64::consts::PI,
    fs,
    path::{Path, PathBuf},
};

fn a3_fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/app/fixtures/a3")
        .join(rel)
}

fn sample_cblock() -> CBlockSpec {
    CBlockSpec {
        block_name: "custom_pi".into(),
        params: vec![
            CBlockField {
                id: "kp".into(),
                dtype: "float".into(),
                width: 1,
            },
            CBlockField {
                id: "ki".into(),
                dtype: "float".into(),
                width: 1,
            },
        ],
        inputs: vec![
            CBlockField {
                id: "vout".into(),
                dtype: "double".into(),
                width: 1,
            },
            CBlockField {
                id: "iabc".into(),
                dtype: "float".into(),
                width: 3,
            },
            CBlockField {
                id: "fault".into(),
                dtype: "uint8_t".into(),
                width: 1,
            },
        ],
        outputs: vec![
            CBlockField {
                id: "duty".into(),
                dtype: "double".into(),
                width: 1,
            },
            CBlockField {
                id: "enable".into(),
                dtype: "uint8_t".into(),
                width: 1,
            },
        ],
        state: vec![CBlockField {
            id: "integral".into(),
            dtype: "double".into(),
            width: 1,
        }],
    }
}

#[test]
fn a3c_cblock_header_generation_roundtrip_diff_and_line_errors() {
    let spec = sample_cblock();
    let h1 = generate_cblock_header(&spec).unwrap();
    let h2 = generate_cblock_header(&spec).unwrap();
    assert_eq!(h1, h2, "C99 header generation must be deterministic");
    assert!(h1.contains("#ifndef DDEA_CBLOCK_CUSTOM_PI_H"));
    assert!(h1.contains("#include <stdint.h>"));
    assert!(h1.contains("float iabc[3];"));
    assert!(h1.contains("void ddea_init("));
    assert!(h1.contains("void ddea_step("));
    assert!(h1.contains("void ddea_terminate("));

    // Round-trip parse and diff against generated header and on-disk fixture
    let parsed = parse_cblock_header(&h1, "custom_pi").unwrap();
    assert_eq!(parsed, spec);

    let disk_h = fs::read_to_string(a3_fixture("cblock_sample/cblock_pi.h")).unwrap();
    let unchanged_diff = parse_and_diff_cblock_header(&spec, &disk_h).unwrap();
    assert!(unchanged_diff.added.is_empty());
    assert!(unchanged_diff.removed.is_empty());
    assert!(unchanged_diff.type_changed.is_empty());
    assert!(unchanged_diff.width_changed.is_empty());
    assert_eq!(unchanged_diff.unchanged.len(), 8);

    // Structured diff: added, removed, typeChanged, widthChanged, unchanged
    let modified_h = r#"
#include <stdint.h>
typedef struct {
    double kp;
} BlockParams;
typedef struct {
    double vout;
    float iabc[4];
    int32_t fault_code;
} BlockInputs;
typedef struct {
    double duty;
    uint8_t enable;
} BlockOutputs;
typedef struct {
    double integral;
} BlockState;
"#;
    let diff = parse_and_diff_cblock_header(&spec, modified_h).unwrap();
    assert_eq!(diff.added.len(), 1);
    assert_eq!(diff.added[0].section, "inputs");
    assert_eq!(diff.added[0].id, "fault_code");
    assert_eq!(diff.added[0].dtype, "int32_t");

    let removed_ids: Vec<&str> = diff.removed.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(removed_ids, vec!["ki", "fault"]);

    assert_eq!(diff.type_changed.len(), 1);
    assert_eq!(diff.type_changed[0].id, "kp");
    assert_eq!(diff.type_changed[0].old_dtype, "float");
    assert_eq!(diff.type_changed[0].new_dtype, "double");

    assert_eq!(diff.width_changed.len(), 1);
    assert_eq!(diff.width_changed[0].id, "iabc");
    assert_eq!(diff.width_changed[0].old_width, 3);
    assert_eq!(diff.width_changed[0].new_width, 4);

    let unchanged_ids: Vec<&str> = diff.unchanged.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(unchanged_ids, vec!["vout", "duty", "enable", "integral"]);

    // Malformed headers report accurate 1-based line numbers
    for (bad_header, expected_code, expected_line) in [
        (
            "#include <stdint.h>\ntypedef struct {\n    int64_t bad;\n} BlockInputs;\n",
            "cblock.unsupported_type",
            3usize,
        ),
        (
            "typedef struct {\n    double *ptr;\n} BlockOutputs;\n",
            "cblock.unsupported_type",
            2usize,
        ),
        (
            "typedef struct {\n    double missing_semi\n} BlockParams;\n",
            "cblock.syntax_error",
            2usize,
        ),
        (
            "typedef struct {\n    float vec[0];\n} BlockState;\n",
            "cblock.invalid_width",
            2usize,
        ),
    ] {
        let err = parse_and_diff_cblock_header(&spec, bad_header).unwrap_err();
        assert_eq!(err.code, expected_code, "{err}");
        assert_eq!(err.line, expected_line, "{err}");
    }
}

#[test]
fn v07_l0_bode_discretization_buck_margins_and_degenerate_inputs() {
    let ts = 0.001;
    let nyquist = PI / ts;

    // First-order plant: gain=1, tau=0.001 at omega=1000 rad/s
    let req_zoh = TuningAnalyzeRequest {
        plant: Some(PlantModelSpec::FirstOrder {
            gain: 1.0,
            tau: 0.001,
        }),
        ts: Some(ts),
        method: Some(DiscretizationMethod::Zoh),
        omega_rad_s: vec![10.0, 1000.0, nyquist, 5000.0],
        ..Default::default()
    };
    let res_zoh = analyze_tuning(&req_zoh);
    assert!(res_zoh.ok, "{:?}", res_zoh.diagnostics);

    let cont = res_zoh.continuous.as_ref().unwrap();
    let p_1000 = &cont.points[1];
    assert!(p_1000.valid);
    assert!((p_1000.gain_db - (-3.0103)).abs() <= 0.01);
    assert!((p_1000.phase_deg - (-45.0)).abs() <= 0.1);

    // ZOH discrete pole matches exp(-Ts / 0.001)
    let expected_pole = (-ts / 0.001_f64).exp();
    assert_eq!(res_zoh.discrete_poles.len(), 1);
    assert!((res_zoh.discrete_poles[0].re - expected_pole).abs() < 1e-12);
    assert_eq!(res_zoh.discrete_poles[0].im, 0.0);

    // Nyquist exclusion: omega >= pi/Ts marked invalid
    let disc = res_zoh.discrete.as_ref().unwrap();
    assert!(disc.points[0].valid);
    assert!(disc.points[1].valid);
    assert!(!disc.points[2].valid);
    assert_eq!(disc.points[2].reason.as_deref(), Some("above_nyquist"));
    assert!(!disc.points[3].valid);
    assert_eq!(disc.points[3].reason.as_deref(), Some("above_nyquist"));

    // Tustin with prewarp at wp = 1000 rad/s matches continuous response at 1000 rad/s
    let res_tustin = analyze_tuning(&TuningAnalyzeRequest {
        method: Some(DiscretizationMethod::Tustin {
            prewarp_rad_s: Some(1000.0),
        }),
        ..req_zoh
    });
    assert!(res_tustin.ok, "{:?}", res_tustin.diagnostics);
    let tp_1000 = &res_tustin.discrete.as_ref().unwrap().points[1];
    assert!((tp_1000.gain_db - p_1000.gain_db).abs() < 1e-9);
    assert!((tp_1000.phase_deg - p_1000.phase_deg).abs() < 1e-9);

    // Direct discretize_state_space verification for ZOH and Tustin prewarp bound
    let ss_first = StateSpace::from_transfer(&[1.0], &[0.001, 1.0]).unwrap();
    let zoh_ss = discretize_state_space(&ss_first, ts, DiscretizationMethod::Zoh).unwrap();
    assert!((zoh_ss.a[0][0] - expected_pole).abs() < 1e-12);

    let err_prewarp = discretize_state_space(
        &ss_first,
        ts,
        DiscretizationMethod::Tustin {
            prewarp_rad_s: Some(nyquist),
        },
    )
    .unwrap_err();
    assert_eq!(err_prewarp.code, "tuning.invalid_prewarp");

    // Buck L0 operating point & stability margins
    let omega_grid: Vec<f64> = (0..180)
        .map(|i| 10.0_f64.powf(1.0 + 4.5 * (i as f64) / 179.0))
        .collect();
    let buck_res = analyze_tuning(&TuningAnalyzeRequest {
        plant: Some(PlantModelSpec::BuckAverage {
            vin: 24.0,
            l: 100e-6,
            c: 220e-6,
            r_load: 12.0,
            switching_hz: 100_000.0,
            duty: 0.5,
        }),
        controller: Some(PlantModelSpec::Pi { kp: 0.01, ki: 10.0 }),
        ts: Some(1e-5),
        method: Some(DiscretizationMethod::Zoh),
        omega_rad_s: omega_grid,
        ..Default::default()
    });
    assert!(buck_res.ok, "{:?}", buck_res.diagnostics);
    let op = buck_res.buck_operating_point.unwrap();
    assert!(op.ccm);
    assert!((op.voltage_v - 12.0).abs() < 1e-12);
    assert!((op.current_a - 1.0).abs() < 1e-12);
    let cont_m = buck_res.margins.continuous.unwrap();
    assert!(cont_m.gain_crossover_rad_s.is_some());
    assert!(cont_m.phase_margin_deg.is_some());
    assert!(buck_res.margins.discrete.is_some());

    // Degenerate inputs table
    for (req, expected_code) in [
        (
            TuningAnalyzeRequest {
                plant: Some(PlantModelSpec::FirstOrder {
                    gain: 1.0,
                    tau: 0.0,
                }),
                ..Default::default()
            },
            "tuning.invalid_tau",
        ),
        (
            TuningAnalyzeRequest {
                plant: Some(PlantModelSpec::FirstOrder {
                    gain: 1.0,
                    tau: -0.01,
                }),
                ..Default::default()
            },
            "tuning.invalid_tau",
        ),
        (
            TuningAnalyzeRequest {
                plant: Some(PlantModelSpec::FirstOrder {
                    gain: 1.0,
                    tau: 0.001,
                }),
                ts: Some(0.0),
                ..Default::default()
            },
            "tuning.invalid_ts",
        ),
        (
            TuningAnalyzeRequest {
                plant: Some(PlantModelSpec::TransferFn {
                    numerator: vec![1.0],
                    denominator: vec![0.0, 0.0],
                }),
                ..Default::default()
            },
            "tuning.invalid_transfer",
        ),
        (
            TuningAnalyzeRequest {
                plant: Some(PlantModelSpec::TransferFn {
                    numerator: vec![1.0],
                    denominator: vec![],
                }),
                ..Default::default()
            },
            "tuning.invalid_transfer",
        ),
        (
            TuningAnalyzeRequest {
                plant: Some(PlantModelSpec::FirstOrder {
                    gain: f64::NAN,
                    tau: 0.001,
                }),
                ..Default::default()
            },
            "tuning.non_finite",
        ),
        (
            TuningAnalyzeRequest {
                plant: Some(PlantModelSpec::FirstOrder {
                    gain: 1.0,
                    tau: 0.001,
                }),
                ts: Some(ts),
                method: Some(DiscretizationMethod::Tustin {
                    prewarp_rad_s: Some(nyquist + 10.0),
                }),
                ..Default::default()
            },
            "tuning.invalid_prewarp",
        ),
    ] {
        let out = analyze_tuning(&req);
        assert!(!out.ok);
        assert!(
            out.diagnostics.iter().any(|d| d.code == expected_code),
            "expected {expected_code}, got {:?}",
            out.diagnostics
        );
    }
}

#[test]
fn a3f_multirate_algebraic_loops_and_canvas_compile_roundtrip() {
    // 100 kHz and 5 kHz on [0, 1 ms) -> 100 and 5
    let mr = analyze_multirate(&MultirateRequest {
        window_s: 0.001,
        rates: vec![
            RateSpec {
                id: "fast_100khz".into(),
                period_s: 1e-5,
                phase_s: 0.0,
            },
            RateSpec {
                id: "slow_5khz".into(),
                period_s: 2e-4,
                phase_s: 0.0,
            },
        ],
    })
    .unwrap();
    assert_eq!(mr.rates[0].trigger_count, 100);
    assert_eq!(mr.rates[1].trigger_count, 5);

    // Linear algebraic loop: y1 = 1 + 0.5*y2, y2 = 0.2*y1 -> [10/9, 2/9]
    let lin = solve_algebraic_loop(&[
        AlgebraicEquationSpec {
            id: "y1".into(),
            kind: "affine".into(),
            bias: 1.0,
            terms: BTreeMap::from([("y2".into(), 0.5)]),
            direct_inputs: vec![],
        },
        AlgebraicEquationSpec {
            id: "y2".into(),
            kind: "affine".into(),
            bias: 0.0,
            terms: BTreeMap::from([("y1".into(), 0.2)]),
            direct_inputs: vec![],
        },
    ])
    .unwrap();
    assert!(lin.solved);
    assert!(lin.has_cycle);
    assert!((lin.values["y1"] - 10.0 / 9.0).abs() < 1e-12);
    assert!((lin.values["y2"] - 2.0 / 9.0).abs() < 1e-12);

    // Singular loop -> control.algebraic_singular
    let singular_err = solve_algebraic_loop(&[
        AlgebraicEquationSpec {
            id: "n1".into(),
            kind: "affine".into(),
            bias: 1.0,
            terms: BTreeMap::from([("n2".into(), 0.5)]),
            direct_inputs: vec![],
        },
        AlgebraicEquationSpec {
            id: "n2".into(),
            kind: "affine".into(),
            bias: 0.0,
            terms: BTreeMap::from([("n1".into(), 2.0)]),
            direct_inputs: vec![],
        },
    ])
    .unwrap_err();
    assert_eq!(singular_err.code, "control.algebraic_singular");

    // ISR in loop -> control.algebraic_isr with full cycle path
    let isr_err = solve_algebraic_loop(&[
        AlgebraicEquationSpec {
            id: "adc_isr".into(),
            kind: "isr".into(),
            bias: 0.0,
            terms: BTreeMap::new(),
            direct_inputs: vec!["ctrl_gain".into()],
        },
        AlgebraicEquationSpec {
            id: "ctrl_gain".into(),
            kind: "affine".into(),
            bias: 0.0,
            terms: BTreeMap::from([("sum_err".into(), 1.0)]),
            direct_inputs: vec![],
        },
        AlgebraicEquationSpec {
            id: "sum_err".into(),
            kind: "affine".into(),
            bias: 1.0,
            terms: BTreeMap::from([("adc_isr".into(), -1.0)]),
            direct_inputs: vec![],
        },
    ])
    .unwrap_err();
    assert_eq!(isr_err.code, "control.algebraic_isr");
    assert!(isr_err.message.contains("adc_isr"));
    assert!(isr_err.message.contains("ctrl_gain"));
    assert!(isr_err.message.contains("sum_err"));
    assert!(isr_err.message.contains("->"));

    // UnitDelay breaks cycle cleanly + compile_control_canvas round-trip with BuckAveragePlant + PI
    let compiled = compile_control_canvas(&ControlCanvasSubgraph {
        blocks: vec![
            CanvasBlockSpec {
                id: "plant".into(),
                kind: "BuckAveragePlant".into(),
                params: json!({
                    "vin": 24.0,
                    "l": 100e-6,
                    "c": 220e-6,
                    "rLoad": 12.0,
                    "switchingHz": 100_000.0,
                    "duty": 0.5
                }),
                direct_inputs: None,
            },
            CanvasBlockSpec {
                id: "pi".into(),
                kind: "PI".into(),
                params: json!({"kp": 0.01, "ki": 10.0}),
                direct_inputs: None,
            },
            CanvasBlockSpec {
                id: "sum".into(),
                kind: "Sum".into(),
                params: json!({"bias": 12.0}),
                direct_inputs: None,
            },
            CanvasBlockSpec {
                id: "delay".into(),
                kind: "UnitDelay".into(),
                params: json!({}),
                direct_inputs: None,
            },
        ],
        edges: vec![
            CanvasEdgeSpec {
                from: "delay".into(),
                to: "sum".into(),
                gain: -1.0,
            },
            CanvasEdgeSpec {
                from: "sum".into(),
                to: "pi".into(),
                gain: 1.0,
            },
            CanvasEdgeSpec {
                from: "pi".into(),
                to: "plant".into(),
                gain: 1.0,
            },
            CanvasEdgeSpec {
                from: "plant".into(),
                to: "delay".into(),
                gain: 1.0,
            },
        ],
        ts: Some(1e-5),
        method: Some(DiscretizationMethod::Zoh),
        omega_rad_s: vec![100.0, 1000.0, 10_000.0],
        multirate: Some(MultirateRequest {
            window_s: 0.001,
            rates: vec![
                RateSpec {
                    id: "pwm".into(),
                    period_s: 1e-5,
                    phase_s: 0.0,
                },
                RateSpec {
                    id: "outer".into(),
                    period_s: 2e-4,
                    phase_s: 0.0,
                },
            ],
        }),
        ..Default::default()
    })
    .unwrap();

    assert!(compiled.direct_inputs["delay"].is_empty());
    assert!(compiled.direct_inputs["plant"].is_empty());
    assert_eq!(compiled.direct_inputs["pi"], vec!["sum".to_owned()]);

    let roundtrip = analyze_tuning(&compiled.request);
    assert!(roundtrip.ok, "{:?}", roundtrip.diagnostics);
    assert!(roundtrip.buck_operating_point.is_some());
    assert!(roundtrip.continuous.is_some());
    assert!(roundtrip.discrete.is_some());
    let loop_res = roundtrip.algebraic_loop.unwrap();
    assert!(loop_res.solved);
    assert!(!loop_res.has_cycle);
    let mr_res = roundtrip.multirate.unwrap();
    assert_eq!(mr_res.rates[0].trigger_count, 100);
    assert_eq!(mr_res.rates[1].trigger_count, 5);
}

#[test]
fn v06_composite_lowering_and_live_run_prefix_without_manifest() {
    // Dual-entry lowering produces identical LoweredRunPayload
    let circ_proj = read_project(a3_fixture("v06_buck_coupled/buck_circuit_entry.ddec")).unwrap();
    let ctrl_proj = read_project(a3_fixture("v06_buck_coupled/buck_control_entry.ddea")).unwrap();
    let direct_proj = read_project(a3_fixture("v06_buck_coupled/buck_coupled.ddec")).unwrap();

    let lowered_circ = lower_composite_run(&circ_proj).unwrap();
    let lowered_ctrl = lower_composite_run(&ctrl_proj).unwrap();
    let lowered_direct = lower_composite_run(&direct_proj).unwrap();

    assert_eq!(lowered_circ, lowered_ctrl);
    assert_eq!(lowered_circ, lowered_direct);
    assert_eq!(lowered_circ.format, "ddea.buck-start/1");
    assert_eq!(lowered_circ.workload_kind, "buck-g1");

    // Unsupported topology rejection (CBlock project & custom topology)
    let cblock_proj = read_project(a3_fixture("cblock_sample/cblock_project.ddea")).unwrap();
    let err = lower_composite_run(&cblock_proj).unwrap_err();
    assert_eq!(err.code, "execution.unsupported_topology");

    let tmp = tempfile::tempdir().unwrap();
    let custom_circuit = Project {
        source: tmp.path().join("custom.ddec"),
        document: json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "custom-circuit",
            "kind": "circuit",
            "ports": [],
            "components": [
                {"id": "V1", "type": "Voltage", "p": "a", "n": "0", "value": 10},
                {"id": "R1", "type": "R", "p": "a", "n": "0", "value": 5}
            ],
            "experiment": {
                "endTime": 0.01,
                "workload": {"kind": "buck-g1", "mode": "open"}
            }
        }),
    };
    let custom_err = lower_composite_run(&custom_circuit).unwrap_err();
    assert_eq!(custom_err.code, "execution.unsupported_topology");

    // Live / paused run prefix decoding for frames 1..=S without manifest.json
    let run_dir = tmp.path().join("live_run");
    fs::create_dir(&run_dir).unwrap();
    let mut buck_proj = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/fixtures/buck.ddec"),
    )
    .unwrap();
    buck_proj.document["experiment"]["workload"] = json!({"kind": "buck-g1", "mode": "open"});
    let snapshot = lock_project(&buck_proj).unwrap();

    let mut recorder = Recorder::new(&run_dir, 1, 4).unwrap();
    let s_total = 3u64;
    for i in 0..s_total {
        let start_k = if i == 0 { 0 } else { (i - 1) * 100 + 1 };
        let end_k = i * 100;
        let trace = (start_k..=end_k)
            .map(|k| {
                json!([
                    k as f64 * 1e-7,
                    12.0 + 0.001 * k as f64,
                    1.0,
                    i32::from(k % 100 < 50)
                ])
            })
            .collect::<Vec<_>>();
        let events = if i == 1 {
            json!([{"tick": 50, "source": "gate", "left": 1, "right": 0}])
        } else {
            json!([])
        };
        recorder
            .push(json!({
                "s": i + 1,
                "time": end_k as f64 * 1e-7,
                "microstep": 0,
                "values": {
                    "vout": 12.0 + 0.001 * end_k as f64,
                    "iL": 1.0,
                    "gate": i32::from(end_k % 100 < 50),
                    "duty": 0.5
                },
                "units": {"vout": "V", "iL": "A", "gate": "1", "duty": "1"},
                "events": events,
                "trace": trace
            }))
            .unwrap();
    }
    recorder.flush().unwrap();
    drop(recorder);
    assert!(!run_dir.join("manifest.json").exists());

    let live = load_live_run_prefix(
        &run_dir,
        &snapshot,
        "run-live",
        "paused",
        Some(s_total),
        s_total,
    );
    assert!(live.ok, "{:?}", live.diagnostics);
    assert!(!live.is_complete);
    assert_eq!(live.last_commit_s, Some(s_total));
    assert_eq!(live.verified_prefix_d, s_total);
    assert_eq!(live.verified_block_count, s_total);
    assert_eq!(live.dataset.find_signal("vout").unwrap().samples.len(), 201);
    assert_eq!(live.dataset.find_signal("duty").unwrap().samples.len(), 3);
    assert_eq!(live.dataset.events.len(), 1);
    assert_eq!(live.dataset.events[0].key.tick, 50);

    // Partial prefix cap (1..=2 out of 3 flushed frames)
    let partial = load_live_run_prefix(&run_dir, &snapshot, "run-live", "running", Some(3), 2);
    assert!(partial.ok, "{:?}", partial.diagnostics);
    assert_eq!(partial.verified_prefix_d, 2);
    assert_eq!(
        partial.dataset.find_signal("vout").unwrap().samples.len(),
        101
    );
}

#[test]
fn v07_fourth_order_repeated_complex_poles_eigenvalues() {
    // (s^2 + 2s + 5)^2 = s^4 + 4s^3 + 14s^2 + 20s + 25 -> poles at -1 +/- 2j (mult 2)
    let ss = StateSpace::from_transfer(&[1.0], &[1.0, 4.0, 14.0, 20.0, 25.0]).unwrap();
    let cont_poles = matrix_eigenvalues(&ss.a);
    assert_eq!(cont_poles.len(), 4);
    for pole in &cont_poles {
        assert!(
            (pole.re - (-1.0)).abs() < 1e-4 && (pole.im.abs() - 2.0).abs() < 1e-4,
            "expected poles near -1 +/- 2j, got {cont_poles:?}"
        );
    }

    let zoh_res = analyze_tuning(&TuningAnalyzeRequest {
        plant: Some(PlantModelSpec::TransferFn {
            numerator: vec![1.0],
            denominator: vec![1.0, 4.0, 14.0, 20.0, 25.0],
        }),
        ts: Some(0.05),
        method: Some(DiscretizationMethod::Zoh),
        omega_rad_s: vec![1.0, 2.0],
        ..Default::default()
    });
    assert!(zoh_res.ok, "{:?}", zoh_res.diagnostics);
    assert_eq!(zoh_res.discrete_poles.len(), 4);
    let expected_re = (-0.05_f64).exp() * (0.1_f64).cos();
    let expected_im = (-0.05_f64).exp() * (0.1_f64).sin();
    for pole in &zoh_res.discrete_poles {
        assert!(
            (pole.re - expected_re).abs() < 1e-4 && (pole.im.abs() - expected_im).abs() < 1e-4,
            "expected ZOH poles near {expected_re} +/- {expected_im}j, got {:?}",
            zoh_res.discrete_poles
        );
    }
}
