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
    ops.open_history_for_test(&dir.join("buck_circuit_entry.ddec"));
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
fn desktop_continuous_window_requires_verified_current_l1_and_matching_clock() {
    if resolve_worker_executable().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let entry = tmp.path().join("buck.ddec");
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../../tests/app/fixtures/wired/buck_step.ddec"
    ))
    .unwrap();
    doc["experiment"]["endTime"] = json!(25e-6);
    fs::write(&entry, doc.to_string()).unwrap();
    let mut ops = ProjectOps::default();
    assert!(!ops.open_path(&entry).2);
    assert_eq!(ops.grant_trust("native")["trustGranted"], true);
    let mut run = json!({"requestId":"l1","sourcePath":entry,"frozenRevision":1,"frozenDocument":ops.root_document});
    let report = crate::bridge::circuit::compile(&mut ops, &run);
    assert_eq!(report["ok"], true, "{report}");
    run["circuitPlanDigest"] = report["planDigest"].clone();
    let mut jobs = JobRunner::default();
    let mut devices = DeviceRunner::default();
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
    devices.completed(&run_id, &load_run_directory(&out_dir));
    let mut req = request("shortWindow");
    req["runId"] = json!(run_id);
    assert_eq!(
        devices
            .start(&ops, &req, false, jobs.notifier(None))
            .unwrap()["diagnostics"][0]["code"],
        "l2.source_mismatch"
    );
    req["continuousWindow"] = json!({"originCommit":1,"startCommit":11,"endCommit":101});
    assert_eq!(
        devices
            .start(&ops, &req, false, jobs.notifier(None))
            .unwrap()["diagnostics"][0]["code"],
        "l2.invalid_request"
    );
    for k in ["startTick", "endTick", "preRunTicks"] {
        req[k] = json!(0);
    }
    let window = ddea_runtime::window::extract(&out_dir, &req["continuousWindow"]).unwrap();
    assert_eq!(window["source"]["engine"], "circuit-l1/1");
    super::l2_record::check_continuous(&window, &json!([])).unwrap();
    if env::var_os("DDEA_NGSPICE").is_some() && env::var_os("DDEA_NGSPICE_SHA256").is_some() {
        assert!(
            devices
                .start(&ops, &req, false, jobs.notifier(None))
                .is_none()
        );
        let r = result(&mut devices, &jobs);
        assert_eq!(r["status"], "completed", "{}", r["diagnostics"]);
        assert_eq!(r["openLoopLabel"], OPEN_LOOP_REPLAY_LABEL);
        assert_eq!(r["evidence"]["replay"], window);
    }
}

#[test]
fn desktop_replay_uses_frozen_parallel_stage_and_real_step() {
    if resolve_worker_executable().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = project(tmp.path()).root_path.unwrap();
    let mut model = read_json(&path).unwrap();
    let exp = &mut model["experiment"];
    exp.as_object_mut().unwrap().remove("step");
    exp["endTime"] = json!(4e-5);
    exp["switchFrequency"] = json!(50_000);
    exp["signals"] =
        json!([{"id":"s","type":"Step","stepTime":1.5e-5,"initialValue":12,"finalValue":8}]);
    let parts = model["components"].as_array_mut().unwrap();
    parts[0]["value"] = json!(28);
    parts[1]["id"] = json!("high");
    parts[3]["initialCurrent"] = json!(0.75);
    parts[3]["value"] = json!(2e-4);
    parts[5] =
        json!({"id":"r1","type":"VariableResistor","p":"out","n":"0","resistanceSource":"s"});
    parts.extend([
        json!({"id":"L2","type":"L","p":"sw","n":"out","value":2e-4,"initialCurrent":0.75}),
        json!({"id":"r2","type":"R","p":"0","n":"out","value":8}),
    ]);
    fs::write(&path, model.to_string()).unwrap();
    let mut ops = ProjectOps::default();
    ops.open_history_for_test(&path);
    assert_eq!(ops.grant_trust("native")["trustGranted"], true);
    let mut jobs = JobRunner::default();
    let run = json!({"sourcePath":path,"frozenDocument":ops.root_document,"frozenRevision":1});
    let initial = jobs
        .start_history_for_test(&mut ops, &run)
        .initial_job_status;
    assert_eq!(initial["status"], "accepted", "{initial}");
    let JobEvent::Terminal {
        out_dir,
        status,
        error,
        ..
    } = terminal(&jobs)
    else {
        panic!("缺少 L1 终态")
    };
    assert_eq!(status, "completed", "{error}");
    let extract = |start| {
        ddea_runtime::window::extract(
            &out_dir,
            &json!({"startTick":start,"endTick":300,"preRunTicks":20}),
        )
    };
    assert!(extract(169).unwrap_err().to_string().contains("r1"));
    let replay = extract(170).unwrap();
    assert_eq!(replay["source"]["switchId"], "high");
    assert_eq!(replay["source"]["endTick"], 400);
    assert_eq!(replay["initial"]["busV"], 28.);
    assert_eq!(replay["initial"]["inductanceH"], 1e-4);
    assert_eq!(replay["initial"]["loadOhm"], 4.);
    let card = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/p4/double.json");
    let plan = ddea_runtime::device::prepare(
        &read_json(&card).unwrap(),
        card.parent().unwrap(),
        Some(&replay),
    )
    .unwrap();
    let net = plan["netlist"].as_str().unwrap();
    assert!(net.contains("Vbus bus 0 2.8e1\n") && net.contains("Rload out 0 4e0\n"));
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
    let initial = jobs
        .start_history_for_test(&mut ops, &run)
        .initial_job_status;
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
