use ddea_app::{SignalQuantity, load_run_directory};
use ddea_record::{Recorder, RunResult, publish_record};
use serde_json::json;
use std::{fs, path::Path};

fn cancelled_run(left: &str, unit: &str, source: &str) -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let project =
        ddea_project::read_project(root.join("../../tests/platform/p3/root.ddec")).unwrap();
    let snapshot = ddea_project::lock_project(&project).unwrap();
    let tmp = tempfile::tempdir_in(root).unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("snapshot")).unwrap();
    fs::write(dir.join("snapshot/input.json"), snapshot.to_string()).unwrap();
    let mut writer = Recorder::new(dir, 1, 4).unwrap();
    for (i, (a, b)) in [(3, 2), (9, 6)].into_iter().enumerate() {
        let events = if i == 0 {
            json!([])
        } else {
            json!([{"source":source,"left":3,"right":a},{"source":"right/out","left":2,"right":b}])
        };
        writer
            .push(json!({
                "s":i+1, "time":i as f64 * 0.001, "microstep":0, "events":events,
                "values":{(left):a,"right/out":b}, "units":{(left):unit,"right/out":"1"}
            }))
            .unwrap();
    }
    writer.flush().unwrap();
    drop(writer);
    publish_record(
        dir,
        "partial",
        "",
        &snapshot,
        &RunResult {
            status: "cancelled".into(),
            last_seen: 2,
            durable: 2,
            final_commit_known: true,
            ..Default::default()
        },
        &json!({"steps":4,"workload":"instance-samples"}),
        &[],
    )
    .unwrap();
    tmp
}

#[test]
fn paused_instance_preview_uses_frozen_probes_and_only_the_published_prefix() {
    let tmp = cancelled_run("left/out", "1", "left/out");
    let snapshot = ddea_project::read_json(tmp.path().join("snapshot/input.json")).unwrap();
    let run = ddea_app::project_tree::load_live_run_prefix(
        tmp.path(),
        &snapshot,
        "partial",
        "paused",
        Some(2),
        1,
    );
    assert!(run.ok && !run.is_complete, "{:?}", run.diagnostics);
    assert_eq!(run.dataset.timescale.tick_seconds, 0.001);
    for (key, value) in [("left/out", 3.), ("right/out", 2.)] {
        let signal = run.dataset.find_signal(key).unwrap();
        assert_eq!(signal.samples.len(), 1);
        assert_eq!(signal.samples[0].value, value);
    }
    assert!(run.dataset.events.is_empty());
}

#[test]
fn instance_prefix_uses_stable_keys_for_siblings_with_the_same_label() {
    let tmp = cancelled_run("left/out", "1", "left/out");
    let run = load_run_directory(tmp.path());
    assert!(
        run.ok && !run.simulated && !run.is_complete,
        "{:?}",
        run.diagnostics
    );
    assert_eq!(run.verified_prefix_d, 2);
    assert_eq!(run.dataset.timescale.tick_seconds, 0.001);
    for (key, value) in [("left/out", 9.), ("right/out", 6.)] {
        let signal = run.dataset.find_signal(key).unwrap();
        assert!(signal.descriptor.name.contains("Sum"));
        assert_eq!(signal.descriptor.quantity, SignalQuantity::Dimensionless);
        assert_eq!(signal.samples[1].value, value);
    }
    assert_eq!(run.dataset.events[0].source, "left/out");
    assert_eq!(run.dataset.events[1].state_changes["right"], 6);

    fs::write(tmp.path().join("waves/2.json"), "{").unwrap();
    let short = load_run_directory(tmp.path());
    assert!(short.ok && short.wave_gap_detected && !short.is_complete);
    assert_eq!(short.verified_prefix_d, 1);
    assert_eq!(
        short
            .dataset
            .find_signal("right/out")
            .unwrap()
            .samples
            .len(),
        1
    );
    assert!(short.dataset.events.is_empty());
}

#[test]
fn instance_samples_reject_display_keys_wrong_units_and_unbound_events() {
    for (key, unit, source) in [
        ("left/Sum", "1", "left/out"),
        ("left/out", "V", "left/out"),
        ("left/out", "1", "left/Sum"),
    ] {
        let tmp = cancelled_run(key, unit, source);
        let run = load_run_directory(tmp.path());
        assert!(!run.ok && !run.has_waveforms);
        assert!(run.diagnostics.iter().any(|d| d.code == "run.p2_invalid"));
    }
}

#[test]
fn coupled_buck_preview_binds_frozen_probe_names_at_commit_rate() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut project = ddea_project::read_project(
        root.join("../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec"),
    )
    .unwrap();
    project.document["probes"][0]["name"] = json!("Output A");
    let snapshot = ddea_project::lock_project(&project).unwrap();
    project.document["probes"][0]["name"] = json!("Output B");
    let tmp = tempfile::tempdir_in(root).unwrap();
    let mut writer = Recorder::new(tmp.path(), 1, 4).unwrap();
    for i in 0..=2 {
        let start = if i == 0 { 0 } else { (i - 1) * 100 + 1 };
        let trace: Vec<_> = (start..=i * 100)
            .map(|k| json!([k as f64 * 1e-7, 12. + k as f64 / 100., 1., 0.]))
            .collect();
        writer
            .push(json!({
                "s":i+1, "time":i as f64 * 100. * 1e-7, "microstep":0, "events":[],
                "values":{"vout":12+i,"iL":1,"gate":0,"duty":0.5 - 0.01 * i as f64},
                "units":{"vout":"V","iL":"A","gate":"1","duty":"1"},"trace":trace
            }))
            .unwrap();
    }
    writer.flush().unwrap();
    let run =
        ddea_app::load_live_run_prefix(tmp.path(), &snapshot, "coupled", "paused", Some(3), 2);
    assert!(run.ok, "{:?}", run.diagnostics);
    let probe = run.dataset.find_signal("p_vout").unwrap();
    assert_eq!(probe.descriptor.name, "Output A");
    assert_eq!(probe.samples.len(), 2);
    assert_eq!(probe.samples[1].value, 13.);
    let duty = run.dataset.find_signal("ctrl_pi/p_duty").unwrap();
    assert_eq!(duty.samples.len(), 2);
    assert_eq!(duty.samples[1].value, 0.49);
    assert_eq!(run.dataset.find_signal("vout").unwrap().samples.len(), 101);
}
