use ddea_app::{load_live_run_prefix, load_run_directory, lower_composite_run};
use ddea_project::{read_json, read_project};
use std::path::{Path, PathBuf};

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/control/unified")
        .join(name)
}

#[test]
fn uc09_lowering_and_readonly_history() {
    for case in [
        "independent/buck-controller.ddea",
        "independent/local-signals.ddea",
    ] {
        let input = read_project(example(case)).unwrap();
        let lowered = lower_composite_run(&input).unwrap();
        assert_eq!(lowered.workload_kind, "control-unified");
        assert_eq!(lowered.format, ddea_record::control::START);
        assert_eq!(lowered.worker_payload["snapshot"]["model"], input.document);
        ddea_record::control::verify_start(&lowered.worker_payload).unwrap();
    }
    for case in [
        "plan/circuit-root.ddec",
        "plan/control-root.ddea",
        "plan/native.ddea",
        "plan/missing-port.ddea",
    ] {
        let input = read_project(example(case)).unwrap();
        assert!(lower_composite_run(&input).is_err(), "{case}");
    }
}

#[test]
fn uc09_real_worker_record_in_workspace() {
    let Some(folder) = std::env::var_os("DDEA_U2_RECORD") else {
        // 常规单测自行生成等价的已校验提交，专项验收改用实际工作进程目录。
        let input = read_project(example("independent/local-signals.ddea")).unwrap();
        let lowered = lower_composite_run(&input).unwrap();
        let plan = ddea_record::control::verify_start(&lowered.worker_payload).unwrap();
        let mut run =
            ddea_compiler::independent::Independent::compile(&lowered.snapshot, &plan).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut r = ddea_record::Recorder::new(dir.path(), 2, 2).unwrap();
        for _ in 0..2 {
            r.push(run.step().unwrap()).unwrap();
        }
        r.flush().unwrap();
        let view =
            load_live_run_prefix(dir.path(), &lowered.snapshot, "live", "paused", Some(2), 2);
        assert_eq!(view.dataset.events.len(), 12, "{:?}", view.diagnostics);
        return;
    };
    let folder = Path::new(&folder);
    let snapshot = read_json(folder.join("snapshot/input.json")).unwrap();
    let active = load_live_run_prefix(folder, &snapshot, "prefix", "paused", Some(2), 2);
    assert_eq!(active.verified_prefix_d, 2);
    assert_eq!(active.dataset.events.len(), 6, "{:?}", active.diagnostics);
    let result = load_run_directory(folder);
    assert!(
        result.simulated && result.is_complete,
        "{:?}",
        result.diagnostics
    );
    assert_eq!(result.dataset.events.len(), 15);
    let event = result
        .dataset
        .events
        .iter()
        .find(|e| e.source == "controller.out" && e.key.tick == 10_000_000)
        .unwrap();
    assert_eq!(event.state_changes["sequence"], 1);
    assert_eq!(event.state_changes["clockId"], "sample");
    assert!((event.state_changes["state"]["integral"].as_f64().unwrap() - 0.4499).abs() < 1e-12);
    assert_eq!(event.state_changes["inputs"]["in"], -1.);
}
