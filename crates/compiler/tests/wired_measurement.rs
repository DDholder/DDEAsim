//! 功率、能量与整机分析共用接线，结果以实际接受的电气子步为准。
use anyhow::Result;
use ddea_compiler::CircuitRun;
use ddea_project::{Project, prepare_input};
use serde_json::{Value, json};

fn start(observation: Value) -> Result<(CircuitRun, Value)> {
    let document = json!({"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit",
        "projectId":"meter","ports":[], "components":[
            {"type":"Voltage","id":"U","p":"a","n":"0","value":12},
            {"type":"Ammeter","id":"A","p":"a","n":"b"},
            {"type":"R","id":"Load","p":"b","n":"0","value":12}
        ],"experiment":{"wiringVersion":2,"workload":{"kind":"circuit-l1"},"seed":1,
        "toolchain":"DDEAsim","endTime":1e-3,"samplePeriod":1e-4,"maxStep":1e-5,
        "measurementPlan":observation}});
    let (root, snapshot) = prepare_input(&Project {
        source: "meter.ddec".into(),
        document,
    })?;
    CircuitRun::start(&snapshot, &root)
}

#[test]
fn signed_power_and_independent_voltage_pairs() -> Result<()> {
    let (mut run, plan) = start(json!({"version":1,"analysis":false,
        "channels":[r#"W["A",1,"b","0"]"#,r#"W["A",1,"0","b"]"#,r#"J["A",-1,"b","0"]"#,r#"J["A",1,"b","b"]"#],
        "groups":[{"id":"metrics","input":r#"W["U",-1]"#,"load":r#"W["A",1,"b","0"]"#}]}))?;
    let mut frame = Value::Null;
    for _ in 0..=10 {
        frame = run.step()?;
    }
    let check = |id: &str, value: f64| {
        let i = plan["channels"]
            .as_array()
            .unwrap()
            .iter()
            .position(|c| c["id"] == id)
            .unwrap();
        let reading = frame["values"][i].as_f64().unwrap();
        assert!(
            (reading - value).abs() < 1e-10,
            "{id} 应为 {value}，实测 {reading}"
        );
    };
    check(r#"W["A",1,"b","0"]"#, 12.);
    check(r#"W["A",1,"0","b"]"#, -12.);
    check(r#"J["A",-1,"b","0"]"#, -0.012);
    check(r#"J["A",1,"b","b"]"#, 0.);
    for role in ["input", "load"] {
        check(&format!("P{}", json!([role, "metrics"])), 12.);
        check(&format!("E{}", json!([role, "metrics"])), 0.012);
    }
    assert_eq!(run.measurement_work().analysis_steps, 0);
    Ok(())
}

#[test]
fn no_requests_do_not_allocate_measurements() -> Result<()> {
    let (mut run, plan) = start(json!({"version":1,"analysis":false,"channels":[]}))?;
    assert_eq!(plan["channels"], json!([]));
    for _ in 0..=10 {
        run.step()?;
    }
    let work = run.measurement_work();
    assert_eq!(
        (work.analysis_steps, work.energy_steps, work.terminal_power),
        (0, 0, 0)
    );
    Ok(())
}
