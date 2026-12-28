//! UC15 从真实的跨工程接线生成 L1 网表，用控制库独立复核求解器的每个阶段。
use anyhow::Result;
use ddea_compiler::{CircuitRun, compile_static, preflight};
use ddea_control::discrete::pi;
use ddea_kernel::{
    Device, DeviceKind, Gates, LinearSolver, Mode, Stepper, Transient, assemble, circuit_network,
    from_storage,
};
use ddea_project::{Project, prepare_input, read_project};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn fixture() -> Result<Project> {
    read_project(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/control/unified/continuous/rc-pi.ddec"),
    )
}

fn channel(plan: &Value, frame: &Value, id: &str) -> f64 {
    let idx = plan["channels"]
        .as_array()
        .unwrap()
        .iter()
        .position(|v| v["id"] == id)
        .unwrap_or_else(|| panic!("缺少通道 {id}"));
    frame["values"][idx].as_f64().unwrap()
}

fn near(x: f64, expected: f64, tolerance: f64) {
    assert!(
        (x - expected).abs() < tolerance,
        "{x} 与 {expected} 不符，容差 {tolerance}"
    );
}

// 直接从同一冻结输入构建数值网络，不在测试中另造 PI 等效元件。
fn stages(root: &Path, snapshot: &Value, steps: usize, cache: usize) -> Result<(Vec<f64>, f64)> {
    let net = circuit_network(snapshot, root)?;
    let plan = assemble(&net, &[])?;
    let mut state = from_storage(&plan, &net.initial, 0.)?;
    let index = |node| plan.node(node).unwrap().unwrap();
    let [v, u, y, x] = ["v", "u", "y", "/state/pi"].map(index);
    let model = pi(0.2, 200.).unwrap();
    let mut solver = LinearSolver::new(cache);
    let mut stepper = Stepper::new(&plan, &mut solver);
    let mut residual = 0_f64;
    let mut trajectory = vec![state.x[v]];
    let h = 1e-3 / steps as f64;
    for _ in 0..steps {
        let trial = stepper.trial(&state, h, Default::default())?;
        assert_eq!(trial.retries, 0);
        for step in [&trial.full, &trial.first_half, &trial.second_half] {
            for point in [&step.stage, &step.end] {
                let z = &point.x;
                let result = model.stage(point.time, &[z[x]], 1. - z[y]).unwrap();
                residual = residual
                    .max((z[u] - result.y).abs())
                    .max((z[y] - z[v] - 0.5 * z[u]).abs());
                near(z[x], z[v], 1e-11);
                near(result.dx[0], 1000. * (z[u] - z[v]), 1e-8);
            }
        }
        state = trial.second_half.end;
        trajectory.push(state.x[v]);
    }
    Ok((trajectory, residual))
}

fn run(steps: usize, cache: usize) -> Result<(Vec<Value>, f64)> {
    let mut p = fixture()?;
    let exp = &mut p.document["experiment"];
    exp["maxStep"] = json!(1e-3 / steps as f64);
    exp["cacheCapacity"] = json!(cache);
    // 连续 PI 的对照项同时校验输入功率、负载能量与储能变化，显式请求能量分析。
    exp["measurementPlan"] = json!({"version":1,"analysis":true,"channels":[
        r#"V["v","0"]"#, r#"V["u","0"]"#, r#"V["y","0"]"#, r#"I["pi"]"#
    ]});
    let (root, snapshot) = prepare_input(&p)?;
    let report = preflight(&snapshot, &root)?;
    let (mut job, plan) = CircuitRun::start(&snapshot, &root)?;
    assert_eq!(report, plan);
    assert_eq!(plan["sources"]["pi"]["source"], "pi.ddea");
    assert_eq!(plan["sources"]["pi"]["path"], "ctrl");
    assert_eq!(plan["sources"]["pi"]["pointer"], "/components/0");
    assert_eq!(
        plan["sources"]["pi"]["binding"],
        "/experiment/coupling/continuous/0"
    );
    assert_eq!(plan["budget"]["rows"], 12);
    assert_eq!(plan["rows"].as_array().unwrap().len(), 10);
    let part = plan["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == "pi")
        .unwrap();
    assert_eq!(part["type"], "StateSpace");
    assert_eq!(part["d"], 0.2);
    let (trace, residual) = stages(&root, &snapshot, steps, cache)?;
    assert!(residual < 1e-12, "最大阶段残差为 {residual}");
    let mut frames = Vec::new();
    for i in 0..=100 {
        let frame = job.step()?;
        let read = |id| channel(&plan, &frame, id);
        assert_eq!(frame["events"], json!([]));
        near(read(r#"V["v","0"]"#), trace[i * steps / 100], 1e-12);
        if i == 0 {
            near(read(r#"V["u","0"]"#), 2. / 11., 1e-14);
            near(read(r#"V["y","0"]"#), 1. / 11., 1e-14);
        }
        let supplied = read(r#"E["input","pi"]"#);
        let load = read(r#"E["load","R"]"#);
        let stored = 0.5e-6 * read(r#"V["v","0"]"#).powi(2);
        near(supplied - load, stored, 1e-13);
        near(
            read(r#"P["input","pi"]"#),
            -read(r#"I["pi"]"#) * read(r#"V["u","0"]"#),
            1e-15,
        );
        frames.push(frame);
    }
    assert_eq!(job.stats().solver.hits > 0, cache > 0);
    let last = channel(&plan, frames.last().unwrap(), r#"V["v","0"]"#);
    let exact = (2. / 3.) * (1. - (-0.3_f64 / 1.1).exp());
    Ok((frames, (last - exact).abs()))
}

#[test]
fn uc15_rc_pi_in_both_stages_and_half_steps() -> Result<()> {
    let (coarse, error1) = run(100, 16)?;
    let (fine, error2) = run(200, 16)?;
    assert_eq!(coarse, run(100, 0)?.0);
    assert_eq!(fine, run(200, 0)?.0);
    assert!(
        (3.9..4.1).contains(&(error1 / error2)) && error2 < 2e-8,
        "两次末值误差分别为 {error1}、{error2}"
    );
    Ok(())
}

#[test]
fn uc15_mode_change_and_failed_switch_preserve_state() -> Result<()> {
    let (root, snapshot) = prepare_input(&fixture()?)?;
    let mut net = circuit_network(&snapshot, &root)?;
    // 正常开关引入一条并联负载，故障开关直接短接已充电的电容。
    let mut load = Device::new(DeviceKind::Switch, "load", "v", "0", "gate");
    load.on_resistance = 1e3;
    net.devices.push(load);
    net.devices
        .push(Device::new(DeviceKind::Switch, "fault", "v", "0", "trip"));
    let mut transient = Transient::new(net, Default::default())?;
    transient.enable_power_meter()?;
    transient.advance(0.0005, &Gates::new())?;
    let initial = transient.sample();
    let on = Gates::from([("gate".into(), true)]);
    transient.advance(0.0005, &on)?;
    let switched = transient.sample();
    assert_eq!(switched.modes[0], Mode::Channel);
    for id in ["C", "/state/pi"] {
        near(switched.storage[id], initial.storage[id], 1e-13);
    }
    let energy = transient.power_readings()?["pi"].supplied.joules;
    assert!(
        transient
            .advance(0.0006, &Gates::from([("trip".into(), true)]))
            .is_err()
    );
    assert_eq!(transient.sample(), switched);
    assert_eq!(transient.power_readings()?["pi"].supplied.joules, energy);
    transient.advance(0.001, &on)?;
    let final_point = transient.sample();
    let x = final_point.storage["/state/pi"];
    let z = final_point.voltages;
    near(z["u"], x + 0.2 * (1. - z["y"]), 1e-12);
    assert!(x > z["v"]);
    Ok(())
}

fn modified(change: impl FnOnce(&mut Value, &mut Value)) -> Result<(PathBuf, Value)> {
    let mut p = fixture()?;
    let mut ctrl = read_project(p.source.with_file_name("pi.ddea"))?.document;
    change(&mut p.document, &mut ctrl);
    let dir = tempfile::tempdir()?;
    p.source = dir.path().join("rc-pi.ddec");
    fs::write(dir.path().join("pi.ddea"), serde_json::to_vec(&ctrl)?)?;
    // 无外部资源，后续运行只读取冻结模板。
    prepare_input(&p)
}

fn as_state_space(circuit: &mut Value, ctrl: &mut Value) {
    circuit["instances"][0]["overrides"] = json!({});
    ctrl["parameters"] = json!([]);
    ctrl["ports"][1]["directInputs"] = json!([]);
    ctrl["components"][0] = json!({"id":"regulator","type":"StateSpace","clockId":"continuous",
        "unit":"V","domain":"continuous","a":[[0.]],"b":[200.],"c":[1.],"d":0.,"initialState":[0.125]});
}

#[test]
fn uc15_zero_feedthrough_still_integrates_the_measured_input() -> Result<()> {
    let (root, snapshot) = modified(as_state_space)?;
    let (mut job, plan) = CircuitRun::start(&snapshot, &root)?;
    let voltage = |frame: &Value| channel(&plan, frame, r#"V["u","0"]"#);
    near(voltage(&job.step()?), 0.125, 1e-14);
    assert!(voltage(&job.step()?) > 0.126);
    Ok(())
}

#[test]
fn uc15_rejects_unbound_nonlinear_and_incompatible_models() -> Result<()> {
    let bad = |change: fn(&mut Value, &mut Value)| -> Result<()> {
        let (_, snapshot) = modified(change)?;
        assert!(compile_static(&snapshot).is_err());
        Ok(())
    };
    bad(|p, _| p["experiment"]["coupling"]["continuous"] = json!([]))?;
    bad(|p, _| p["experiment"]["coupling"]["continuous"][0]["controlP"] = json!("missing"))?;
    bad(|p, _| p["experiment"]["coupling"]["continuous"][0]["id"] = json!("C"))?;
    bad(|p, _| p["experiment"]["coupling"]["continuous"][0]["commandPort"] = json!("error"))?;
    bad(|_, c| c["controlLinks"][1]["from"] = json!({"portId":"e"}))?;
    bad(|_, c| c["components"][0]["max"] = json!(1.))?;
    bad(|p, c| {
        as_state_space(p, c);
        c["components"][0]["domain"] = json!("discrete");
    })?;
    bad(|p, c| {
        as_state_space(p, c);
        c["components"][0]["b"] = json!([1., 2.]);
    })?;
    let (root, snapshot) = modified(|p, _| p["components"][3]["value"] = json!(-5.))?;
    compile_static(&snapshot)?;
    assert!(preflight(&snapshot, &root).is_err());
    assert!(CircuitRun::start(&snapshot, &root).is_err());
    Ok(())
}
