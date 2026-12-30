//! 通用 L1 本机测量。只运行评估脚本生成的内置电路，不写回工程。
use anyhow::{Context, Result, ensure};
use ddea_compiler::{CacheStudy, CircuitRun};
use ddea_project::{prepare_entry, sha256};
use serde_json::json;
use std::time::{Duration, Instant};

fn ms(t: Duration) -> f64 {
    t.as_secs_f64() * 1000.
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let file = args.next().context("请指定评估工程。")?;
    let mode = args.next().context("请指定测量模式。")?;
    let (root, input) = prepare_entry(file)?;
    let exp = &input["model"]["experiment"];
    ensure!(
        exp["wiringVersion"] == 2 && exp["workload"]["kind"] == "circuit-l1",
        "仅支持第二版接线的内置 L1 工程。"
    );
    let start = Instant::now();
    let init = match mode.to_str() {
        Some("normal") => CircuitRun::initialize(&input, &root)?,
        Some("lu") => CircuitRun::initialize_profiled(&input, &root, CacheStudy::LuOnly)?,
        Some("both") => {
            CircuitRun::initialize_profiled(&input, &root, CacheStudy::LuAndTopology(16))?
        }
        Some("off") => CircuitRun::initialize_profiled(&input, &root, CacheStudy::Disabled)?,
        _ => anyhow::bail!("测量模式可选 normal、lu、both、off。"),
    };
    let (mut run, plan) = init.accept_initial()?;
    let initialized = start.elapsed();
    let count = plan["samples"].as_u64().context("无计划帧数。")?;
    ensure!(count <= 50000, "测量样本过大。");
    let mut frames = Vec::with_capacity(count as usize);
    let begin = Instant::now();
    for _ in 0..count {
        frames.push(run.step()?);
    }
    let elapsed = begin.elapsed();
    ensure!(
        frames.last().is_some_and(|f| f["done"] == true),
        "缺少终帧。"
    );
    let stats = run.stats();
    let solver = stats.solver;
    let mut result = json!({
        "planDigest":plan["planDigest"], "mode":mode.to_str(),
        "rows":plan["rows"].as_array().context("缺少矩阵行。")?.len(),
        "initMs":ms(initialized), "advanceMs":ms(elapsed),
        "frames":count, "steps":stats.frames-1, "retries":stats.retries,
        "roots":stats.roots,"edges":stats.edges, "requests":solver.requests,
        "hits":solver.hits, "factorizations":solver.factorizations,
        "framesSha256":sha256(&serde_json::to_vec(&frames)?)
    });
    if let Some(p) = run.profile() {
        result["profile"] = json!({
            "jointMs":ms(p.joint), "observationsMs":ms(p.observations),
            "settleMs":ms(p.plant.settle), "integrationMs":ms(p.plant.integration),
            "probesMs":ms(p.plant.probes), "assemblies":p.plant.assemblies,
            "topologyHits":p.plant.hits, "gateIterations":p.gate_iterations
        });
    }
    println!("{result}");
    Ok(())
}
