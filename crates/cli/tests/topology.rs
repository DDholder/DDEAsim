//! 通用 L1 黑盒回归，必须使用真实的 CLI、隔离工作进程和 P2 记录器。
use anyhow::Result;
use ddea_project::{Project, prepare_entry, prepare_input, read_json};
use ddea_record::{CircuitTrace, Recorder, circuit_worker};
use ddea_runtime::RunSession;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command, time::Duration};

const FILE: &str = "network.ddec";

fn cli(dir: &Path, args: &[&str], code: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_ddea"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?} {result}");
    assert_eq!(result["ok"], code == 0);
    result
}

fn compile(dir: &Path, source: &str) -> Value {
    cli(dir, &["compile", source, "--target", "L1", "--explain"], 0)
}

fn divider() -> Value {
    json!({
        "schemaVersion":"1.0","interfaceVersion":"1.0","projectId":"divider",
        "kind":"circuit","ports":[],
        "components":[
            {"type":"Voltage","id":"source","p":"bus","n":"0","value":12},
            {"type":"R","id":"upper","p":"bus","n":"middle","value":1000},
            {"type":"R","id":"lower","p":"middle","n":"0","value":2000},
            {"type":"Ground","id":"ref"}
        ],
        "experiment":{"wiringVersion":2,"workload":{"kind":"circuit-l1"},"samplePeriod":0.00001,"endTime":0.000025,
            "observations":{"version":1,"pairs":[{"p":"0","n":"middle"},{"p":"middle","n":"middle"}]}}
    })
}

fn measure(frame: &Value, id: &str, expected: f64) {
    let value = frame["values"][id].as_f64().unwrap();
    assert!(
        (value - expected).abs() <= 1e-6 + 1e-5 * expected.abs(),
        "{id} {value} ≠ {expected}"
    );
}

fn ideal_drive(input: &mut Value, frequency: f64, duty: f64, reference: &str) {
    input["components"].as_array_mut().unwrap().push(json!({
        "id":"gate","type":"Voltage","p":"g","n":reference,"value":15.,"pwmDrive":"gate"
    }));
    input["experiment"]["controls"] =
        json!([{"type":"Constant","id":"cmd","value":duty,"unit":"1"}]);
    input["experiment"]["drives"] = json!([{"id":"gate","frequency":frequency,"control":"cmd"}]);
}

#[test]
fn q05_divider_compile_run_replay_and_polarity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut input = divider();
    fs::write(root.join(FILE), input.to_string())?;
    let plan = compile(root, FILE);
    let brief = cli(root, &["compile", FILE, "--target", "L1"], 0);
    assert_eq!(brief["planDigest"], plan["planDigest"]);
    assert!(brief.get("rows").is_none());
    assert!(plan["rows"].is_array());
    assert_eq!(plan["target"], "L1");
    assert_eq!(plan["samples"], 4);
    assert_eq!(plan["components"].as_array().unwrap().len(), 3);
    assert_eq!(plan["nets"]["middle"].as_array().unwrap().len(), 2);
    assert_eq!(read_json(root.join(FILE))?, input);
    assert_eq!(fs::read_dir(root)?.count(), 1);
    let result = cli(root, &["run", FILE, "--out", "original"], 0);
    assert_eq!(result["planDigest"], plan["planDigest"]);
    assert_eq!(result["channels"], plan["channels"]);
    assert_eq!(result["simulated"], true);
    assert_eq!(result["S"], 4);
    assert_eq!(result["D"], 4);
    let frames = Recorder::read_verified(&root.join("original"));
    assert_eq!(frames.len(), 4);
    for frame in &frames {
        measure(frame, r#"V["middle","0"]"#, 8.);
        measure(frame, r#"V["0","middle"]"#, -8.);
        measure(frame, r#"V["middle","middle"]"#, 0.);
        measure(frame, r#"I["upper"]"#, 0.004);
        measure(frame, r#"I["source"]"#, -0.004);
    }
    input["view"] = json!({"pan":[5,5]});
    fs::write(root.join(FILE), input.to_string())?;
    assert_eq!(compile(root, FILE)["planDigest"], plan["planDigest"]);
    input["components"][2]["value"] = json!(1000);
    fs::write(root.join(FILE), input.to_string())?;
    let changed = cli(root, &["run", FILE, "--out", "changed"], 0);
    assert_ne!(result["planDigest"], changed["planDigest"]);
    measure(
        &Recorder::read_verified(&root.join("changed"))[0],
        r#"V["middle","0"]"#,
        6.,
    );
    let replay = cli(root, &["replay", "original", "--out", "again"], 0);
    assert_eq!(replay["match"], true);
    assert_eq!(frames, Recorder::read_verified(&root.join("again")));
    Ok(())
}

#[test]
fn circuit_wired_measurements_have_no_implicit_channels() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut input = divider();
    input["components"] = json!([
        {"type":"Voltage","id":"source","p":"bus","n":"0","value":12,"modelLevel":"engineering"},
        {"type":"Ammeter","id":"Ammeter_1","p":"bus","n":"middle"},
        {"type":"R","id":"R","p":"middle","n":"0","value":6,"powerRole":"loss"}
    ]);
    input["experiment"]["measurementPlan"] = json!({"version":1,"analysis":false,"channels":[]});
    fs::write(root.join(FILE), input.to_string())?;
    let empty = cli(root, &["run", FILE, "--out", "empty"], 0);
    assert_eq!(empty["channels"], json!([]));
    assert_eq!(
        Recorder::read_verified(&root.join("empty"))[0]["values"],
        json!({})
    );
    input["experiment"]["measurementPlan"]["channels"] = json!([
        r#"I["Ammeter_1"]"#,
        r#"V["middle","0"]"#,
        r#"W["R",1]"#,
        r#"J["R",1]"#
    ]);
    fs::write(root.join(FILE), input.to_string())?;
    let result = cli(root, &["run", FILE, "--out", "observed"], 0);
    assert_eq!(result["channels"].as_array().unwrap().len(), 4);
    let frames = Recorder::read_verified(&root.join("observed"));
    for frame in &frames {
        measure(frame, r#"I["Ammeter_1"]"#, 2.);
        measure(frame, r#"V["middle","0"]"#, 12.);
        measure(frame, r#"W["R",1]"#, 24.);
        measure(frame, r#"J["R",1]"#, 24. * frame["time"].as_f64().unwrap());
    }
    let replay = cli(root, &["replay", "observed", "--out", "replayed"], 0);
    assert_eq!(replay["match"], true);
    Ok(())
}

#[test]
fn engineering_losses_balance_and_replay_from_frozen_channels() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut input = divider();
    input["components"] = json!([
        {"type":"Voltage","id":"source","p":"bus","n":"0","value":14,
            "modelLevel":"engineering","internalResistance":0.25},
        {"type":"IGBT","id":"Q","p":"bus","n":"sw","gate":"g",
            "modelLevel":"engineering","saturationVoltage":1.5,"onResistance":0.25},
        {"type":"L","id":"L1","p":"sw","n":"middle","value":1e-3,"initialCurrent":2,
            "modelLevel":"engineering","dcr":0.25},
        {"type":"R","id":"wire","p":"middle","n":"out","value":0.5,"powerRole":"loss"},
        {"type":"R","id":"load","p":"out","n":"0","value":5,"powerRole":"load"},
        {"type":"Voltage","id":"Emf","p":"emf","n":"0","value":14.}
    ]);
    ideal_drive(&mut input, 10000., 0.5, "sw");
    // 电源的电动势和内阻压降分别与实测源电流配对。其余支路在稳态下端口功率等于耗散功率。
    let meters = [
        (json!(["source", -1, "emf", "0"]), 28.),
        (json!(["source", -1, "emf", "bus"]), 1.),
        (json!(["Q", 1]), 4.),
        (json!(["L1", 1]), 1.),
        (json!(["wire", 1]), 2.),
        (json!(["load", 1]), 20.),
    ];
    let mut channels = vec![
        r#"V["bus","0"]"#.to_owned(),
        r#"V["out","0"]"#.to_owned(),
        r#"I["L1"]"#.to_owned(),
    ];
    for (key, _) in &meters {
        channels.extend([format!("W{key}"), format!("J{key}")]);
    }
    input["experiment"]["measurementPlan"] =
        json!({"version":1,"analysis":false,"channels":channels});
    fs::write(root.join(FILE), input.to_string())?;
    let plan = compile(root, FILE);
    let result = cli(root, &["run", FILE, "--out", "power"], 0);
    assert_eq!(result["channels"], plan["channels"]);
    let frames = Recorder::read_verified(&root.join("power"));
    assert_eq!(frames.len(), 4);
    // 稳态 2 A，输入 28 W，负载 20 W，其余 8 W 全部耗散。末段只有 5 µs。
    for frame in &frames {
        let time = frame["time"].as_f64().unwrap();
        measure(frame, r#"V["bus","0"]"#, 13.5);
        measure(frame, r#"V["out","0"]"#, 10.);
        measure(frame, r#"I["L1"]"#, 2.);
        for (key, watts) in &meters {
            let p = format!("W{key}");
            let e = format!("J{key}");
            assert_eq!(frame["units"][&p], "W");
            assert_eq!(frame["units"][&e], "J");
            measure(frame, &p, *watts);
            let energy = frame["values"][&e].as_f64().unwrap();
            assert!((energy - watts * time).abs() < 1e-11, "{e} {energy}");
        }
    }
    input["components"][2]["dcr"] = json!(0.5);
    fs::write(root.join(FILE), input.to_string())?;
    assert_ne!(compile(root, FILE)["planDigest"], plan["planDigest"]);
    let replay = cli(root, &["replay", "power", "--out", "copy"], 0);
    assert_eq!(replay["match"], true);
    assert_eq!(frames, Recorder::read_verified(&root.join("copy")));
    Ok(())
}

#[test]
fn engineering_ideal_selection_and_parameter_validation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut input = divider();
    input["components"][0]["modelLevel"] = json!("ideal");
    input["components"][0]["internalResistance"] = json!(3000);
    fs::write(root.join(FILE), input.to_string())?;
    cli(root, &["run", FILE, "--out", "ideal"], 0);
    let frame = &Recorder::read_verified(&root.join("ideal"))[0];
    measure(frame, r#"V["middle","0"]"#, 8.);
    assert!(frame["values"].get(r#"P["input","source"]"#).is_none());
    input["experiment"]["measurementPlan"] = json!({"version":1,"analysis":false,"channels":[],
        "groups":[{"id":"source","input":r#"W["source",-1]"#,"load":r#"W["lower",1]"#,"loss":r#"W["upper",1]"#}]});
    fs::write(root.join(FILE), input.to_string())?;
    cli(root, &["run", FILE, "--out", "enabled"], 0);
    let frame = &Recorder::read_verified(&root.join("enabled"))[0];
    measure(frame, r#"P["input","source"]"#, 0.048);
    for (i, key, value) in [
        (0, "internalResistance", json!(-0.1)),
        (0, "modelLevel", json!("unknown")),
        (1, "powerRole", json!("input")),
    ] {
        let mut invalid = input.clone();
        invalid["components"][i][key] = value;
        fs::write(root.join(FILE), invalid.to_string())?;
        let rejected = cli(root, &["run", FILE, "--out", "invalid"], 2);
        let diagnostic = &rejected["diagnostics"][0];
        assert_eq!(diagnostic["code"], "circuit.parameter");
        assert_eq!(diagnostic["pointer"], format!("/components/{i}/{key}"));
        assert!(!root.join("invalid").exists());
    }
    Ok(())
}

#[test]
fn engineering_capacitor_reports_terminal_current_and_dissipation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut input = divider();
    input["components"] = json!([
        {"type":"Voltage","id":"source","p":"middle","n":"0","value":12},
        {"type":"C","id":"filter","p":"middle","n":"0","value":1e-3,"initialVoltage":6,
            "modelLevel":"engineering","esr":1,"esl":1e-3,"leakageResistance":1}
    ]);
    input["experiment"] = json!({"wiringVersion":2,"workload":{"kind":"circuit-l1"},"endTime":0.001,
        "samplePeriod":0.0001,"maxStep":0.000002});
    input["experiment"]["measurementPlan"] = json!({"version":1,"analysis":false,"channels":[r#"I["filter"]"#,r#"I["source"]"#,r#"W["filter",1]"#,r#"J["filter",1]"#]});
    fs::write(root.join(FILE), input.to_string())?;
    cli(root, &["run", FILE, "--out", "filter"], 0);
    let frames = Recorder::read_verified(&root.join("filter"));
    assert_eq!(frames.len(), 11);
    for frame in &frames {
        // 归一化时间 x = t / 1 ms。初始端口电流为 0，漏电支路已消耗 36 W。
        let x = frame["time"].as_f64().unwrap() * 1000.;
        let i = 6. * (1. - (-x).exp() * x.cos());
        let v = 6. * (1. - (-x).exp() * x.sin());
        measure(frame, r#"I["filter"]"#, i);
        measure(frame, r#"I["source"]"#, -i);
        // 从端口功率中扣除 ESL 与电容的瞬时储能变化，独立复核等效内损耗。
        let di = 6. * (-x).exp() * (x.cos() + x.sin());
        let dv = 6. * (-x).exp() * (x.sin() - x.cos());
        let dissipation = frame["values"][r#"W["filter",1]"#].as_f64().unwrap() - (i * di + v * dv);
        let expected = i * i + v * v;
        assert!((dissipation - expected).abs() <= 1e-6 + 1e-5 * expected.abs());
        let joules = (72. * x - 12. * i + 18. * (1. - (-2. * x).exp())) * 1e-3;
        let stored_change = 0.5e-3 * (i * i + v * v - 36.);
        let loss = frame["values"][r#"J["filter",1]"#].as_f64().unwrap() - stored_change;
        assert!((loss - joules).abs() < 1e-7, "{x} {loss} ≠ {joules}");
    }
    Ok(())
}

#[test]
fn engineering_igbt_integrates_pwm_edges_between_samples() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut input = divider();
    input["components"][1] = json!({"type":"IGBT","id":"Q","p":"bus","n":"middle",
        "gate":"g","modelLevel":"engineering","saturationVoltage":1.5,"onResistance":0.25});
    input["components"][2]["value"] = json!(5);
    ideal_drive(&mut input, 100000., 0.4, "middle");
    input["experiment"]["measurementPlan"] = json!({"version":1,"analysis":false,"channels":[r#"J["Q",1]"#],
            "groups":[{"id":"Q","input":r#"W["source",-1]"#,"load":r#"W["lower",1]"#,"loss":r#"W["Q",1]"#}]});
    fs::write(root.join(FILE), input.to_string())?;
    cli(root, &["run", FILE, "--out", "pwm"], 0);
    let frames = Recorder::read_verified(&root.join("pwm"));
    assert_eq!(frames.len(), 4);
    // 10 µs 采样点始终落在导通沿，实际每周期只有 4 µs 导通。
    for (j, frame) in frames.iter().enumerate() {
        measure(frame, r#"P["loss","Q"]"#, if j < 3 { 4. } else { 0. });
        let energy = frame["values"][r#"E["loss","Q"]"#].as_f64().unwrap();
        measure(frame, r#"J["Q",1]"#, energy);
        assert!((energy - j as f64 * 16e-6).abs() < 1e-11);
    }
    Ok(())
}

#[test]
fn q08_q09_same_time_protection_precedes_mosfet_turn_on_and_survives_replay() -> Result<()> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/kernel/fixtures");
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::copy(source.join("ideal.json"), root.join("ideal.json"))?;
    let mut project = read_json(source.join("v02.ddec"))?;
    project["ports"] = json!([]);
    project["experiment"] = json!({"wiringVersion":2,"workload":{"kind":"circuit-l1"},"endTime":1e-5,"samplePeriod":1e-6});
    for (index, id, node, reference) in [(2, "hi", "gh", "sw"), (3, "lo", "gl", "0")] {
        project["components"][index]
            .as_object_mut()
            .unwrap()
            .remove("drive");
        project["components"][index]["gate"] = json!(node);
        project["components"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":id,"type":"Voltage","p":node,"n":reference,
            "value":15.,"pwmDrive":id}));
    }
    project["experiment"]["drives"] = json!([
        {"id":"hi","frequency":100000,"control":"duty"},
        {"id":"lo","frequency":100000,"control":"duty","inverted":true,"enable":"permit"}
    ]);
    for (name, fault) in [("synchronous", false), ("protected", true)] {
        project["experiment"]["controls"] = json!([
            {"id":"duty","type":"Constant","value":0.4},
            {"id":"permit","type":"Source","source":{"type":"Step","id":"permit","stepTime":4e-6,
                "initialValue":1.,"finalValue":if fault {0.} else {1.}}}
        ]);
        if fault {
            project["components"][3]["type"] = json!("MOSFET");
        }
        fs::write(root.join(FILE), project.to_string())?;
        let plan = compile(root, FILE);
        assert!(
            plan["components"]
                .as_array()
                .unwrap()
                .iter()
                .any(|part| part["id"] == "QL" && part["type"] == "Mosfet")
        );
        cli(root, &["run", FILE, "--out", name], 0);
        let frames = Recorder::read_verified(&root.join(name));
        assert_eq!(frames.len(), 11);
        measure(&frames[4], r#"I["L1"]"#, 0.48);
        measure(&frames[8], r#"I["L1"]"#, 0.);
        measure(&frames[10], r#"I["L1"]"#, if fault { 0. } else { -0.24 });
        measure(&frames[4], r#"G["lo"]"#, if fault { 0. } else { 1. });
        let events = frames[4]["events"].as_array().unwrap();
        measure(&frames[3], r#"Y["permit"]"#, 1.);
        measure(&frames[4], r#"Y["permit"]"#, if fault { 0. } else { 1. });
        assert!(
            events
                .iter()
                .any(|e| e["source"] == "gate.hi" && e["right"] == 0.)
        );
        assert_eq!(events.iter().any(|e| e["source"] == "gate.lo"), !fault);
        assert_eq!(events.iter().any(|e| e["source"] == "gate.QL"), !fault);
        assert_eq!(
            read_json(root.join(name).join("snapshot/input.json"))?["model"],
            project
        );
        assert_eq!(
            cli(root, &["replay", name, "--out", &format!("{name}-copy")], 0)["match"],
            true
        );
    }
    Ok(())
}

#[test]
fn q06_rc_uses_physical_time_and_a_short_final_interval() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut rc = divider();
    rc["components"][1]["value"] = json!(10);
    rc["components"][2] =
        json!({"type":"C","id":"filter","p":"middle","n":"0","value":1e-5,"initialVoltage":0});
    rc["experiment"]["maxStep"] = json!(1e-7);
    rc["experiment"]["endTime"] = json!(0.000103);
    fs::write(root.join(FILE), rc.to_string())?;
    let result = cli(root, &["run", FILE, "--out", "rc"], 0);
    assert_eq!(result["D"], 12);
    let frames = Recorder::read_verified(&root.join("rc"));
    assert_eq!(frames.last().unwrap()["time"], 0.000103);
    for frame in &frames {
        let t = frame["time"].as_f64().unwrap();
        let u = 12. * (1. - (-t / 1e-4).exp());
        measure(frame, r#"V["middle","0"]"#, u);
        measure(frame, r#"I["filter"]"#, (12. - u) / 10.);
    }
    Ok(())
}

fn session(root: &Path, name: &str) -> Result<RunSession> {
    fs::create_dir(root.join(name))?;
    RunSession::new(
        Path::new(env!("CARGO_BIN_EXE_ddea_worker")),
        name,
        &root.join(name),
        Duration::from_secs(10),
        2,
    )
}

#[test]
fn q14_worker_rechecks_frozen_plan_pause_resume_and_cancel() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(root.join(FILE), divider().to_string())?;
    let (_, snapshot) = prepare_entry(root.join(FILE))?;
    let info = circuit_worker(&snapshot)?;
    let payload = json!({"format":ddea_cli::CIRCUIT_START,"snapshot":snapshot,
        "projectRoot":root,"planDigest":info["planDigest"]});
    for (i, key, changed) in [
        (0, "planDigest", json!("altered")),
        (1, "authorization", json!("native")),
        (2, "snapshot", {
            let mut stale = snapshot.clone();
            stale["model"]["components"][0]["value"] = json!(999);
            stale
        }),
    ] {
        let mut altered = payload.clone();
        altered[key] = changed;
        let mut run = session(root, &format!("invalid{i}"))?;
        run.start(&altered)?;
        assert_eq!(run.result().status, "failed");
        assert_eq!(run.result().last_seen, 0);
    }
    let mut run = session(root, "live")?;
    run.start(&payload)?;
    assert!(run.result().status.is_empty(), "{:?}", run.result());
    run.step()?;
    run.pause()?;
    assert_eq!(run.result().durable, 1);
    let mut trace = CircuitTrace::new(&snapshot, run.started())?;
    trace.observe(&Recorder::read_verified(&root.join("live"))[0])?;
    let mut next = divider();
    next["components"][2]["value"] = json!(1000);
    fs::write(root.join(FILE), next.to_string())?;
    run.resume()?;
    for _ in 1..4 {
        run.step()?;
    }
    assert_eq!(run.finish()?.status, "completed");
    for frame in Recorder::verified_frames(&root.join("live")) {
        measure(&frame, r#"V["middle","0"]"#, 8.);
    }
    let mut cancelled = session(root, "cancel")?;
    cancelled.start(&payload)?;
    cancelled.step()?;
    cancelled.pause()?;
    assert_eq!(cancelled.cancel()?.status, "cancelled");
    assert_eq!(cancelled.result().durable, 1);
    Ok(())
}

#[test]
fn q14_inconsistent_catalog_and_truncated_tail_never_replay() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut input = divider();
    input["experiment"]["endTime"] = json!(0.00065);
    fs::write(root.join(FILE), input.to_string())?;
    cli(root, &["run", FILE, "--out", "run"], 0);
    let path = root.join("run/manifest.json");
    let manifest = read_json(&path)?;
    let mut other = manifest.clone();
    other["worker"]["channels"][0]["side"] = json!("left");
    fs::write(&path, other.to_string())?;
    let invalid = cli(root, &["replay", "run", "--out", "bad"], 3);
    assert_eq!(invalid["diagnostics"][0]["code"], "record.invalid");
    fs::write(&path, manifest.to_string())?;
    fs::write(root.join("run/waves/2.json"), "{")?;
    let truncated = cli(root, &["replay", "run", "--out", "bad"], 3);
    assert_eq!(truncated["diagnostics"][0]["code"], "record.incomplete");
    let recovered = cli(root, &["recover", "run"], 0);
    assert_eq!(recovered["D"], 64);
    assert_eq!(recovered["resumable"], false);
    assert!(!root.join("bad").exists());
    Ok(())
}

#[test]
fn q04_and_q13_block_before_output_or_execution() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for (key, value, code, status) in [
        ("type", json!("CBlock"), "trust.denied", 5),
        ("dll", json!("native.dll"), "trust.denied", 5),
        ("p", json!(""), "circuit.open_terminal", 2),
        ("value", json!(0), "circuit.parameter", 2),
    ] {
        let mut input = divider();
        input["components"][1][key] = value;
        fs::write(root.join(FILE), input.to_string())?;
        for args in [
            &["compile", FILE, "--target", "L1", "--explain"][..],
            &["run", FILE, "--out", "rejected"],
        ] {
            let failure = cli(root, args, status);
            assert_eq!(failure["diagnostics"][0]["code"], code);
            assert_eq!(failure["diagnostics"][0]["objectId"], "upper");
            assert!(failure["diagnostics"][0]["suggestion"].is_string());
            assert_eq!(
                failure["stage"],
                if status == 5 {
                    "authorization"
                } else {
                    "compile"
                }
            );
            assert_eq!(
                failure["diagnostics"][0]["pointer"],
                format!("/components/1/{key}")
            );
        }
        assert!(!root.join("rejected").exists());
    }
    Ok(())
}

// 只用于测试等价电路的黑盒对照。旧文件在所有正式入口均应拒绝，不能由 CLI 自动改写。
fn wired_buck(original: &Value, mode: &str) -> Value {
    let mut doc = original.clone();
    for field in ["probes", "instances", "connections"] {
        doc.as_object_mut().unwrap().remove(field);
    }
    doc["ports"] = json!([]);
    let old = &original["experiment"];
    let source = if let Some(step) = old.get("step") {
        json!({"type":"Step","id":"profile","stepTime":step["time"],"initialValue":12.,"finalValue":step["value"]})
    } else {
        old["signals"][0].clone()
    };
    let mut controls = vec![json!({"type":"Source","id":"profile","source":source,"unit":"Ω"})];
    match mode {
        "pi"=>controls.extend([
            json!({"type":"Constant","id":"ref","value":12.,"unit":"V"}),
            json!({"type":"ADC","id":"adc","period":1e-5,"window":0.,"latency":0.,"inputs":[r#"V["out","0"]"#],"unit":"V"}),
            json!({"type":"Sum","id":"error","period":1e-5,"weights":[1.,-1.],"inputs":["ref","adc"],"unit":"V"}),
            json!({"type":"PI","id":"ctrl","period":1e-5,"inputs":["error"],"kp":0.01,"ki":10.,"bias":0.5,"min":0.05,"max":0.95,"unit":"1"}),
            json!({"type":"ISR","id":"cmd","period":1e-5,"latency":0.,"inputs":["ctrl"],"unit":"1"})
        ]),
        "fixed"=>controls.push(json!({"type":"Constant","id":"cmd","value":old["fixedDuty"],"unit":"1"})),
        "ramp"=>controls.push(json!({"type":"Source","id":"cmd","period":1e-5,"source":old["dutySource"],"unit":"1"})),
        _=>unreachable!()
    }
    doc["components"][1]
        .as_object_mut()
        .unwrap()
        .remove("drive");
    doc["components"][1]["gate"] = json!("g");
    doc["components"][5] =
        json!({"type":"VariableResistor","id":"load","p":"out","n":"0","signalControl":"profile"});
    doc["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"Voltage","id":"duty","p":"g","n":"sw","value":15.,"pwmDrive":"duty"}));
    doc["experiment"] = json!({"wiringVersion":2,"workload":{"kind":"circuit-l1"},"toolchain":"DDEAsim","seed":1,
        "endTime":old["endTime"],"samplePeriod":1e-5,"maxStep":1e-7,"controls":controls,
        "drives":[{"id":"duty","frequency":100000,"control":"cmd","tickPeriod":1e-7}]});
    doc
}

#[test]
fn q01_q10_rejects_legacy_and_both_wired_entries_bind_the_new_branch() -> Result<()> {
    const CIRCUIT: &str = "buck_circuit_entry.ddec";
    const CONTROL: &str = "buck_control_entry.ddea";
    const BUCK: &str = "buck_coupled.ddec";
    const CARD: &str = "buck-model.json";
    const PI: &str = "buck_pi.ddea";
    const WIRED_PI: &str = "buck_pi.ddec";
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/app/fixtures/a3/v06_buck_coupled");
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for name in [CIRCUIT, CONTROL, BUCK, CARD, PI] {
        fs::copy(source.join(name), root.join(name))?;
    }
    let mut buck = read_json(root.join(BUCK))?;
    buck["components"].as_array_mut().unwrap().extend([
        json!({"id":"Rf","type":"R","p":"out","n":"node_1","value":10}),
        json!({"id":"C_11","type":"C","p":"node_1","n":"0","value":1e-5,"initialVoltage":0}),
    ]);
    // 用四拍核对协议、初值、通道和事件，完整 20 ms 数值对照由求解器夹具验证。
    buck["experiment"]["endTime"] = json!(4e-5);
    buck["experiment"]["step"]["time"] = json!(2e-5);
    fs::write(root.join(BUCK), buck.to_string())?;
    let old = cli(
        root,
        &["compile", CONTROL, "--target", "L1", "--explain"],
        2,
    );
    assert_eq!(old["diagnostics"][0]["code"], "circuit.wiring_version");
    assert_eq!(read_json(root.join(BUCK))?, buck);
    let denied = cli(root, &["run", CIRCUIT, "--out", "legacy"], 2);
    assert_eq!(denied["diagnostics"][0]["code"], "circuit.wiring_version");
    assert!(!root.join("legacy").exists());
    assert_eq!(fs::read(source.join(PI))?, fs::read(root.join(PI))?);
    // 以可见的子电路端口传递采样电压和占空比，参考电压取自子图内真实的电气端子。
    let mut buck = wired_buck(&buck, "pi");
    let mut child_controls = buck["experiment"]["controls"]
        .as_array_mut()
        .unwrap()
        .split_off(2);
    child_controls[0]["inputs"] = json!([r#"B["self","vout"]"#]);
    child_controls[1]["inputs"] = json!([r#"V["ref","0"]"#, "adc"]);
    let template = json!({"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit","projectId":"buck-pi",
        "clocks":[{"clockId":"sample","period":1e-5}],"ports":read_json(root.join(PI))?["ports"],
        "components":[{"type":"Voltage","id":"reference","p":"ref","n":"0","value":12.},{"type":"Ground","id":"gnd"}],
        "experiment":{"wiringVersion":2,"workload":{"kind":"circuit-l1"},"controls":child_controls,
        "signalBindings":[{"instanceId":"self","portId":"duty","source":r#"Y["cmd"]"#,"unit":"1"}]}});
    buck["experiment"]["controls"][1] = json!({"id":"cmd","type":"ZOH","inputs":[r#"B["ctrl_pi","duty"]"#],"period":1e-5,"unit":"1"});
    buck["experiment"]["signalBindings"] =
        json!([{"instanceId":"ctrl_pi","portId":"vout","source":r#"V["out","0"]"#,"unit":"V"}]);
    buck["instances"] = json!([{"instanceId":"ctrl_pi","relativePath":WIRED_PI,"targetProjectId":"buck-pi","interfaceVersion":"1.0","fidelity":"L1"}]);
    fs::write(root.join(WIRED_PI), template.to_string())?;
    fs::write(root.join(BUCK), buck.to_string())?;
    let preview = compile(root, CONTROL);
    assert_ne!(preview["migrationPreview"], true);
    assert_eq!(read_json(root.join(BUCK))?, buck);
    let mut previous = None;
    for (entry, output) in [(CIRCUIT, "circuit"), (CONTROL, "control")] {
        let plan = compile(root, entry);
        assert_eq!(plan["planDigest"], preview["planDigest"]);
        let result = cli(root, &["run", entry, "--out", output], 0);
        assert_eq!(result["planDigest"], plan["planDigest"]);
        let frames = Recorder::read_verified(&root.join(output));
        measure(&frames[0], r#"I["Rf"]"#, 1.2);
        measure(&frames[0], r#"V["node_1","0"]"#, 0.);
        assert!(frames[1]["values"][r#"V["node_1","0"]"#].as_f64().unwrap() > 0.);
        assert!(frames.iter().any(|frame| {
            frame["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["source"] == "pwm.load")
        }));
        if let Some(first) = previous {
            assert_eq!(first, frames);
        }
        previous = Some(frames);
    }
    assert_eq!(read_json(root.join(WIRED_PI))?, template);
    assert_eq!(fs::read(source.join(PI))?, fs::read(root.join(PI))?);
    // 修改下一版子模板不能改变冻结运行，改动外部模型卡必须拒绝。
    let mut pi = read_json(root.join(WIRED_PI))?;
    pi["components"][0]["type"] = json!("CBlock");
    fs::write(root.join(WIRED_PI), pi.to_string())?;
    let blocked = cli(root, &["run", CONTROL, "--out", "blocked"], 5);
    assert_eq!(blocked["diagnostics"][0]["code"], "trust.denied");
    assert!(
        blocked["diagnostics"][0]["pointer"]
            .as_str()
            .unwrap()
            .starts_with("/templates/buck_pi.ddec/")
    );
    assert!(!root.join("blocked").exists());
    let replay = cli(root, &["replay", "control", "--out", "replayed"], 0);
    assert_eq!(replay["match"], true);
    fs::write(root.join(CARD), "{}")?;
    cli(root, &["replay", "control", "--out", "stale"], 3);
    assert!(!root.join("stale").exists());
    Ok(())
}

#[test]
fn q07_bridge_and_q12_control_clock_do_not_need_a_converter_template() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut bridge = divider();
    bridge["components"] = json!([
        {"type":"Voltage","id":"supply","p":"input","n":"0","value":10},
        {"type":"R","id":"a","p":"input","n":"left","value":1000},
        {"type":"R","id":"b","p":"left","n":"0","value":2000},
        {"type":"R","id":"c","p":"input","n":"right","value":1000},
        {"type":"R","id":"d","p":"right","n":"0","value":1000},
        {"type":"R","id":"e","p":"left","n":"right","value":500}
    ]);
    bridge["experiment"]["observations"]["pairs"] = json!([{"p":"left","n":"right"}]);
    bridge["experiment"]["controls"] = json!([
        {"id":"one","type":"Constant","value":1},
        {"id":"scale","type":"Gain","gain":0.5,"inputs":["one"]}
    ]);
    fs::write(root.join(FILE), bridge.to_string())?;
    cli(root, &["run", FILE, "--out", "bridge"], 0);
    for frame in Recorder::verified_frames(&root.join("bridge")) {
        measure(&frame, r#"V["left","0"]"#, 6.);
        measure(&frame, r#"V["right","0"]"#, 5.5);
        measure(&frame, r#"V["left","right"]"#, 0.5);
        measure(&frame, r#"I["e"]"#, 0.001);
        measure(&frame, r#"Y["scale"]"#, 0.5);
    }
    Ok(())
}

#[test]
fn q03_q13_shared_rc_template_has_independent_nodes_and_frozen_overrides() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut project = divider();
    project["components"] = json!([{"type":"Voltage","id":"supply","p":"bus","n":"0","value":1}]);
    project["experiment"] = json!({"wiringVersion":2,"workload":{"kind":"circuit-l1"},"samplePeriod":0.0001,
        "maxStep":0.000002,"endTime":0.002});
    let port = |id: &str| {
        json!({"portId":id,"name":id,"direction":"inout","kind":"physical",
        "width":1,"unit":"V","dtype":"double","clockId":"sample"})
    };
    let filter = json!({
        "schemaVersion":"1.0","interfaceVersion":"1.0","projectId":"filter","kind":"circuit",
        "experiment":{"wiringVersion":2,"workload":{"kind":"circuit-l1"}},
        "clocks":[{"clockId":"sample","period":0.0001}],
        "ports":[port("line"),port("ref")],
        "parameters":[{"parameterId":"ohms","default":1000,"min":1,"max":10000,"unit":"ohm","visible":true,"structural":false}],
        "netBindings":[{"instanceId":"self","portId":"line","node":"src"},
            {"instanceId":"self","portId":"ref","node":"0"}],
        "components":[{"id":"R","type":"R","p":"src","n":"tap","parameter":"ohms"},
            {"id":"C","type":"C","p":"tap","n":"0","value":1e-6,"initialVoltage":0}]
    });
    let instance = |name: &str, r: u32| {
        json!({"instanceId":name,"targetProjectId":"filter",
        "relativePath":"filter.ddec","interfaceVersion":"1.0","overrides":{"ohms":r},"fidelity":"L1"})
    };
    project["instances"] = json!([instance("left", 1000), instance("right", 2000)]);
    project["netBindings"] = json!([
        {"instanceId":"left","portId":"line","node":"bus"},
        {"instanceId":"left","portId":"ref","node":"0"},
        {"instanceId":"right","portId":"line","node":"bus"},
        {"instanceId":"right","portId":"ref","node":"0"}
    ]);
    fs::write(root.join("filter.ddec"), filter.to_string())?;
    fs::write(root.join(FILE), project.to_string())?;
    assert_eq!(
        ddea_project::prepare_tree_entry(root.join(FILE))?,
        prepare_entry(root.join(FILE))?
    );
    let result = cli(root, &["run", FILE, "--out", "network"], 0);
    assert_eq!(result["D"], 21);
    let frames = Recorder::read_verified(&root.join("network"));
    for frame in &frames {
        let t = frame["time"].as_f64().unwrap();
        measure(frame, r#"V["left/tap","0"]"#, 1. - (-t / 0.001).exp());
        measure(frame, r#"V["right/tap","0"]"#, 1. - (-t / 0.002).exp());
    }
    assert_eq!(read_json(root.join("filter.ddec"))?, filter);
    let mut gap = filter.clone();
    gap["view"]["openNets"] = json!(["tap"]);
    fs::write(root.join("filter.ddec"), gap.to_string())?;
    assert!(ddea_project::prepare_tree_entry(root.join(FILE)).is_err());
    let refusal = cli(root, &["run", FILE, "--out", "unfinished"], 2);
    assert_eq!(refusal["diagnostics"][0]["code"], "circuit.open_terminal");
    assert!(!root.join("unfinished").exists());
    fs::write(root.join("filter.ddec"), filter.to_string())?;
    project["instances"][0]["overrides"]["ohms"] = json!(1000000);
    fs::write(root.join(FILE), project.to_string())?;
    cli(root, &["run", FILE, "--out", "invalid"], 2);
    assert!(!root.join("invalid").exists());
    let replay = cli(root, &["replay", "network", "--out", "again"], 0);
    assert_eq!(replay["match"], true);
    Ok(())
}

#[test]
fn q15_wired_pi_pwm_input_series_and_variable_load_match_reference() -> Result<()> {
    const BUCK: &str = "buck_coupled.ddec";
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/app/fixtures/a3/v06_buck_coupled");
    for mode in ["pi", "fixed", "ramp"] {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        for name in ["buck_pi.ddea", "buck-model.json"] {
            fs::copy(source.join(name), root.join(name))?;
        }
        let mut legacy = read_json(source.join(BUCK))?;
        legacy["components"][1]["p"] = json!("link");
        legacy["components"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"R","id":"line","p":"in","n":"link","value":0.2}));
        legacy["components"][5] = json!({"type":"VariableResistor","id":"load","p":"out","n":"0","resistanceSource":"profile"});
        let exp = &mut legacy["experiment"];
        exp.as_object_mut().unwrap().remove("step");
        exp["signals"] = json!([{"type":"Step","id":"profile","stepTime":3.7e-6,"initialValue":12,"finalValue":6}]);
        exp["endTime"] = json!(2.1e-5);
        match mode {
            "fixed" => exp["fixedDuty"] = json!(0.4),
            "ramp" => {
                exp["dutySource"] =
                    json!({"id":"cmd","type":"Ramp","initialValue":0.2,"startTime":0,"slope":10000})
            }
            _ => {}
        }
        fs::write(root.join(BUCK), legacy.to_string())?;
        let before = cli(root, &["run", BUCK, "--out", "before"], 2);
        assert_eq!(before["diagnostics"][0]["code"], "circuit.wiring_version");
        assert!(!root.join("before").exists());
        // 旧同步 PI 仅作为测试内部的独立数值基准，真实 CLI 必须执行新版信号图并接受重放检查。
        let mut reference = legacy.clone();
        reference["experiment"]["workload"]["kind"] = json!("circuit-l1");
        reference["experiment"]["maxStep"] = json!(1e-7);
        let (base, snapshot) = prepare_input(&Project {
            source: root.join(BUCK),
            document: reference,
        })?;
        let (mut oracle, plan) = ddea_compiler::CircuitRun::start(&snapshot, &base)?;
        let copy = wired_buck(&legacy, mode);
        fs::write(root.join(FILE), copy.to_string())?;
        let preview = compile(root, FILE);
        let after = cli(root, &["run", FILE, "--out", "after"], 0);
        assert_eq!(after["digest"], preview["digest"]);
        assert_eq!(after["planDigest"], preview["planDigest"]);
        assert_eq!(read_json(root.join(BUCK))?, legacy);
        let new = Recorder::read_verified(&root.join("after"));
        assert_eq!(plan["samples"], 4);
        assert_eq!(new.len(), 4);
        for b in &new {
            let a = oracle.step()?;
            assert!((a["time"].as_f64().unwrap() - b["time"].as_f64().unwrap()).abs() < 1e-15);
            for channel in [
                r#"V["out","0"]"#,
                r#"I["L1"]"#,
                r#"Y["duty"]"#,
                r#"G["duty"]"#,
            ] {
                let position = plan["channels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .position(|c| c["id"] == channel)
                    .unwrap();
                measure(b, channel, a["values"][position].as_f64().unwrap());
            }
            for event in a["events"].as_array().unwrap() {
                let source = event["source"].as_str().unwrap();
                let time = event["eventTime"].as_f64().unwrap();
                assert!(
                    b["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|e| e["source"] == source
                            && (e["eventTime"].as_f64().unwrap() - time).abs() < 1e-15),
                    "{mode} {source} {time}"
                );
            }
        }
        // 第二次真实执行验证冻结后的源定义、数值和事件均可稳定重现。
        let repeated = cli(root, &["run", FILE, "--out", "repeat"], 0);
        assert_eq!(repeated["digest"], after["digest"]);
        assert_eq!(Recorder::read_verified(&root.join("repeat")), new);
        for name in ["repeat", "after"] {
            let reply = cli(
                root,
                &["replay", name, "--out", &format!("{name}-replay")],
                0,
            );
            assert_eq!(reply["match"], true);
        }
    }
    Ok(())
}
