use super::*;
use crate::bridge::job_runner::{JobRunner, resolve_worker_executable};
use ddea_app::load_run_directory;
use std::time::Instant;

fn project(dir: &Path) -> ProjectOps {
    let src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/app/fixtures/a3/v06_buck_coupled");
    for name in [
        "buck_circuit_entry.ddec",
        "buck_coupled.ddec",
        "buck_pi.ddea",
        "buck-model.json",
    ] {
        fs::copy(src.join(name), dir.join(name)).unwrap();
    }
    let mut ops = ProjectOps::default();
    let (_, _, failed) = ops.open_path(&dir.join("buck_circuit_entry.ddec"));
    assert!(!failed);
    ops
}

fn request(kind: &str) -> Value {
    // 回归用例只依赖随仓库发布的卡，默认厂商卡由单独的桌面端到端测试核验。
    let card = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/p4/double.json");
    json!({"requestId":"test-solve", "kind":kind, "cardPath":card, "startTick":99990, "endTick":100085,"preRunTicks":20})
}

fn terminal(runner: &JobRunner) -> JobEvent {
    let start = Instant::now();
    loop {
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "等待运行终态超时"
        );
        match runner.try_recv_event() {
            Some(ev @ (JobEvent::Terminal { .. } | JobEvent::DeviceTerminal(_))) => return ev,
            None => thread::sleep(Duration::from_millis(10)),
            _ => (),
        }
    }
}

fn result(devices: &mut DeviceRunner, jobs: &JobRunner) -> Value {
    let JobEvent::DeviceTerminal(reply) = terminal(jobs) else {
        panic!("缺少器件终态")
    };
    devices.finish();
    assert_eq!(reply["requestId"], "test-solve");
    assert_eq!(reply["source"], "p4");
    reply
}

#[test]
fn trust_busy_and_forged_inputs_fail_without_starting_jobs() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ops = project(tmp.path());
    let jobs = JobRunner::default();
    let mut devices = DeviceRunner::default();
    let mut reject = |ops: &ProjectOps, req: &Value, busy, code: &str| {
        let r = devices.start(ops, req, busy, jobs.notifier(None)).unwrap();
        assert_eq!(r["diagnostics"][0]["code"], code);
        assert_eq!(r["status"], "failed");
        assert_eq!(r["requestId"], "test-solve");
        assert!(r["metrics"].is_null());
    };
    let req = request("dpt");
    reject(&ops, &req, false, "trust.denied");
    ops.grant_trust("native");
    reject(&ops, &req, true, "job.already_running");
    let mut replay = request("shortWindow");
    replay["runId"] = json!("imported");
    reject(&ops, &replay, false, "l2.source_mismatch");
    for field in ["recordPath", "sha256", "outDir"] {
        let mut bad = req.clone();
        bad[field] = json!("forged");
        reject(&ops, &bad, false, "l2.invalid_request");
    }
    assert!(!tmp.path().join(".ddea_runs").exists());
}

#[test]
fn explicit_library_cannot_supply_its_own_hash_or_bypass_the_worker_grant() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ops = project(tmp.path());
    ops.grant_trust("native");
    let fake = tmp.path().join("ngspice.dll");
    fs::write(&fake, b"dummy").unwrap();
    assert_eq!(library(Some(&fake), tmp.path()).unwrap().1, WIN46);
    assert!(library(Some(Path::new("ngspice.dll")), tmp.path()).is_err());
    if resolve_sibling_executable("ddea.exe").is_err() {
        return;
    }
    let jobs = JobRunner::default();
    let mut devices = DeviceRunner::default();
    let mut req = request("dpt");
    req["spicePath"] = json!(fake);
    assert!(
        devices
            .start(&ops, &req, false, jobs.notifier(None))
            .is_none()
    );
    devices.cancel("wrong-id");
    let r = result(&mut devices, &jobs);
    assert_eq!(r["status"], "failed");
    assert!(
        r["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("SHA256"),
        "{r}"
    );
    assert!(
        devices
            .start(&ops, &req, false, jobs.notifier(None))
            .is_none()
    );
    devices.cancel("test-solve");
    assert_eq!(
        devices
            .start(&ops, &req, false, jobs.notifier(None))
            .unwrap()["diagnostics"][0]["code"],
        "job.already_running"
    );
    assert_eq!(result(&mut devices, &jobs)["status"], "cancelled");
    assert!(!devices.is_active());
}

#[test]
fn desktop_buck_l1_binds_replay_to_the_latest_verified_record() {
    if resolve_worker_executable().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let mut ops = project(tmp.path());
    assert_eq!(ops.grant_trust("native")["trustGranted"], true);
    let mut jobs = JobRunner::default();
    let mut devices = DeviceRunner::default();
    let mut run =
        json!({"sourcePath":ops.root_path, "frozenDocument":ops.root_document, "frozenRevision":1});
    run["frozenDocument"]["instances"][0]["overrides"]["ki"] = json!(10);
    ops.restore_editor_numbers("job.run", &mut run);
    let initial = jobs.start_job(&mut ops, None, &run).initial_job_status;
    assert_eq!(initial["status"], "accepted", "{initial}");
    devices.track(&ops, &run, &initial);
    let JobEvent::Terminal {
        run_id,
        out_dir,
        status,
        error,
        ..
    } = terminal(&jobs)
    else {
        panic!("缺少 L1 终态")
    };
    assert_eq!(status, "completed", "{error}");
    let loaded = load_run_directory(&out_dir);
    assert_eq!(payload::run(&out_dir, &loaded)["engine"], "buck-g1/1");
    devices.completed(&run_id, &loaded);
    let l1 = devices.latest.as_ref().unwrap();
    let project = Project {
        source: ops.root_path.clone().unwrap(),
        document: ops.root_document.clone().unwrap(),
    };
    verify_source(&project, l1).unwrap();
    let mut req = request("shortWindow");
    req["runId"] = json!("stale");
    assert_eq!(
        devices
            .start(&ops, &req, false, jobs.notifier(None))
            .unwrap()["diagnostics"][0]["code"],
        "l2.source_mismatch"
    );
    req["runId"] = json!(run_id);
    if env::var_os("DDEA_NGSPICE").is_some() && env::var_os("DDEA_NGSPICE_SHA256").is_some() {
        for input in [&req, &request("dpt")] {
            assert!(
                devices
                    .start(&ops, input, false, jobs.notifier(None))
                    .is_none()
            );
            let r = result(&mut devices, &jobs);
            assert_eq!(r["status"], "completed", "{}", r["diagnostics"]);
            assert_eq!(r["kind"], input["kind"]);
            assert!(r["evidence"]["samples"].as_u64().unwrap() > 100);
            assert!(
                Path::new(r["recordPath"].as_str().unwrap())
                    .join("waves.json")
                    .is_file()
            );
            if input["kind"] == "shortWindow" {
                assert_eq!(r["evidence"]["replay"]["source"]["runId"], run_id);
                assert_eq!(r["openLoopLabel"], OPEN_LOOP_REPLAY_LABEL);
            }
        }
    } else {
        let selection = json!({"startTick":99990, "endTick":100085, "preRunTicks":20});
        let replay = ddea_runtime::window::extract(&out_dir, &selection).unwrap();
        assert_eq!(replay["source"]["runId"], run_id);
    }
    let manifest = out_dir.join("manifest.json");
    let mut altered = read_json(&manifest).unwrap();
    altered["runId"] = json!("other");
    fs::write(manifest, altered.to_string()).unwrap();
    assert!(verify_source(&project, devices.latest.as_ref().unwrap()).is_err());
    devices.reset_source();
    assert!(devices.latest.is_none());
}
