use super::super::{Launch, ProjectOps, handle_l2_load_double_pulse, handle_l2_run_short_window};
use super::*;
use std::fs;
use tempfile::tempdir;

fn dpt(req: &Value) -> Value {
    let cfg = Launch::parse(
        ["--dev-url", "http://127.0.0.1:5173/", "--smoke"]
            .into_iter()
            .map(str::to_owned),
    )
    .unwrap();
    handle_l2_load_double_pulse(&ProjectOps::default(), &cfg, req)
}

fn short(req: &Value) -> Value {
    handle_l2_run_short_window(None, &ProjectOps::default(), req)
}

fn write(dir: &Path, m: &Value, wave: &Value) {
    fs::write(dir.join("manifest.json"), m.to_string()).unwrap();
    fs::write(dir.join("waves.json"), wave.to_string()).unwrap();
}

// 使用平台的转换、计量实现构造小型契约样本。这里不调用求解器。
fn fixture(replay: bool) -> (Value, Value) {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/p4");
    let card = read_json(base.join("double.json")).unwrap();
    let window = replay.then(|| json!({
        "source":{"runId":"buck-1","digest":"a".repeat(64)}, "openLoop":true,"side":"right",
        "originTick":100,"startTick":120,"endTick":200,"preRunTicks":20,"tickSeconds":1e-7,
        "originSeconds":1e-5,"preRunSeconds":2e-6,"startSeconds":12e-6,"endSeconds":2e-5,"durationSeconds":1e-5,
        "initial":{"iL":2,"vout":12,"gate":0,"gateLeft":0,"busV":24,"loadOhm":6,"inductanceH":1e-4,"capacitanceF":2.2e-4},
        "startState":{"iL":2,"vout":12,"gate":0,"gateLeft":0},"tolerances":{"iLA":0.1,"voutV":0.1},"gates":[]
    }));
    let mut plan = ddea_runtime::device::prepare(&card, &base, window.as_ref()).unwrap();
    plan["model"]["convergence"] = json!("converged");
    let mut wave = json!({
        "solver":"ngspice-46", "process":{"exitCode":0,"interrupted":null,"librarySha256":"a".repeat(64),"netlistSha256":"b".repeat(64)},
        "timeBase":"transient", "openLoop":replay,"units":{"timeS":"s","vdsV":"V","idsA":"A","vgsV":"V"},
        "timeS":[1e-9,9e-6,1.2e-5,1.7e-5],"vdsV":[31,3,25,2],"idsA":[0,2,1,3],"vgsV":[0,10,0,10]
    });
    if replay {
        wave["timeBase"] = json!("L1");
        wave["timeS"] = json!([12e-6, 14e-6, 15e-6, 2e-5]);
        wave["units"]["iLA"] = json!("A");
        wave["units"]["voutV"] = json!("V");
        wave["iLA"] = json!([2, 3, 4, 5]);
        wave["voutV"] = json!([12, 12, 12, 12]);
        wave["initialization"] =
            json!({"method":"pre-run","preRunVerified":true,"currentErrorA":0,"voltageErrorV":0});
    }
    let metrics = switching::measure(&wave, &plan["windows"]).unwrap();
    let manifest = json!({
        "format":"ddea.l2/1", "runId":"test-1", "status":"completed", "ok":true,
        "diff":plan["diff"],"model":plan["model"],"openLoop":replay,"replay":window,
        "solver":wave["solver"],"process":wave["process"],"timeBase":wave["timeBase"],"units":wave["units"],
        "samples":4,"metrics":metrics,"initialization":wave["initialization"]
    });
    (manifest, wave)
}

fn rejected(result: &Value) {
    assert_eq!(result["source"], "p4");
    assert_eq!(result["ok"], false);
    assert_eq!(result["openLoopLabel"], OPEN_LOOP_REPLAY_LABEL);
    assert!(result["metrics"].is_null());
    assert_eq!(result["dataset"]["signals"], json!([]));
    assert_eq!(result["diagnostics"][0]["severity"], "error");
}

#[test]
fn dpt_import_matches_nonuniform_trace_and_uses_recorded_card() {
    let dir = tempdir().unwrap();
    let (m, wave) = fixture(false);
    write(dir.path(), &m, &wave);
    let mut req = json!({"recordPath":dir.path().join("manifest.json"),"expectedRunId":"test-1", "tempC":125});
    let r = dpt(&req);
    assert_eq!(r["status"], "completed", "{}", r["diagnostics"]);
    assert_eq!(r["runId"], m["runId"]);
    assert_eq!(r["source"], "p4");
    assert_eq!(r["kind"], "dpt");
    assert_eq!(r["openLoopReplay"], false);
    assert_eq!(r["dataset"]["signals"][1]["samples"][1]["time"], 9e-6);
    assert_eq!(r["dataset"]["signals"].as_array().unwrap().len(), 3);
    assert_eq!(r["metrics"]["tempC"], 25.);
    assert_eq!(r["metrics"]["rgOffOhm"], 5);
    assert_eq!(r["metrics"]["eOnJ"], m["metrics"]["eOnJ"]);
    assert_eq!(
        r["metrics"]["dvDtVPerNs"],
        m["metrics"]["maxAbsDvDtVPerS"].as_f64().unwrap() * 1e-9
    );
    rejected(&short(&req));
    req["expectedRunId"] = json!("wrong");
    rejected(&dpt(&req));
}

#[test]
fn replay_import_keeps_l1_time_and_missing_energies_without_local_l1() {
    let dir = tempdir().unwrap();
    let (m, mut wave) = fixture(true);
    write(dir.path(), &m, &wave);
    let req = json!({"recordPath":dir.path()});
    let r = short(&req);
    assert_eq!(r["status"], "completed", "{}", r["diagnostics"]);
    assert_eq!(r["openLoopLabel"], OPEN_LOOP_REPLAY_LABEL);
    assert_eq!(r["evidence"]["replay"]["source"]["runId"], "buck-1");
    assert_eq!(r["preRunS"], 2e-6);
    assert_eq!(r["windowStart"], 12e-6);
    assert_eq!(r["dataset"]["signals"].as_array().unwrap().len(), 5);
    assert_eq!(r["dataset"]["signals"][4]["samples"][0]["time"], 12e-6);
    assert!(r["metrics"]["eOnJ"].is_null());
    assert!(r["metrics"]["eOffJ"].is_null());
    rejected(&dpt(&req));
    for (key, bad) in [
        ("/replay/startTick", json!(121)),
        ("/replay/side", json!("left")),
        (
            "/replay/gates",
            json!([{"tick":130,"time":3e-6,"left":1,"right":0}]),
        ),
        ("/replay/startState/gate", json!(1)),
        ("/replay/preRunTicks", json!(0)),
    ] {
        let mut invalid = m.clone();
        *invalid.pointer_mut(key).unwrap() = bad;
        write(dir.path(), &invalid, &wave);
        rejected(&short(&req));
    }
    wave["iLA"][0] = json!(3);
    write(dir.path(), &m, &wave);
    rejected(&short(&req));
}

#[test]
fn continuous_import_preserves_subsample_edges_and_detects_clock_tampering() {
    let r = json!({"originCommit":1,"startCommit":2,"endCommit":4,
        "originSeconds":0.,"startSeconds":1e-6,"endSeconds":3e-6,
        "durationSeconds":3e-6,"preRunSeconds":1e-6,
        "source":{"engine":"circuit-l1/1","endCommit":4,"S":4,"D":4,"samplePeriod":1e-6,
            "endSeconds":3e-6,"switchId":"Q","switchType":"Mosfet","inductorId":"L",
            "capacitorId":"C","loadId":"R","loadOhm":12.},
        "initial":{"gateLeft":0,"gate":0,"busV":24.,"loadOhm":12.,"inductanceH":1e-4,"capacitanceF":1e-6},
        "startState":{"gateLeft":1,"gate":0},
        "gates":[{"eventTime":0.31e-6,"time":0.31e-6,"left":0,"right":1},
                 {"eventTime":1e-6,"time":1e-6,"left":1,"right":0}]});
    let windows = json!([{"startS":1e-6,"endS":2e-6,"kind":"off"}]);
    check_continuous(&r, &windows).unwrap();
    for (ptr, value) in [
        ("/source/D", json!(3)),
        ("/source/samplePeriod", json!(2e-6)),
        ("/startCommit", json!(3)),
        ("/gates/0/eventTime", json!(0.3e-6)),
        ("/gates/1/left", json!(0)),
        ("/startState/gateLeft", json!(0)),
        ("/initial/loadOhm", json!(6.)),
    ] {
        let mut changed = r.clone();
        *changed.pointer_mut(ptr).unwrap() = value;
        assert!(check_continuous(&changed, &windows).is_err(), "{ptr}");
    }
}

#[test]
fn replay_uses_recorded_load_profile_and_source_duration() {
    let (m, _) = fixture(true);
    let mut r = m["replay"].clone();
    let windows = &m["metrics"]["windows"];
    let select = |r: &mut Value, origin: u64| {
        for (key, time, tick) in [
            ("originTick", "originSeconds", origin),
            ("startTick", "startSeconds", origin + 20),
            ("endTick", "endSeconds", origin + 100),
        ] {
            r[key] = json!(tick);
            r[time] = json!(tick as f64 * BuckTiming::TICK_SECONDS);
        }
    };
    r["source"]["switchId"] = json!("开关2");
    r["source"]["endTick"] = json!(300_000);
    r["source"]["loads"] = json!([{"id":"r","initial":6,"step":null}]);
    select(&mut r, 49_990);
    check_gate_clock(&r, windows).unwrap();
    select(&mut r, 299_900);
    check_gate_clock(&r, windows).unwrap();
    select(&mut r, 299_901);
    assert!(check_gate_clock(&r, windows).is_err());
    r["source"]["loads"][0]["step"] = json!([30000, 4]);
    select(&mut r, 29_900);
    assert!(check_gate_clock(&r, windows).is_err());
    select(&mut r, 30_000);
    assert!(check_gate_clock(&r, windows).is_err());
    r["initial"]["loadOhm"] = json!(4);
    check_gate_clock(&r, windows).unwrap();
    r["source"]["loads"] = Value::Null;
    assert!(check_gate_clock(&r, windows).is_err());
}

#[test]
fn sw_import_preserves_direct_samples_and_rejects_mismatched_probes() {
    let dir = tempdir().unwrap();
    let req = json!({"recordPath":dir.path()});
    for replay in [false, true] {
        let load = |m: &Value, wave: &Value| {
            write(dir.path(), m, wave);
            if replay { short(&req) } else { dpt(&req) }
        };
        let (mut m, mut wave) = fixture(replay);
        m["diff"]["probes"]["Vsw"] = json!("SW-0");
        rejected(&load(&m, &wave));
        m["units"]["vswV"] = json!("V");
        wave["units"]["vswV"] = json!("V");
        rejected(&load(&m, &wave));
        wave["vswV"] = json!([-1, 22, 0, 24]);
        let result = load(&m, &wave);
        assert_eq!(result["status"], "completed", "{}", result["diagnostics"]);
        let signals = result["dataset"]["signals"].as_array().unwrap();
        assert_eq!(signals.len(), if replay { 6 } else { 4 });
        let sw = signals.last().unwrap();
        assert_eq!(sw["descriptor"]["id"], "vswV");
        assert_eq!(sw["descriptor"]["name"], "Vsw");
        assert_eq!(sw["descriptor"]["unit"], "V");
        for (i, sample) in sw["samples"].as_array().unwrap().iter().enumerate() {
            assert_eq!(sample["time"], wave["timeS"][i]);
            assert_eq!(sample["value"], wave["vswV"][i]);
        }
        for invalid in [json!([1]), json!([0, 1, null, 3])] {
            let mut bad = wave.clone();
            bad["vswV"] = invalid;
            rejected(&load(&m, &bad));
        }
        let mut bad = m.clone();
        bad["diff"]["probes"]["Vsw"] = json!("D-S");
        rejected(&load(&bad, &wave));
        bad["diff"]["probes"].as_object_mut().unwrap().remove("Vsw");
        rejected(&load(&bad, &wave));
        m["units"]["vswV"] = json!("A");
        wave["units"]["vswV"] = json!("A");
        rejected(&load(&m, &wave));
    }
}

#[test]
fn ti_short_drain_retains_trace_resistor_and_requires_sw() {
    for replay in [false, true] {
        let (mut m, _) = fixture(replay);
        m["model"]["subcircuit"] = json!("CSD18543Q3A");
        m["model"]["origin"] = json!("TI SLPM286");
        m["model"]["adapter"] = json!("bsim3-vds/1");
        m["model"]["version"] = json!("1.00");
        m["diff"]["busV"] = json!(24);
        m["diff"]["temperatureC"] = json!(25);
        m["diff"]["parasitics"]["padCapacitancePerDeviceF"] = json!(8e-12);
        m["model"]["sha256"] = json!(ddea_runtime::device::SLPM286_SHA256);
        m["diff"]["parasitics"]["loopResistanceOhm"] = json!(0.005);
        assert!(check_device(&m, replay).is_err());
        m["diff"]["probes"]["Vsw"] = json!("SW-0");
        assert!(check_device(&m, replay).unwrap());
        m["diff"]["parasitics"]["drainL"]["policy"] = json!("short");
        assert!(check_device(&m, replay).is_err());
        m["diff"]["foldedDrain"]["sensePositive"] = json!("trace");
        assert!(check_device(&m, replay).unwrap());
        m["diff"]["parasitics"]["loopResistanceOhm"] = json!(0.0);
        assert!(check_device(&m, replay).is_err());
    }
}

#[test]
fn broken_or_cancelled_record_never_falls_back_to_sample_or_residual_waves() {
    let dir = tempdir().unwrap();
    let (m, wave) = fixture(false);
    let mut req = json!({"recordPath":"", "path":Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/app/fixtures/a4/v09_model_diff/dpt_waveform.json")});
    rejected(&dpt(&req));
    req["recordPath"] = json!(dir.path());
    rejected(&dpt(&req));
    for (key, bad) in [
        ("/status", json!("cancelled")),
        ("/status", json!("failed")),
        ("/ok", json!(false)),
        ("/samples", json!(3)),
        ("/diff/pins/D", json!("g")),
        ("/diff/drive/reference", json!("G")),
        ("/diff/parasitics/shuntC/policy", json!("short")),
        ("/metrics/windows/0/startS", json!(0)),
        ("/metrics/eOnJ", json!(0)),
        ("/model/calibration", json!("verified")),
    ] {
        let mut invalid = m.clone();
        *invalid.pointer_mut(key).unwrap() = bad;
        write(dir.path(), &invalid, &wave);
        let result = dpt(&req);
        rejected(&result);
        if invalid["status"] == "cancelled" {
            assert_eq!(result["status"], "cancelled");
        }
    }
    for (key, bad) in [
        ("/timeS/1", json!(0)),
        ("/vgsV", json!([])),
        ("/units/idsA", json!("V")),
        ("/process/exitCode", json!(1)),
    ] {
        let mut invalid = wave.clone();
        *invalid.pointer_mut(key).unwrap() = bad;
        write(dir.path(), &m, &invalid);
        rejected(&dpt(&req));
    }
}
