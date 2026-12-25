//! Q17 单进程单工况。输出原始样本，由验收工具汇总分位数。
use anyhow::{Result, ensure};
use ddea_compiler::CircuitRun;
use ddea_project::{Project, circuit_plan, prepare_input};
use serde_json::{Value, json};
use std::time::Instant;

fn fixture(n: usize, switches: bool) -> Value {
    let mut parts = vec![json!({"id":"s","type":"Voltage","value":1,"p":"p0","n":"0"})];
    let mut drives = Vec::new();
    for i in 0..n {
        let from = format!("p{i}");
        let mid = format!("r{i}");
        let to = format!("p{}", i + 1);
        if switches {
            let gate = format!("g{i}");
            parts.push(json!({"id":format!("S{i}"),"type":"Switch","drive":gate,"p":"p0","n":mid}));
            parts.push(json!({"id":format!("R{i}"),"type":"R","value":1000,"p":mid,"n":"0"}));
            drives.push(json!({"id":gate,"frequency":1e6,"duty":0.4,"phase":i as f64/n as f64}));
        } else {
            parts.push(json!({"id":format!("R{i}"),"type":"R","value":1.,"p":from,"n":mid}));
            parts.push(json!({"id":format!("L{i}"),"type":"L","value":1e-4,"p":mid,"n":to}));
            parts.push(json!({"id":format!("C{i}"),"type":"C","value":1e-6,"p":to,"n":"0"}));
        }
    }
    json!({"schemaVersion":"1.0","interfaceVersion":"1.0","projectId":"scale","kind":"circuit","ports":[],"components":parts,"experiment":{"workload":{"kind":"circuit-l1"},"seed":1,"toolchain":"DDEAsim","maxStep":1e-7,"endTime":1e-6,"samplePeriod":5e-7,"drives":drives}})
}
fn freeze(d: &Value) -> Result<Value> {
    Ok(prepare_input(&Project {
        document: d.clone(),
        source: "scale.ddec".into(),
    })?
    .1)
}
fn execute(snapshot: &Value) -> Result<(Value, Vec<u8>)> {
    let now = Instant::now();
    let (mut run, plan) = CircuitRun::start(snapshot, std::path::Path::new("."))?;
    let init = now.elapsed().as_secs_f64();
    let frame = run.step()?;
    let first = now.elapsed().as_secs_f64();
    let mut bytes = serde_json::to_vec(&frame)?;
    for _ in 1..plan["samples"].as_u64().unwrap() {
        serde_json::to_writer(&mut bytes, &run.step()?)?;
    }
    let total = now.elapsed().as_secs_f64();
    let stats = run.stats();
    Ok((
        json!({"init":init,"first":first,"total":total,"frames":stats.frames,"retries":stats.retries,"roots":stats.roots,"edges":stats.edges,"hits":stats.solver.hits,"lu":stats.solver.factorizations,"bytes":bytes.len(),"channels":plan["channels"].as_array().unwrap().len()}),
        bytes,
    ))
}
fn main() -> Result<()> {
    let case = std::env::args().nth(1).unwrap_or("10".into());
    let switches = case == "pwm";
    let n = if switches { 8 } else { case.parse::<usize>()? };
    ensure!([8, 10, 100, 1000].contains(&n), "请选择规定规模。");
    let model = fixture(n, switches);
    let mut samples = Vec::new();
    for i in 0..=20 {
        let mut row = json!({});
        let mut cold = None;
        for key in ["cold", "parameter", "rewire"] {
            let mut d = model.clone();
            if key == "parameter" {
                d["components"][if switches { 2 } else { 1 }]["value"] = json!(2.);
            }
            if key == "rewire" {
                d["components"][if switches { 2 } else { 4 }]["p"] = json!("p0");
            }
            let now = Instant::now();
            let s = freeze(&d)?;
            let plan = circuit_plan(&s);
            row[key] = json!(now.elapsed().as_secs_f64());
            if n == 1000 {
                let message = plan.unwrap_err().to_string();
                ensure!(message.contains("预算"), "意外拒绝 {message}");
                row["reason"] = json!(message);
            } else {
                plan?;
                if key == "cold" {
                    cold = Some(s);
                }
            }
        }
        if let Some(s) = cold {
            let (metrics, raw) = execute(&s)?;
            row["run"] = metrics;
            let mut d = model.clone();
            d["experiment"]["cacheCapacity"] = json!(0);
            let (uncached, b) = execute(&freeze(&d)?)?;
            ensure!(b == raw, "有无缓存时原始记录不一致。");
            row["uncached"] = uncached;
        }
        if i != 0 {
            samples.push(row);
        }
    }
    println!(
        "{}",
        json!({"case":case,"status":if n==1000{"resource_limit"}else{"executed"},"samples":samples})
    );
    Ok(())
}
