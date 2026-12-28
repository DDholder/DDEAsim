use ddea_app::*;
use serde_json::{Value, json};
use std::{
    f64::consts::TAU,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/app/fixtures")
        .join(name)
}
fn buck() -> PathBuf {
    fixture("../../platform/fixtures/buck.ddec")
}
fn temporary() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap()
}
fn sample(time: f64, value: f64) -> WaveformSample {
    WaveformSample {
        time,
        value,
        ..Default::default()
    }
}
fn series(id: &str, samples: Vec<WaveformSample>) -> SignalSeries {
    SignalSeries {
        descriptor: SignalDescriptor {
            id: id.into(),
            name: id.into(),
            ..Default::default()
        },
        samples,
    }
}

#[test]
fn analytical_references_and_project_summary() {
    for name in ["v01_rc_analytical.json", "v01_rl_analytical.json"] {
        let ds = load_waveform_fixture(&fixture(name)).unwrap();
        let window = default_statistical_window(&ds).unwrap();
        let actual = compute_dataset_metrics(&ds, &window).unwrap();
        let expected = ds.analytical_reference.unwrap();
        for (id, m) in actual {
            assert!(m.sample_count >= 250);
            assert!((m.mean - expected.expected_mean[&id]).abs() < 1e-5);
            assert!((m.rms - expected.expected_rms[&id]).abs() < 1e-5);
        }
    }
    let project = load_project_summary(&buck()).unwrap();
    assert_eq!(project.project_id, "buck-24v");
    assert_eq!(project.ports[1].unit, "V");
    assert_eq!(project.clocks[0].period, 1e-5);
}
#[test]
fn malformed_fixture_reports_independent_errors_in_document_order() {
    let input = r#"{
        "schemaVersion":"2.0",
        "fixtureId":"",
        "timescale":{"timeUnit":"ms","tickSeconds":-1},
        "signals":[{"id":"i","name":"current","unit":"A","quantity":"current","samples":[
            {"time":"?","side":"continuous","value":false},
            {"time":1,"side":"?","value":1}]}],
        "events":[false]
    }"#;
    let tmp = temporary();
    let path = tmp.path().join("invalid.json");
    fs::write(&path, input).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ddea_diff"))
        .arg("--metrics")
        .arg(path)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let items = report["diagnostics"].as_array().unwrap();
    assert_eq!(items.len(), 8, "{report}");
    for (d, (ptr, line)) in items.iter().zip([
        ("/schemaVersion", 2),
        ("/fixtureId", 3),
        ("/timescale/timeUnit", 4),
        ("/timescale/tickSeconds", 4),
        ("/signals/0/samples/0/time", 6),
        ("/signals/0/samples/0/value", 6),
        ("/signals/0/samples/1/side", 7),
        ("/events/0", 8),
    ]) {
        assert_eq!(d["pointer"], ptr);
        assert_eq!(d["line"], line);
    }
}
#[test]
fn fixture_diagnostics_resolve_duplicate_keys_and_sample_lines() {
    let d = parse_waveform_fixture("{\n\"fixtureId\":\"x\",\n\"fixtureId\":\"y\"}").unwrap_err();
    assert_eq!(d.code, "input.json");
    assert_eq!(d.pointer, "/fixtureId");
    assert_eq!(d.line, 3);
    let text = fs::read_to_string(fixture("diff_event_diverge_a.json")).unwrap();
    let broken = text.replacen("\"left\"", "\"right\"", 1);
    let d = parse_waveform_fixture(&broken).unwrap_err();
    assert_eq!(d.code, "side.duplicate");
    assert_eq!(d.pointer, "/signals/0/samples/2/side");
    assert_eq!(d.line, 19);
    let d = parse_waveform_fixture(&text.replacen("\"V\"", "\"A\"", 1)).unwrap_err();
    assert_eq!(d.code, "unit.mismatch");
    assert_eq!(d.line, 14);
    assert_eq!(d.signal_id, "v_sw");
}
#[test]
fn compare_event_keys_registers_and_side_limits() {
    let a = load_fixture(&fixture("diff_event_diverge_a.json")).unwrap();
    let b = load_fixture(&fixture("diff_event_diverge_b.json")).unwrap();
    let report = compare_runs(&a, &b, &Default::default());
    assert!(!report.equivalent);
    assert_eq!(report.first_divergence.beat_index, 4);
    assert_eq!(report.first_divergence.category, "event.register_mismatch");
    let mut b = a.clone();
    b.timescale.tick_seconds *= 2.;
    assert!(compare_runs(&a, &b, &Default::default()).equivalent);
    b.signals[0].samples[1].value += 1.;
    let report = compare_runs(&a, &b, &Default::default());
    assert!(!report.equivalent && !report.first_divergence.found);
    assert_eq!(report.waveform_summary[0].first_exceed_time, Some(5e-6));
    b.events[0].key.time_s += 1e-10;
    assert_eq!(
        compare_runs(&a, &b, &Default::default())
            .first_divergence
            .category,
        "event.timing_or_order_mismatch"
    );
}
#[test]
fn windows_select_the_correct_side_and_discrete_hold() {
    let mut s = series(
        "test",
        vec![
            sample(0., 0.),
            WaveformSample {
                side: SampleSide::Left,
                ..sample(1., 2.)
            },
            WaveformSample {
                side: SampleSide::Right,
                ..sample(1., 4.)
            },
            sample(2., 6.),
        ],
    );
    let a = compute_signal_metrics(&s, &StatisticalWindow::new(0.5, 1.)).unwrap();
    assert_eq!((a.min, a.mean, a.max), (1., 1.5, 2.));
    let b = compute_signal_metrics(&s, &StatisticalWindow::new(1., 1.5)).unwrap();
    assert_eq!((b.min, b.mean, b.max), (4., 4.5, 5.));
    s.descriptor.kind = "discrete".into();
    let m = compute_signal_metrics(&s, &StatisticalWindow::new(0., 2.)).unwrap();
    assert_eq!(m.mean, 2.);
    assert_eq!(m.rms, 8.0_f64.sqrt());
    assert_eq!(m.sample_count, 4);
}
#[test]
fn thd_boxcar_dc_rejection_and_nyquist_guard() {
    let mut s = series(
        "i_ac",
        (0..=8000)
            .map(|k| {
                let t = k as f64 / 40000.;
                let phase = TAU * 50. * t;
                sample(t, 2. + 10. * phase.sin() + 0.3 * (3. * phase).sin())
            })
            .collect(),
    );
    let m = compute_thd(&s, &Default::default()).unwrap();
    assert!((m.thd_ratio - 0.03).abs() < 1e-4);
    assert!((m.dc_offset - 2.).abs() < 1e-12);
    assert_eq!(m.resample_count, 4000);
    let c = ThdConfig {
        resample_rate_hz: 4000.,
        ..Default::default()
    };
    assert_eq!(compute_thd(&s, &c).unwrap_err().code, "thd.aliasing_risk");
    for p in &mut s.samples {
        p.value = 1e9;
    }
    assert_eq!(
        compute_thd(&s, &Default::default()).unwrap_err().code,
        "thd.zero_fundamental"
    );
}
#[test]
fn energy_integrates_product_of_linear_segments_on_distinct_grids() {
    let ds = WaveformDataset {
        signals: vec![
            series("v", vec![sample(0., 0.), sample(1., 2.)]),
            series(
                "i",
                vec![sample(0., 0.), sample(0.75, 2.25), sample(1., 3.)],
            ),
        ],
        ..Default::default()
    };
    let cfg = EnergyConfig {
        window: StatisticalWindow::new(0., 1.),
        inputs: vec![PowerChannelSpec {
            voltage_signal_id: "v".into(),
            current_signal_id: "i".into(),
            ..Default::default()
        }],
        storage: vec![StorageElementSpec {
            id: "c".into(),
            signal_id: "v".into(),
            kind: "capacitor".into(),
            value: 1.,
        }],
        ..Default::default()
    };
    let m = compute_energy_breakdown(&ds, &cfg).unwrap();
    assert_eq!(m.input_energy_j, 2.);
    assert_eq!(m.delta_stored_energy_j, 2.);
    assert_eq!(m.balance_residual_j, 0.);
    let rm = impl_recorded_energy(&cfg, &m);
    assert_eq!(rm.energy.unwrap().config.unwrap().storage[0].value, 1.);
}
fn impl_recorded_energy(cfg: &EnergyConfig, m: &EnergyBreakdown) -> RecordedMetrics {
    let mut energy = json!(m);
    energy["config"] = json!(cfg);
    parse_metrics_json(&json!({"schemaVersion":"1.0","energy":energy}).to_string()).unwrap()
}
#[test]
fn envelope_roundtrip_keeps_spikes_jumps_and_prefix_flags() {
    let mut cache = MultiResEnvelopeCache::default();
    let mut points = (0..10_000)
        .map(|k| sample(k as f64, if k == 3200 { 12. } else { 1. }))
        .collect::<Vec<_>>();
    points.push(WaveformSample {
        side: SampleSide::Left,
        ..sample(10000., 1.)
    });
    points.push(WaveformSample {
        side: SampleSide::Right,
        ..sample(10000., 0.)
    });
    cache.ingest_signal(&series("v", points));
    cache.set_run_status(64, 140, false, true, true);
    assert_eq!(cache.pyramid_level_size(0, 4096), 3);
    let frame = cache.build_screen_envelope(0., 10000., 2);
    assert_eq!(frame.signals[0].buckets[0].v_max, 12.);
    assert_eq!(frame.signals[0].jump_markers.len(), 1);
    let bytes = serialize_envelope_buffer(&frame);
    assert_eq!(&bytes[..8], b"DDEAENV1");
    assert_eq!(bytes.len(), 64 + 104 + 96 + 24);
    let decoded = deserialize_envelope_buffer(&bytes).unwrap();
    assert_eq!(decoded.signals[0].buckets, frame.signals[0].buckets);
    assert!(decoded.has_gap && decoded.has_partial_tail && !decoded.is_complete);
    assert_eq!(decoded.verified_prefix_d, 64);
    assert_eq!(
        deserialize_envelope_buffer(&bytes[..bytes.len() - 1])
            .unwrap_err()
            .code,
        "envelope.truncated_payload"
    );
}
#[test]
fn raw_exports_retain_grid_when_metrics_window_is_narrow() {
    let ds = load_fixture(&fixture("v01_rc_analytical.json")).unwrap();
    let tmp = temporary();
    let path = tmp.path().join("trace.csv");
    let r = export_raw_waveform(
        &ds,
        &path,
        &RawExportOptions {
            format: RawExportFormat::Csv,
            statistical_window: Some(StatisticalWindow::new(0.0002, 0.0008)),
        },
    )
    .unwrap();
    assert!(r.online_metrics["v_c"].sample_count < r.total_raw_samples);
    assert_eq!(
        fs::read_to_string(path).unwrap().lines().count(),
        r.total_raw_samples + 1
    );
    let meta = ddea_project::read_json(r.sidecar_meta_path.unwrap()).unwrap();
    assert_eq!(meta["csvLayout"], "aligned_columns");
    assert_eq!(
        meta["signalDictionary"][0]["rawSampleCount"],
        r.total_raw_samples
    );
}
#[test]
fn scope_export_mixes_local_and_native_grids_without_changing_the_cache() {
    let ds = WaveformDataset {
        fixture_id: "混合测量".into(),
        signals: vec![series("native", vec![sample(0., 5.), sample(2., 8.)])],
        ..Default::default()
    };
    let extra = series(
        "local.out",
        vec![sample(0., 1.), sample(1., 2.), sample(2., 3.)],
    );
    let channels = ["local.out", "native"].map(|id| RawExportChannel {
        id: id.into(),
        source: id.into(),
        factor: 1,
    });
    let folder = temporary();
    let path = folder.path().join("mixed.json");
    let result = export_with_instruments(
        &ds,
        &path,
        &RawExportOptions::default(),
        Some(&channels),
        vec![extra],
    )
    .unwrap();
    assert_eq!(result.total_raw_samples, 5);
    let doc = ddea_project::read_json(&path).unwrap();
    assert_eq!(doc["signals"][0]["samples"][1]["time"], 1.);
    assert_eq!(doc["signals"][1]["samples"][1]["time"], 2.);
    assert!(ds.find_signal("local.out").is_none());
    assert!(
        export_with_instruments(
            &ds,
            &path,
            &RawExportOptions::default(),
            Some(&channels),
            ds.signals.clone()
        )
        .is_err()
    );
}

#[test]
fn scope_raw_exports_keep_polarity_sides_and_only_wired_channels() {
    let mut voltage = series(
        "v",
        vec![
            sample(0., 1.),
            WaveformSample {
                side: SampleSide::Left,
                ..sample(1., 2.)
            },
            WaveformSample {
                side: SampleSide::Right,
                ..sample(1., -3.)
            },
            sample(2., -1.),
        ],
    );
    voltage.descriptor.quantity = SignalQuantity::Voltage;
    voltage.descriptor.unit = "V".into();
    let ds = WaveformDataset {
        fixture_id: "测量".into(),
        signals: vec![
            series("other", vec![sample(0., 5.), sample(2., 8.)]),
            voltage,
        ],
        events: ["v", "other"]
            .into_iter()
            .map(|id| DiscreteEventRecord {
                source: id.into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let tmp = temporary();
    let channels = [("反接", -1), ("正接", 1), ("短接", 0)].map(|(id, factor)| RawExportChannel {
        id: id.into(),
        source: "v".into(),
        factor,
    });
    let json_path = tmp.path().join("trace.json");
    let result = export_channels(
        &ds,
        &json_path,
        &RawExportOptions::default(),
        Some(&channels),
    )
    .unwrap();
    assert_eq!(result.total_raw_samples, 12);
    let payload = ddea_project::read_json(&json_path).unwrap();
    assert_eq!(payload["events"].as_array().unwrap().len(), 1);
    assert_eq!(payload["events"][0]["source"], "v");
    assert_eq!(payload["signalDictionary"][0]["id"], "反接");
    assert!(!payload.to_string().contains("other"));
    assert_eq!(
        payload["signals"][0]["samples"][1],
        json!({"side":"left","time":1.,"value":-2.})
    );
    assert_eq!(
        payload["signals"][0]["samples"][2],
        json!({"side":"right","time":1.,"value":3.})
    );
    assert_eq!(
        payload["signals"][1]["samples"],
        json!(ds.signals[1].samples)
    );
    assert_eq!(result.online_metrics["反接"].min, -2.);
    assert_eq!(result.online_metrics["反接"].max, 3.);
    assert_eq!(result.online_metrics["短接"].rms, 0.);
    let csv_path = tmp.path().join("trace.csv");
    let options = RawExportOptions {
        format: RawExportFormat::Csv,
        statistical_window: None,
    };
    let csv = export_channels(&ds, &csv_path, &options, Some(&channels)).unwrap();
    let text = fs::read_to_string(csv_path).unwrap();
    assert!(text.starts_with("time_s,side,反接,正接,短接"));
    assert!(text.contains("1,left,-2,2,0"));
    assert!(text.contains("1,right,3,-3,0"));
    assert!(
        !fs::read_to_string(csv.sidecar_meta_path.unwrap())
            .unwrap()
            .contains("other")
    );
    assert!(export_channels(&ds, &json_path, &options, Some(&[])).is_err());
    assert_eq!(ds.signals[1].samples[1].value, 2.);
}

#[test]
fn cli_reports_distinct_exit_codes_and_writes_regression_report() {
    let run = |args: &[&str], code: i32| {
        let out = Command::new(env!("CARGO_BIN_EXE_ddea_diff"))
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    assert_eq!(run(&[], 1)["diagnostics"][0]["code"], "cli.usage");
    assert_eq!(run(&["--metrics", "missing-fixture"], 2)["ok"], false);
    let a = fixture("diff_event_diverge_a.json");
    let b = fixture("diff_event_diverge_b.json");
    let tmp = temporary();
    let report = tmp.path().join("report.json");
    let a = a.to_str().unwrap();
    assert_eq!(run(&[a, a], 0)["equivalent"], true);
    let diff = run(
        &[a, b.to_str().unwrap(), "--report", report.to_str().unwrap()],
        3,
    );
    assert_eq!(diff["reportType"], "ddea.regression/1");
    assert_eq!(ddea_project::read_json(report).unwrap(), diff);
}
