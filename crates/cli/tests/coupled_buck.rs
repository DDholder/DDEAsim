//! The A3 aliases must execute the same frozen circuit and controller, not a
//! standalone G1 fallback. Exercise the real host, worker and record reader.
use anyhow::Result;
use ddea_project::read_json;
use ddea_record::Recorder;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const CIRCUIT: &str = "buck_circuit_entry.ddec";
const CONTROL: &str = "buck_control_entry.ddea";
const ROOT: &str = "buck_coupled.ddec";
const PI: &str = "buck_pi.ddea";
const CARD: &str = "buck-model.json";

fn fixture() -> Result<tempfile::TempDir> {
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/app/fixtures/a3/v06_buck_coupled");
    let tmp = tempfile::tempdir()?;
    for name in [CIRCUIT, CONTROL, ROOT, PI, CARD] {
        fs::copy(source.join(name), tmp.path().join(name))?;
    }
    Ok(tmp)
}

fn cli(dir: &Path, args: &[&str], status: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_ddea"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(status), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn with_signal(mut root: Value) -> Value {
    root["experiment"].as_object_mut().unwrap().remove("step");
    root["experiment"]["endTime"] = json!(2e-5);
    root["experiment"]["signals"] = json!([
        {"id":"Step_1","type":"Step","stepTime":3.7e-6,"initialValue":12,"finalValue":6}
    ]);
    root["components"][5] = json!({"id":"load","type":"VariableResistor","p":"out","n":"0","resistanceSource":"Step_1"});
    root
}

#[test]
fn voltage_observations_replay_verified_samples_without_edit_view() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let root = with_signal(read_json(dir.join(ROOT))?);
    fs::write(dir.join(ROOT), root.to_string())?;
    let (base, snapshot) = ddea_project::prepare_entry(dir.join(CIRCUIT))?;
    let request = json!({"version":1,"pairs":[{"p":"sw","n":"out"}]});
    let plan = ddea_project::VoltageObservations::parse(&request, &snapshot["model"])?;
    let (mut run, mut info) = ddea_g1::BuckRun::start(&snapshot, &base)?;
    run.set_voltage_observations(plan)?;
    info["voltageObservations"] = request;
    let out = dir.join("measured");
    fs::create_dir_all(out.join("snapshot"))?;
    fs::write(out.join("snapshot/input.json"), snapshot.to_string())?;
    let mut recorder = Recorder::new(&out, 64, 4)?;
    for _ in 0..3 {
        recorder.push(run.step()?)?;
    }
    recorder.flush()?;
    let mut manifest = ddea_record::publish_record(
        &out,
        "measured",
        base.to_str().unwrap(),
        &snapshot,
        &ddea_record::RunResult {
            status: "completed".into(),
            last_seen: 3,
            durable: 3,
            final_commit_known: true,
            complete: true,
            ..Default::default()
        },
        &info,
        &["accepted".into(), "completed".into()],
    )?;
    let copy = cli(dir, &["replay", "measured", "--out", "copy"], 0);
    assert_eq!(copy["match"], true);
    assert_eq!(
        Recorder::read_verified(&dir.join("copy")),
        Recorder::read_verified(&out)
    );
    manifest["worker"]["voltageObservations"]["pairs"][0]["p"] = json!("in");
    assert!(ddea_record::verify_record(&out, &manifest, &snapshot).is_err());
    manifest["worker"]["voltageObservations"]["pairs"][0]["p"] = json!("unknown");
    assert!(ddea_record::verify_record(&out, &manifest, &snapshot).is_err());
    Ok(())
}

#[test]
fn explicit_load_is_preserved_and_matches_the_legacy_trajectory() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut old = read_json(dir.join(ROOT))?;
    old["experiment"]["endTime"] = json!(2e-5);
    old["experiment"]["step"]["time"] = json!(3.7e-6);
    fs::write(dir.join(ROOT), old.to_string())?;
    cli(dir, &["run", CIRCUIT, "--out", "legacy"], 0);
    let mut root = with_signal(old);
    fs::write(dir.join(ROOT), root.to_string())?;
    let (_, tree) = ddea_project::prepare_tree_entry(dir.join(CIRCUIT))?;
    let (_, frozen) = ddea_project::prepare_entry(dir.join(CONTROL))?;
    assert_eq!(tree, frozen);
    ddea_record::authorize_builtin(&frozen)?;
    let run = cli(dir, &["run", CONTROL, "--out", "explicit"], 0);
    let stored = read_json(dir.join("explicit/snapshot/input.json"))?;
    assert_eq!(stored["digest"], run["digest"]);
    assert_eq!(stored["model"]["experiment"], root["experiment"]);
    assert_eq!(stored["model"]["components"], root["components"]);
    let frames = Recorder::read_verified(&dir.join("explicit"));
    assert_eq!(frames.len(), 3);
    assert!(frames == Recorder::read_verified(&dir.join("legacy")));
    assert_eq!(
        frames[1]["events"][0],
        json!({"source":"load","tick":37,"left":12.,"right":6.})
    );
    root["experiment"]["signals"][0] = json!({"id":"Step_1","type":"Constant","value":12});
    fs::write(dir.join(ROOT), root.to_string())?;
    let fixed = cli(dir, &["run", CIRCUIT, "--out", "constant"], 0);
    assert_ne!(run["digest"], fixed["digest"]);
    let constant = Recorder::read_verified(&dir.join("constant"));
    assert_eq!(constant[1]["trace"][36], frames[1]["trace"][36]);
    assert_ne!(constant[1]["trace"][37][1], frames[1]["trace"][37][1]);
    for name in ["explicit", "legacy"] {
        let copy = format!("{name}-copy");
        assert_eq!(
            cli(dir, &["replay", name, "--out", &copy], 0)["match"],
            true
        );
    }
    Ok(())
}

#[test]
fn dynamic_load_ramp_shares_pwm_source_and_replays_without_tick_events() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = with_signal(read_json(dir.join(ROOT))?);
    let ramp = json!({"id":"Ramp_1","type":"Ramp","initialValue":0.25,"startTime":0,"slope":50000});
    root["experiment"]["signals"][0] = ramp.clone();
    root["experiment"]["dutySource"] = ramp.clone();
    root["components"][5]["resistanceSource"] = json!("Ramp_1");
    fs::write(dir.join(ROOT), root.to_string())?;
    let run = cli(dir, &["run", CONTROL, "--out", "dynamic"], 0);
    let frames = Recorder::read_verified(&dir.join("dynamic"));
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0]["values"]["active"], 25);
    assert_eq!(frames[1]["values"]["active"], 75);
    for frame in &frames {
        assert_eq!(frame["values"]["calls"], 0);
        assert!(
            frame["events"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| matches!(e["source"].as_str(), Some("pwm.load" | "gate")))
        );
    }
    let frozen = read_json(dir.join("dynamic/snapshot/input.json"))?;
    let stage = ddea_project::BuckPlant::from_model(&frozen["model"])?;
    assert_eq!(stage.loads[0].initial, 0.25);
    assert!(stage.loads[0].step.is_none());
    assert_eq!(stage.dynamic_loads["load"].ohms_at(200)?, 1.25);
    let denied =
        ddea_runtime::window::extract(&dir.join("dynamic"), &json!({"startTick":0,"endTick":150}))
            .unwrap_err();
    assert!(denied.to_string().contains("逐刻度变化的可变电阻"));

    // 同名分支不可有不同参数。换成独立常量后，门极不变，但第二个 100 ns 区间已受调阻影响。
    root["experiment"]["signals"][0]["slope"] = json!(49999);
    fs::write(dir.join(ROOT), root.to_string())?;
    assert_eq!(
        cli(dir, &["validate", ROOT], 2)["diagnostics"][0]["pointer"],
        "/experiment/dutySource"
    );
    root["experiment"]["signals"][0] = json!({"id":"R_const","type":"Constant","value":0.25});
    root["components"][5]["resistanceSource"] = json!("R_const");
    fs::write(dir.join(ROOT), root.to_string())?;
    let fixed = cli(dir, &["run", CIRCUIT, "--out", "fixed"], 0);
    assert_ne!(run["digest"], fixed["digest"]);
    let fixed = Recorder::read_verified(&dir.join("fixed"));
    assert_eq!(frames[1]["trace"][0], fixed[1]["trace"][0]);
    assert_ne!(frames[1]["trace"][1][1], fixed[1]["trace"][1][1]);
    assert_eq!(
        cli(dir, &["replay", "dynamic", "--out", "copy"], 0)["match"],
        true
    );
    assert!(frames == Recorder::read_verified(&dir.join("copy")));
    Ok(())
}

#[test]
fn dynamic_load_periodic_sources_combine_with_a_discrete_step() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = with_signal(read_json(dir.join(ROOT))?);
    root["experiment"]["endTime"] = json!(4e-6);
    for kind in ["SineWave", "TriangleWave", "Sawtooth"] {
        let id = format!("r_{kind}");
        root["experiment"]["signals"].as_array_mut().unwrap().push(
            json!({"id":kind,"type":kind,"frequency":250000,"amplitude":2,"bias":12,"phase":0}),
        );
        root["components"].as_array_mut().unwrap().push(
            json!({"id":id,"type":"VariableResistor","p":"out","n":"0","resistanceSource":kind}),
        );
    }
    fs::write(dir.join(ROOT), root.to_string())?;
    let snapshot = ddea_project::prepare_project(dir.join(ROOT))?;
    let (_, stage) = ddea_kernel::buck_network_from_snapshot(&snapshot, dir)?;
    assert_eq!(stage.dynamic_loads.len(), 3);
    for (id, initial, next) in [
        ("r_SineWave", 12., 14.),
        ("r_TriangleWave", 10., 12.),
        ("r_Sawtooth", 10., 11.),
    ] {
        assert_eq!(
            stage.loads.iter().find(|l| l.id == id).unwrap().initial,
            initial
        );
        assert_eq!(stage.dynamic_loads[id].ohms_at(10)?, next);
    }
    let (mut run, _) = ddea_g1::BuckRun::start(&snapshot, dir)?;
    run.step()?;
    let last = run.step()?;
    assert_eq!(
        last["events"],
        json!([{"source":"load","tick":37,"left":12.,"right":6.}])
    );
    Ok(())
}

#[test]
fn dynamic_load_rejects_zero_initial_or_later_nonpositive_values() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = with_signal(read_json(dir.join(ROOT))?);
    root["experiment"]["signals"][0] = json!({"id":"Step_1","type":"Clock"});
    fs::write(dir.join(ROOT), root.to_string())?;
    let denied = cli(dir, &["validate", ROOT], 2);
    assert_eq!(denied["diagnostics"][0]["pointer"], "/experiment/signals/0");
    for signal in [
        json!({"id":"Step_1","type":"Ramp","initialValue":1,"startTime":0,"slope":-6000000}),
        json!({"id":"Step_1","type":"PulseGenerator","period":4e-7,"amplitude":10,"phaseDelay":0,"pulseWidth":50}),
    ] {
        root["experiment"]["signals"][0] = signal;
        fs::write(dir.join(ROOT), root.to_string())?;
        let snapshot = ddea_project::prepare_project(dir.join(ROOT))?;
        let (mut run, _) = ddea_g1::BuckRun::start(&snapshot, dir)?;
        run.step()?;
        let error = run.step().unwrap_err().to_string();
        assert!(
            error.contains("第 2 个 100 ns 刻度") && error.contains("有限正数"),
            "{error}"
        );
    }
    Ok(())
}

#[test]
fn buck_ports_follow_the_netlist_and_parallel_loads_change_together() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut single = read_json(dir.join(ROOT))?;
    let mut root = with_signal(single.clone());
    root["components"][0]["value"] = json!(28);
    root["components"][3]["value"] = json!(2e-4);
    root["components"][3]["initialCurrent"] = json!(0.75);
    root["components"][4]["value"] = json!(1e-4);
    root["components"][4]["initialVoltage"] = json!(10);
    root["experiment"]["signals"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"Constant_1","type":"Constant","value":24}));
    let parts = root["components"].as_array_mut().unwrap();
    parts.extend([
        parts[3].clone(),
        parts[4].clone(),
        parts[5].clone(),
        json!({"type":"VariableResistor","p":"0","n":"out","resistanceSource":"Constant_1"}),
        json!({"type":"R","p":"out","n":"0","value":24}),
    ]);
    for (index, part) in parts.iter_mut().enumerate() {
        part["id"] = json!(format!("part_{index}"));
        for pin in ["p", "n"] {
            if part[pin] != "0" {
                part[pin] = json!(format!("net_{}", part[pin].as_str().unwrap()));
            }
        }
    }
    parts.reverse();
    fs::write(dir.join(ROOT), root.to_string())?;
    let snapshot = ddea_project::prepare_project(dir.join(ROOT))?;
    let (net, stage) = ddea_kernel::buck_network_from_snapshot(&snapshot, dir)?;
    assert_eq!(net.linear.len(), 9);
    assert_eq!(stage.output, "net_out");
    assert_eq!(
        (stage.bus_v, stage.inductance_h, stage.capacitance_f),
        (28., 1e-4, 2e-4)
    );
    assert_eq!(stage.loads.len(), 4);
    let (mut run, _) = ddea_g1::BuckRun::start(&snapshot, dir)?;
    let start = run.step()?;
    assert_eq!(start["values"]["vout"], 10.);
    assert!((start["values"]["iL"].as_f64().unwrap() - 1.5).abs() < 1e-12);
    let frame = run.step()?;
    for id in ["part_5", "part_8"] {
        assert!(
            frame["events"]
                .as_array()
                .unwrap()
                .contains(&json!({"tick":37,"source":id,"left":12.,"right":6.}))
        );
    }
    // 与手工合并的 LC 和并联负载（初始 4 Ω，阶跃后 2.4 Ω）比较整段轨迹。
    single["components"][0]["value"] = json!(28);
    single["components"][3]["initialCurrent"] = json!(1.5);
    single["components"][4]["value"] = json!(2e-4);
    single["components"][4]["initialVoltage"] = json!(10);
    single["components"][5]["value"] = json!(4);
    single["experiment"]["step"] = json!({"component":"load","time":3.7e-6,"value":2.4});
    fs::write(dir.join(ROOT), single.to_string())?;
    let (mut equivalent, _) =
        ddea_g1::BuckRun::start(&ddea_project::prepare_project(dir.join(ROOT))?, dir)?;
    equivalent.step()?;
    let expected = equivalent.step()?;
    for (a, b) in frame["trace"]
        .as_array()
        .unwrap()
        .iter()
        .zip(expected["trace"].as_array().unwrap())
    {
        for j in [1, 2] {
            assert!((a[j].as_f64().unwrap() - b[j].as_f64().unwrap()).abs() < 1e-8);
        }
    }
    Ok(())
}

#[test]
fn input_series_drop_is_solved_and_replayed_for_switch_and_igbt() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let base = read_json(dir.join(ROOT))?;
    for (kind, fixed) in [("Switch", false), ("IGBT", true)] {
        let mut root = base.clone();
        root["experiment"]["endTime"] = json!(2e-5);
        if fixed {
            root = with_signal(root);
            root["components"][1]["type"] = json!(kind);
            root["experiment"]["fixedDuty"] = json!(0.4);
        }
        let solve = |doc: &Value| -> Result<Value> {
            fs::write(dir.join(ROOT), doc.to_string())?;
            let snapshot = ddea_project::prepare_project(dir.join(ROOT))?;
            let (mut run, _) = ddea_g1::BuckRun::start(&snapshot, dir)?;
            run.step()?;
            run.step()
        };
        let direct = solve(&root)?;
        let (source, switch) = if fixed {
            ("net_1", "in")
        } else {
            ("in", "net_1")
        };
        root["components"][0]["p"] = json!(source);
        root["components"][1]["p"] = json!(switch);
        root["components"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"R1","type":"R","p":"in","n":"net_1","value":10}));
        fs::write(dir.join(ROOT), root.to_string())?;
        cli(dir, &["run", CIRCUIT, "--out", kind], 0);
        let frames = Recorder::read_verified(&dir.join(kind));
        assert_eq!(frames.len(), 3);
        let series = &frames[1];
        assert_eq!(series["values"]["calls"], if fixed { 0 } else { 2 });
        // 初态 1 A、12 V，L = 100 µH。首个 100 ns 内，10 Ω 使电感电压从约 12 V 降至约 2 V。
        let first_i = |frame: &Value| frame["trace"][0][2].as_f64().unwrap();
        assert!((first_i(&direct) - 1.012).abs() < 3e-5);
        assert!((first_i(series) - 1.002).abs() < 3e-5);
        assert!(
            series["values"]["vout"].as_f64().unwrap() < direct["values"]["vout"].as_f64().unwrap()
        );
        let error =
            ddea_runtime::window::extract(&dir.join(kind), &json!({"startTick":0,"endTick":150}))
                .unwrap_err();
        assert!(error.to_string().contains("输入串联电阻"));

        // 两段反向混接且元件顺序不同，等效阻值相同；重放仍须使用原来的单段快照。
        root["components"][6] = json!({"id":"R1","type":"R","p":switch,"n":"mid","value":6});
        root["components"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"R2","type":"R","p":source,"n":"mid","value":4}));
        let split = solve(&root)?;
        for (a, b) in series["trace"]
            .as_array()
            .unwrap()
            .iter()
            .zip(split["trace"].as_array().unwrap())
        {
            for column in [1, 2] {
                assert!((a[column].as_f64().unwrap() - b[column].as_f64().unwrap()).abs() < 1e-8);
            }
        }
        let copy = format!("{kind}-copy");
        assert_eq!(
            cli(dir, &["replay", kind, "--out", &copy], 0)["match"],
            true
        );
        assert!(frames == Recorder::read_verified(&dir.join(copy)));
    }
    Ok(())
}

#[test]
fn input_series_rejects_breaks_branches_and_wrong_load_bindings() -> Result<()> {
    let tmp = fixture()?;
    let mut base = read_json(tmp.path().join(ROOT))?;
    base["components"][1]["p"] = json!("high");
    let parse = ddea_project::BuckPlant::from_model;
    assert!(parse(&base).is_err());
    base["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"R1","type":"R","p":"in","n":"high","value":10}));
    let stage = parse(&base)?;
    assert_eq!(stage.loads.len(), 1);
    assert_eq!(stage.loads[0].id, "load");
    for (path, value) in [
        ("/components/6/value", json!(0)),
        ("/components/6/n", json!("sw")),
        ("/components/6/p", json!("out")),
        ("/components/1/p", json!("in")),
        ("/experiment/step/component", json!("R1")),
    ] {
        let mut invalid = base.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(parse(&invalid).is_err(), "{path}");
    }
    for (p, n) in [("in", "high"), ("high", "out"), ("in", "free"), ("a", "b")] {
        let mut invalid = base.clone();
        invalid["components"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"R2","type":"R","p":p,"n":n,"value":1}));
        assert!(parse(&invalid).is_err(), "{p} → {n}");
    }
    Ok(())
}

#[test]
fn step_boundaries_use_the_right_value_without_inventing_events() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = with_signal(read_json(dir.join(ROOT))?);
    root["experiment"]["endTime"] = json!(2e-7);
    for (time, right, expected) in [
        (0., 6, Some(0)),
        (2e-7, 6, Some(2)),
        (0.005, 6, None),
        (1e-7, 12, None),
    ] {
        root["experiment"]["signals"][0]["stepTime"] = json!(time);
        root["experiment"]["signals"][0]["finalValue"] = json!(right);
        fs::write(dir.join(ROOT), root.to_string())?;
        let snapshot = ddea_project::prepare_project(dir.join(ROOT))?;
        let (mut run, _) = ddea_g1::BuckRun::start(&snapshot, dir)?;
        let frames = [run.step()?, run.step()?];
        let ticks: Vec<_> = frames
            .iter()
            .flat_map(|f| f["events"].as_array().unwrap())
            .filter(|e| e["source"] == "load")
            .map(|e| e["tick"].as_u64().unwrap())
            .collect();
        assert_eq!(ticks, expected.as_slice());
    }
    Ok(())
}

#[test]
fn reject_ambiguous_or_unsupported_inputs_before_worker_dispatch() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let base = with_signal(read_json(dir.join(ROOT))?);
    let step = &base["experiment"]["signals"][0];
    for (path, key, value) in [
        ("/experiment", "signals", json!(null)),
        ("/experiment", "signals", json!([step, step])),
        (
            "/experiment",
            "signals",
            json!([step,{"type":"Constant","value":10,"id":"unused"}]),
        ),
        (
            "/experiment",
            "step",
            json!({"time":0,"component":"load","value":6}),
        ),
        ("/experiment/signals/0", "id", json!("Vin")),
        ("/experiment/signals/0", "type", json!("Sine")),
        ("/experiment/signals/0", "dll", json!("bad.dll")),
        ("/experiment/signals/0", "stepTime", json!(1.5e-7)),
        ("/experiment/signals/0", "stepTime", json!(-1e-7)),
        ("/experiment/signals/0", "initialValue", json!(0)),
        ("/experiment/signals/0", "finalValue", json!(-1)),
        ("/experiment/signals/0", "value", json!(1)),
        ("/components/5", "value", json!(12)),
        ("/components/5", "resistanceSource", json!("unknown")),
        ("/components/5", "id", json!("gate")),
        ("/components/5", "p", json!("sw")),
        ("/components/3", "n", json!("in")),
        ("/components/3", "value", json!(0)),
        ("/components/2", "n", json!("out")),
        ("/components/1", "drive", json!("other")),
        ("/components/0", "type", json!("Current")),
    ] {
        let mut root = base.clone();
        root.pointer_mut(path).unwrap()[key] = value;
        fs::write(dir.join(ROOT), root.to_string())?;
        let snapshot = ddea_project::prepare_project(dir.join(ROOT))?;
        assert!(
            ddea_record::authorize_builtin(&snapshot).is_err(),
            "{path}/{key}"
        );
        assert!(
            ddea_g1::BuckRun::start(&snapshot, dir).is_err(),
            "{path}/{key}"
        );
    }
    Ok(())
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "four full trajectories; use cargo test --release"
)]
fn dual_entry_plans_events_traces_and_replays_are_identical() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let circuit = cli(dir, &["validate", CIRCUIT], 0);
    let control = cli(dir, &["validate", CONTROL], 0);
    assert_eq!(circuit["plan"], control["plan"]);
    assert_eq!(circuit["digest"], control["digest"]);
    let pi = &circuit["plan"]["instances"][1]["effective"]["parameters"];
    assert_eq!(pi, &json!({"kp":0.01,"ki":10.0,"bias":0.5}));
    for (input, record) in [(CIRCUIT, "a"), (CONTROL, "b")] {
        let result = cli(dir, &["run", input, "--out", record], 0);
        assert_eq!(result["simulated"], true);
        assert_eq!(result["workload"], "buck-g1");
        assert_eq!(result["digest"], circuit["digest"]);
        assert_eq!(result["pi"], *pi);
        assert_eq!(result["S"], 2001);
        assert_eq!(result["D"], result["S"]);
    }
    let frames = Recorder::read_verified(&dir.join("a"));
    assert_eq!(frames.len(), 2001);
    assert!(
        frames
            .iter()
            .any(|f| !f["events"].as_array().unwrap().is_empty())
    );
    assert!(frames == Recorder::read_verified(&dir.join("b")));
    // Live project edits cannot change either frozen replay.
    fs::write(dir.join(PI), "{}")?;
    for record in ["a", "b"] {
        let output = format!("{record}-copy");
        let replay = cli(dir, &["replay", record, "--out", &output], 0);
        assert_eq!(replay["match"], true);
        assert_eq!(replay["pi"], *pi);
        assert!(frames == Recorder::read_verified(&dir.join(output)));
    }
    let path = dir.join("a/manifest.json");
    let mut manifest = read_json(&path)?;
    manifest["worker"]["pi"]["kp"] = json!(0.75);
    fs::write(path, manifest.to_string())?;
    let denied = cli(dir, &["replay", "a", "--out", "forged"], 3);
    assert_eq!(denied["diagnostics"][0]["code"], "record.invalid");
    fs::write(dir.join(CARD), "{}")?;
    let denied = cli(dir, &["replay", "b", "--out", "stale"], 3);
    assert_eq!(denied["diagnostics"][0]["code"], "resource.changed");
    Ok(())
}

#[test]
fn custom_pwm_and_partial_last_period_survive_replay() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = read_json(dir.join(ROOT))?;
    root["experiment"]["switchFrequency"] = json!(50000);
    root["experiment"]["endTime"] = json!(0.000045);
    fs::write(dir.join(ROOT), root.to_string())?;
    let run = cli(dir, &["run", CIRCUIT, "--out", "timed"], 0);
    assert_eq!(run["S"], 4);
    let frames = Recorder::read_verified(&dir.join("timed"));
    assert_eq!(frames[1]["trace"][98][3], 1);
    assert_eq!(frames[1]["trace"][99][3], 0);
    assert_eq!(frames[1]["trace"].as_array().unwrap().len(), 200);
    assert_eq!(frames[3]["trace"].as_array().unwrap().len(), 50);
    assert_eq!(frames[3]["values"]["calls"], 3);
    assert!((frames[3]["time"].as_f64().unwrap() - 45e-6).abs() < 1e-15);
    assert_eq!(
        cli(dir, &["replay", "timed", "--out", "copy"], 0)["match"],
        true
    );
    assert!(frames == Recorder::read_verified(&dir.join("copy")));
    root["experiment"]["endTime"] = json!(1.0);
    fs::write(dir.join(ROOT), root.to_string())?;
    cli(dir, &["validate", CIRCUIT], 0);
    let timing = ddea_project::BuckTiming::from_model(&root)?;
    assert_eq!((timing.end(), timing.commits()), (10_000_000, 50_001));
    for (end, hz) in [
        (0., 50000.),
        (1.0000001, 50000.),
        (1.5e-7, 50000.),
        (0.02, 123456.),
    ] {
        root["experiment"]["endTime"] = json!(end);
        root["experiment"]["switchFrequency"] = json!(hz);
        fs::write(dir.join(ROOT), root.to_string())?;
        assert_eq!(
            cli(dir, &["validate", CIRCUIT], 2)["diagnostics"][0]["code"],
            "trust.denied"
        );
    }
    Ok(())
}

#[test]
fn igbt_voltage_drives_the_plant_and_replays_only_thresholded_edges() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = read_json(dir.join(ROOT))?;
    root["components"][1]["type"] = json!("IGBT");
    root["components"][1]["thresholdVoltage"] = json!(6.);
    root["experiment"].as_object_mut().unwrap().remove("step");
    root["experiment"]["endTime"] = json!(0.001);
    root["experiment"]["fixedDuty"] = json!(0.4);
    let mut voltages = Vec::new();
    for (name, high) in [("low", 4.), ("high", 12.)] {
        root["experiment"]["gateVoltage"] = json!(high);
        fs::write(dir.join(ROOT), root.to_string())?;
        let run = cli(dir, &["run", CIRCUIT, "--out", name], 0);
        assert_eq!(run["simulated"], true);
        let frames = Recorder::read_verified(&dir.join(name));
        assert_eq!(frames.len(), 101);
        let mut tick = 0;
        for frame in &frames {
            assert_eq!(frame["units"]["vge"], "V");
            assert_eq!(frame["values"]["calls"], 0);
            let rows = frame["trace"].as_array().unwrap();
            assert_eq!(frame["values"]["vge"], rows.last().unwrap()[4]);
            for row in rows {
                let vge = if tick < 10_000 && tick % 100 < 40 {
                    high
                } else {
                    0.
                };
                assert_eq!(row.as_array().unwrap().len(), 5);
                assert_eq!(row[4], vge);
                assert_eq!(row[3], u8::from(vge > 6.));
                tick += 1;
            }
        }
        assert_eq!(tick, 10_001);
        assert_eq!(frames[1]["trace"][0][2].as_f64().unwrap() > 1., high > 6.);
        voltages.push(frames.last().unwrap()["values"]["vout"].as_f64().unwrap());
        let window =
            ddea_runtime::window::extract(&dir.join(name), &json!({"startTick":0,"endTick":225}))?;
        assert_eq!(window["source"]["switchType"], "IGBT");
        assert_eq!(window["initial"]["gate"], u8::from(high > 6.));
        assert_eq!(
            window["gates"].as_array().unwrap().len(),
            if high > 6. { 4 } else { 0 }
        );
    }
    eprintln!("1 ms 时 4 V 与 12 V 门极驱动的输出电压：{voltages:?} V");
    assert!(voltages[1] > voltages[0] + 0.1, "{voltages:?}");
    let replay = cli(dir, &["replay", "low", "--out", "copy"], 0);
    assert_eq!(replay["match"], true);
    assert_eq!(
        Recorder::read_verified(&dir.join("copy"))[0]["values"]["vge"],
        4.
    );
    Ok(())
}

#[test]
fn igbt_rejects_invalid_voltage_unauthorized_fields_and_duplicate_switch() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = read_json(dir.join(ROOT))?;
    root["components"][1]["type"] = json!("IGBT");
    for (path, key, value) in [
        ("/experiment", "gateVoltage", json!(-0.1)),
        ("/experiment", "gateVoltage", json!(null)),
        ("/experiment", "gateVoltage", json!("15")),
        ("/components/1", "thresholdVoltage", json!(0)),
        ("/components/1", "thresholdVoltage", json!(-1)),
        ("/components/1", "thresholdVoltage", json!({"value":5})),
        ("/components/1", "drive", json!("custom")),
        ("/components/1", "script", json!("foreign.dll")),
        ("/components/1", "p", json!("sw")),
    ] {
        let mut invalid = root.clone();
        invalid.pointer_mut(path).unwrap()[key] = value;
        fs::write(dir.join(ROOT), invalid.to_string())?;
        let snapshot = ddea_project::prepare_project(dir.join(ROOT))?;
        assert!(
            ddea_record::authorize_builtin(&snapshot).is_err(),
            "{path}/{key}"
        );
        assert!(
            ddea_g1::BuckRun::start(&snapshot, dir).is_err(),
            "{path}/{key}"
        );
    }
    let mut duplicate = root["components"][1].clone();
    duplicate["id"] = json!("extra");
    duplicate["type"] = json!("Switch");
    root["components"].as_array_mut().unwrap().push(duplicate);
    fs::write(dir.join(ROOT), root.to_string())?;
    assert_eq!(
        cli(dir, &["validate", ROOT], 2)["diagnostics"][0]["code"],
        "trust.denied"
    );
    Ok(())
}

#[test]
fn fixed_duty_drives_first_period_and_replays_from_frozen_input() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = read_json(dir.join(ROOT))?;
    root["experiment"]["switchFrequency"] = json!(50000);
    root["experiment"]["endTime"] = json!(0.000045);
    root["experiment"]["fixedDuty"] = json!(0.253);
    fs::write(dir.join(ROOT), root.to_string())?;
    let plan = cli(dir, &["validate", CIRCUIT], 0);
    assert_eq!(plan["plan"]["connections"].as_array().unwrap().len(), 2);
    let run = cli(dir, &["run", CONTROL, "--out", "fixed"], 0);
    assert_eq!(run["digest"], plan["digest"]);
    assert_eq!(run["mode"], "pi");
    assert_eq!(run["fixedDuty"], 0.253);
    assert!(run.get("pi").is_none());
    let frames = Recorder::read_verified(&dir.join("fixed"));
    assert_eq!(frames.len(), 4);
    for frame in &frames {
        assert_eq!(frame["values"]["duty"], 0.253);
        assert_eq!(frame["values"]["active"], 51);
        assert_eq!(frame["values"]["shadow"], 51);
        assert_eq!(frame["values"]["calls"], 0);
        for event in frame["events"].as_array().unwrap() {
            assert!(matches!(
                event["source"].as_str(),
                Some("pwm.load" | "gate")
            ));
        }
    }
    assert_eq!(frames[0]["trace"][0][3], 1);
    for frame in &frames[1..=2] {
        assert_eq!(frame["trace"][49][3], 1);
        assert_eq!(frame["trace"][50][3], 0);
        assert_eq!(frame["trace"][199][3], 1);
    }
    root["experiment"]["fixedDuty"] = json!(0.75);
    fs::write(dir.join(ROOT), root.to_string())?;
    assert_ne!(cli(dir, &["validate", ROOT], 0)["digest"], run["digest"]);
    let replay = cli(dir, &["replay", "fixed", "--out", "copy"], 0);
    assert_eq!(replay["match"], true);
    assert_eq!(replay["fixedDuty"], 0.253);
    let path = dir.join("fixed/manifest.json");
    let mut manifest = read_json(&path)?;
    manifest["worker"]["fixedDuty"] = json!(0.75);
    fs::write(path, manifest.to_string())?;
    let denied = cli(dir, &["replay", "fixed", "--out", "forged"], 3);
    assert_eq!(denied["diagnostics"][0]["code"], "record.invalid");
    Ok(())
}

#[test]
fn duty_source_step_holds_until_pwm_boundary_and_replays_frozen_gates() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = read_json(dir.join(ROOT))?;
    let step = json!({"id":"Step_1","type":"Step","stepTime":3.75e-6,"initialValue":0.253,"finalValue":0.7});
    root["experiment"]["switchFrequency"] = json!(50000);
    root["experiment"]["endTime"] = json!(45e-6);
    root["experiment"]["dutySource"] = step.clone();
    fs::write(dir.join(ROOT), root.to_string())?;
    let plan = cli(dir, &["validate", CIRCUIT], 0);
    let run = cli(dir, &["run", CONTROL, "--out", "step"], 0);
    assert_eq!(run["digest"], plan["digest"]);
    assert_eq!(run["dutySource"], step);
    assert!(run.get("pi").is_none() && run.get("fixedDuty").is_none());
    let frames = Recorder::read_verified(&dir.join("step"));
    assert_eq!(frames.len(), 4);
    for (index, frame) in frames.iter().enumerate() {
        let values = &frame["values"];
        assert_eq!(values["duty"], if index == 0 { 0.253 } else { 0.7 });
        assert_eq!(values["active"], if index == 0 { 51 } else { 140 });
        assert_eq!(values["shadow"], values["active"]);
        assert_eq!(values["calls"], 0);
        for event in frame["events"].as_array().unwrap() {
            assert!(matches!(
                event["source"].as_str(),
                Some("pwm.load" | "gate")
            ));
        }
    }
    let trace: Vec<_> = frames
        .iter()
        .flat_map(|f| f["trace"].as_array().unwrap())
        .collect();
    assert_eq!(trace.len(), 451);
    for (tick, row) in trace.iter().enumerate() {
        assert_eq!(
            row[3],
            u8::from(tick < 51 || (200..340).contains(&tick) || tick >= 400)
        );
    }
    let window =
        ddea_runtime::window::extract(&dir.join("step"), &json!({"startTick":10,"endTick":450}))?;
    assert_eq!(window["initial"]["gate"], 1);
    let edges: Vec<_> = window["gates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["tick"].as_u64().unwrap())
        .collect();
    assert_eq!(edges, [51, 200, 340, 400]);
    root["experiment"]["dutySource"]["finalValue"] = json!(0.1);
    fs::write(dir.join(ROOT), root.to_string())?;
    assert_ne!(cli(dir, &["validate", ROOT], 0)["digest"], run["digest"]);
    let copy = cli(dir, &["replay", "step", "--out", "copy"], 0);
    assert_eq!(copy["match"], true);
    assert_eq!(copy["dutySource"], step);
    let path = dir.join("step/manifest.json");
    let manifest = read_json(&path)?;
    for (key, value) in [
        ("pi", json!({})),
        ("fixedDuty", json!(0.3)),
        ("dutySource", root["experiment"]["dutySource"].clone()),
    ] {
        let mut forged = manifest.clone();
        forged["worker"][key] = value;
        fs::write(&path, forged.to_string())?;
        let denied = cli(dir, &["replay", "step", "--out", "forged"], 3);
        assert_eq!(denied["diagnostics"][0]["code"], "record.invalid");
    }
    Ok(())
}

#[test]
fn duty_source_ramp_clips_both_limits_and_keeps_load_events() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = with_signal(read_json(dir.join(ROOT))?);
    root["experiment"]["endTime"] = json!(35.7e-6);
    root["experiment"]["dutySource"] =
        json!({"id":"Ramp_1","type":"Ramp","startTime":3e-6,"initialValue":-0.2,"slope":60000});
    fs::write(dir.join(ROOT), root.to_string())?;
    let run = cli(dir, &["run", ROOT, "--out", "ramp"], 0);
    assert!(run.get("pi").is_none());
    let frames = Recorder::read_verified(&dir.join("ramp"));
    assert_eq!(frames.len(), 5);
    for (frame, count) in frames.iter().zip([0, 22, 82, 100, 100]) {
        let values = &frame["values"];
        assert_eq!(values["calls"], 0);
        assert_eq!(values["active"], count);
        assert_eq!(values["shadow"], count);
        assert!((values["duty"].as_f64().unwrap() - f64::from(count) / 100.).abs() < 1e-12);
    }
    assert_eq!(frames[1]["events"][0]["source"], "load");
    assert_eq!(frames[1]["events"][0]["tick"], 37);
    let trace = frames.iter().flat_map(|f| f["trace"].as_array().unwrap());
    for (tick, row) in trace.enumerate() {
        assert_eq!(
            row[3],
            u8::from((100..122).contains(&tick) || (200..282).contains(&tick) || tick >= 300)
        );
    }
    let copy = cli(dir, &["replay", "ramp", "--out", "copy"], 0);
    assert_eq!(copy["match"], true);
    assert_eq!(copy["dutySource"], run["dutySource"]);
    Ok(())
}

#[test]
fn duty_source_requires_a_single_authorized_signal_and_intact_pi_template() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = with_signal(read_json(dir.join(ROOT))?);
    let source = root["experiment"]["signals"][0].clone();
    root["experiment"]["dutySource"] = source.clone();
    fs::write(dir.join(ROOT), root.to_string())?;
    cli(dir, &["validate", ROOT], 0);
    for bad in [
        json!(null),
        json!([source]),
        json!({"type":"Clock"}),
        json!({"id":" ","type":"Clock"}),
        json!({"id":"Vin","type":"Clock"}),
        json!({"id":"Step_1","type":"Clock"}),
        json!({"id":"D","type":"Clock","dll":"foreign.dll"}),
        json!({"id":"D","type":"CBlock"}),
        json!({"id":"D","type":"Constant","value":"0.2"}),
        json!({"id":"D","type":"Ramp","startTime":-1,"initialValue":0,"slope":1}),
        json!({"id":"D","type":"Step","stepTime":-1,"initialValue":0,"finalValue":1}),
        json!({"id":"D","type":"SineWave","frequency":0,"amplitude":1,"phase":0,"bias":0}),
        json!({"id":"D","type":"Sawtooth","frequency":1,"amplitude":1,"phase":0,"bias":0,"script":{}}),
        json!({"id":"D","type":"PulseGenerator","phaseDelay":0,"period":1,"amplitude":1,"pulseWidth":101}),
    ] {
        root["experiment"]["dutySource"] = bad;
        fs::write(dir.join(ROOT), root.to_string())?;
        let snapshot = ddea_project::prepare_project(dir.join(ROOT))?;
        assert!(ddea_record::authorize_builtin(&snapshot).is_err());
        assert!(ddea_g1::BuckRun::start(&snapshot, dir).is_err());
    }
    root["experiment"]["dutySource"] = source;
    root["experiment"]["fixedDuty"] = json!(0.3);
    fs::write(dir.join(ROOT), root.to_string())?;
    assert_eq!(
        cli(dir, &["validate", ROOT], 2)["diagnostics"][0]["pointer"],
        "/experiment/dutySource"
    );
    root["experiment"]
        .as_object_mut()
        .unwrap()
        .remove("fixedDuty");
    fs::write(dir.join(ROOT), root.to_string())?;
    let mut child = read_json(dir.join(PI))?;
    child["components"][0]["dll"] = json!("foreign.dll");
    fs::write(dir.join(PI), child.to_string())?;
    let denied = cli(dir, &["run", ROOT, "--out", "denied"], 5);
    assert_eq!(denied["diagnostics"][0]["code"], "trust.denied");
    assert!(!dir.join("denied").exists());
    Ok(())
}

#[test]
fn fixed_duty_rejects_invalid_commands_and_still_checks_pi() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let mut root = read_json(dir.join(ROOT))?;
    for duty in [
        json!(-0.01),
        json!(1.01),
        json!("0.5"),
        json!(null),
        json!(false),
    ] {
        root["experiment"]["fixedDuty"] = duty;
        fs::write(dir.join(ROOT), root.to_string())?;
        let invalid = cli(dir, &["validate", ROOT], 2);
        assert_eq!(
            invalid["diagnostics"][0]["pointer"],
            "/experiment/fixedDuty"
        );
        assert!(
            ddea_g1::BuckRun::start(&ddea_project::prepare_project(dir.join(ROOT))?, dir).is_err()
        );
    }
    root["experiment"]["fixedDuty"] = json!(0.25);
    fs::write(dir.join(ROOT), root.to_string())?;
    let mut child = read_json(dir.join(PI))?;
    child["components"][0]["dll"] = json!("foreign.dll");
    fs::write(dir.join(PI), child.to_string())?;
    let denied = cli(dir, &["run", ROOT, "--out", "denied"], 5);
    assert_eq!(denied["diagnostics"][0]["code"], "trust.denied");
    assert!(!dir.join("denied").exists());
    Ok(())
}

#[test]
fn fresh_locks_do_not_authorize_other_graphs_code_or_resources() -> Result<()> {
    let tmp = fixture()?;
    let dir = tmp.path();
    let root = read_json(dir.join(ROOT))?;
    let child = read_json(dir.join(PI))?;
    fs::copy(dir.join(CARD), dir.join("extra.json"))?;
    for (file, pointer, key, value) in [
        (ROOT, "", "connections", json!([root["connections"][0]])),
        (ROOT, "/instances/0", "fidelity", json!("L0")),
        (ROOT, "/components/1", "drive", json!("wrong")),
        (ROOT, "/resources/0", "restricted", json!(true)),
        (ROOT, "/experiment/workload", "mode", json!("native")),
        (ROOT, "/connections/0/from", "script", json!("foreign")),
        (PI, "", "buildCommand", json!("echo unexpected > ran.txt")),
        (PI, "", "resources", json!([{"relativePath":"extra.json"}])),
        (PI, "/probes/0", "side", json!("left")),
        (PI, "/components/0", "type", json!("CBlock")),
        (PI, "/components/0", "target", json!(10)),
        (PI, "/components/0", "dll", json!("foreign.dll")),
    ] {
        let original = if file == ROOT { &root } else { &child };
        let mut doc = original.clone();
        doc.pointer_mut(pointer).unwrap()[key] = value;
        fs::write(dir.join(file), doc.to_string())?;
        let frozen = ddea_project::prepare_project(dir.join(CIRCUIT))?;
        assert!(ddea_g1::BuckRun::start(&frozen, dir).is_err());
        let invalid = cli(dir, &["validate", CIRCUIT], 2);
        assert_eq!(invalid["diagnostics"][0]["code"], "trust.denied");
        let denied = cli(dir, &["run", CONTROL, "--out", "denied"], 5);
        assert_eq!(
            denied["diagnostics"][0]["code"], "trust.denied",
            "{file}:{pointer}/{key}"
        );
        assert!(!dir.join("denied").exists());
        assert!(!dir.join("ran.txt").exists());
        fs::write(dir.join(file), original.to_string())?;
    }
    Ok(())
}
