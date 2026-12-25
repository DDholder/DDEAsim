//! 通用 L1 黑盒回归，必须使用真实的 CLI、隔离工作进程和 P2 记录器。
use anyhow::Result;
use ddea_project::{prepare_entry, read_json};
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
        "experiment":{"workload":{"kind":"circuit-l1"},"samplePeriod":0.00001,"endTime":0.000025,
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
fn engineering_losses_balance_and_replay_from_frozen_channels() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut input = divider();
    input["components"] = json!([
        {"type":"Voltage","id":"source","p":"bus","n":"0","value":14,
            "modelLevel":"engineering","internalResistance":0.25},
        {"type":"IGBT","id":"Q","p":"bus","n":"sw","drive":"gate",
            "modelLevel":"engineering","saturationVoltage":1.5,"onResistance":0.25},
        {"type":"L","id":"L1","p":"sw","n":"middle","value":1e-3,"initialCurrent":2,
            "modelLevel":"engineering","dcr":0.25},
        {"type":"R","id":"wire","p":"middle","n":"out","value":0.5,"powerRole":"loss"},
        {"type":"R","id":"load","p":"out","n":"0","value":5,"powerRole":"load"}
    ]);
    input["experiment"]["drives"] = json!([{"id":"gate","frequency":10000,"duty":0.5}]);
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
        for (role, id, watts) in [
            ("input", "source", 28.),
            ("loss", "source", 1.),
            ("loss", "Q", 4.),
            ("loss", "L1", 1.),
            ("loss", "wire", 2.),
            ("load", "load", 20.),
        ] {
            let key = json!([role, id]);
            let p = format!("P{key}");
            let e = format!("E{key}");
            assert_eq!(frame["units"][&p], "W");
            assert_eq!(frame["units"][&e], "J");
            measure(frame, &p, watts);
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
    input["experiment"]["powerAnalysis"] = json!(true);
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
    input["experiment"] = json!({"workload":{"kind":"circuit-l1"},"endTime":0.001,
        "samplePeriod":0.0001,"maxStep":0.000002});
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
        measure(frame, r#"P["loss","filter"]"#, i * i + v * v);
        let joules = (72. * x - 12. * i + 18. * (1. - (-2. * x).exp())) * 1e-3;
        let loss = frame["values"][r#"E["loss","filter"]"#].as_f64().unwrap();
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
        "drive":"gate","modelLevel":"engineering","saturationVoltage":1.5,"onResistance":0.25});
    input["components"][2]["value"] = json!(5);
    input["experiment"]["drives"] = json!([{"id":"gate","frequency":100000,"duty":0.4}]);
    fs::write(root.join(FILE), input.to_string())?;
    cli(root, &["run", FILE, "--out", "pwm"], 0);
    let frames = Recorder::read_verified(&root.join("pwm"));
    assert_eq!(frames.len(), 4);
    // 10 µs 采样点始终落在导通沿，实际每周期只有 4 µs 导通。
    for (j, frame) in frames.iter().enumerate() {
        measure(frame, r#"P["loss","Q"]"#, if j < 3 { 4. } else { 0. });
        let energy = frame["values"][r#"E["loss","Q"]"#].as_f64().unwrap();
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
    project["experiment"]["workload"] = json!({"kind":"circuit-l1"});
    project["experiment"]["samplePeriod"] = json!(1e-6);
    project["experiment"]["drives"] = json!([
        {"id":"hi","frequency":100000,"duty":0.4},
        {"id":"lo","frequency":100000,"duty":0.4,"inverted":true}
    ]);
    for (name, fault) in [("synchronous", false), ("protected", true)] {
        if fault {
            project["components"][3]["type"] = json!("MOSFET");
            project["experiment"]["faults"] = json!([{"time":4e-6,"drive":"lo","active":true}]);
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
        assert_eq!(events.iter().any(|e| e["source"] == "fault.lo"), fault);
        assert_eq!(events.iter().any(|e| e["source"] == "gate.lo"), !fault);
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

#[test]
fn q01_q10_v06_preview_is_read_only_and_both_entries_bind_the_new_branch() -> Result<()> {
    const CIRCUIT: &str = "buck_circuit_entry.ddec";
    const CONTROL: &str = "buck_control_entry.ddea";
    const BUCK: &str = "buck_coupled.ddec";
    const CARD: &str = "buck-model.json";
    const PI: &str = "buck_pi.ddea";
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
    let preview = compile(root, CONTROL);
    assert_eq!(preview["migrationPreview"], true);
    assert_ne!(preview["digest"], preview["originalDigest"]);
    assert_eq!(read_json(root.join(BUCK))?, buck);
    let denied = cli(root, &["run", CIRCUIT, "--out", "legacy"], 5);
    assert_eq!(denied["diagnostics"][0]["code"], "trust.denied");
    assert!(!root.join("legacy").exists());
    buck["experiment"]["workload"]["kind"] = json!("circuit-l1");
    fs::write(root.join(BUCK), buck.to_string())?;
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
    assert_eq!(fs::read(source.join(PI))?, fs::read(root.join(PI))?);
    // 修改下一版子模板不能改变冻结运行，改动外部模型卡必须拒绝。
    let mut pi = read_json(root.join(PI))?;
    pi["components"][0]["type"] = json!("CBlock");
    fs::write(root.join(PI), pi.to_string())?;
    let blocked = cli(root, &["run", CONTROL, "--out", "blocked"], 5);
    assert_eq!(blocked["diagnostics"][0]["code"], "trust.denied");
    assert!(
        blocked["diagnostics"][0]["pointer"]
            .as_str()
            .unwrap()
            .starts_with("/templates/buck_pi.ddea/")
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
    project["experiment"] = json!({"workload":{"kind":"circuit-l1"},"samplePeriod":0.0001,
        "maxStep":0.000002,"endTime":0.002});
    let port = |id: &str| {
        json!({"portId":id,"name":id,"direction":"inout","kind":"physical",
        "width":1,"unit":"V","dtype":"double","clockId":"sample"})
    };
    let filter = json!({
        "schemaVersion":"1.0","interfaceVersion":"1.0","projectId":"filter","kind":"circuit",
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
fn q15_migrated_v06_keeps_pi_pwm_input_series_and_variable_load() -> Result<()> {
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
        let before = cli(root, &["run", BUCK, "--out", "before"], 0);
        let preview = compile(root, BUCK);
        assert_eq!(before["digest"], preview["originalDigest"]);
        let mut copy = legacy.clone();
        copy["experiment"]["workload"]["kind"] = json!("circuit-l1");
        fs::write(root.join(FILE), copy.to_string())?;
        let after = cli(root, &["run", FILE, "--out", "after"], 0);
        assert_eq!(after["digest"], preview["digest"]);
        assert_eq!(read_json(root.join(BUCK))?, legacy);
        let old = Recorder::read_verified(&root.join("before"));
        let new = Recorder::read_verified(&root.join("after"));
        assert_eq!(old.len(), 4);
        assert_eq!(old.len(), new.len());
        for (a, b) in old.iter().zip(&new) {
            assert!((a["time"].as_f64().unwrap() - b["time"].as_f64().unwrap()).abs() < 1e-15);
            for (key, channel) in [
                ("vout", r#"V["out","0"]"#),
                ("iL", r#"I["L1"]"#),
                ("duty", r#"Y["duty"]"#),
                ("gate", r#"G["duty"]"#),
            ] {
                measure(b, channel, a["values"][key].as_f64().unwrap());
            }
            for event in a["events"].as_array().unwrap() {
                let source = event["source"].as_str().unwrap();
                let source = if source == "gate" {
                    "gate.duty"
                } else {
                    source
                };
                let time = event["tick"].as_f64().unwrap() * 1e-7;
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
        for name in ["before", "after"] {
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
