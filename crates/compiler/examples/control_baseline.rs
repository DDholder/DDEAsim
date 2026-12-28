//! U0 每个进程只测一次。由外层工具对照正式工作进程记录并汇总原始样本。
use anyhow::{Context, Result, ensure};
use ddea_compiler::CircuitRun;
use ddea_project::{circuit_plan, prepare_entry};
use serde_json::json;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let folder = PathBuf::from(args.next().context("缺少工况目录。")?);
    let output = PathBuf::from(args.next().context("缺少逐帧证据文件。")?);
    ensure!(args.next().is_none(), "只接受工况目录和逐帧证据文件。");
    let compile = |file| -> Result<_> {
        let start = Instant::now();
        let (root, snapshot) = prepare_entry(folder.join(file))?;
        let plan = circuit_plan(&snapshot)?;
        Ok((start.elapsed().as_secs_f64(), root, snapshot, plan))
    };
    let (cold, root, snapshot, plan) = compile("model.ddec")?;
    let (parameter, _, _, changed) = compile("parameter.ddec")?;
    let (rewire, _, _, rewired) = compile("rewire.ddec")?;
    for variant in [&changed, &rewired] {
        ensure!(
            variant["planDigest"] != plan["planDigest"],
            "变体未改变计划。"
        );
    }

    // start 重新核对结构、构建运行实例并处理零时刻。首帧计时从 start 入口开始。
    let start = Instant::now();
    let (mut run, ready) = CircuitRun::start(&snapshot, &root)?;
    let init = start.elapsed();
    let mut frame = run.step()?;
    let first = start.elapsed();
    ensure!(
        ready["planDigest"] == plan["planDigest"],
        "启动计划不一致。"
    );
    let count = plan["samples"].as_u64().context("计划缺少帧数。")?;
    let mut advance = Duration::ZERO;
    let mut serialize = Duration::ZERO;
    let mut trace = Vec::new();
    let mut events = 0;
    for seq in 1..=count {
        if seq > 1 {
            let t = Instant::now();
            frame = run.step()?;
            advance += t.elapsed();
        }
        ensure!(
            frame["seq"] == seq && frame["done"] == (seq == count),
            "第 {seq} 帧的提交序号或结束标记错误。"
        );
        events += frame["events"].as_array().context("缺少事件。")?.len();
        let t = Instant::now();
        serde_json::to_writer(&mut trace, &frame)?;
        trace.push(b'\n');
        serialize += t.elapsed();
    }
    // 保存原始逐帧证据在各计时区间之外。正式记录另由 CLI 实际生成。
    std::fs::write(output, &trace)?;
    let stats = run.stats();
    // 内核帧数包含零时刻，只有之后的帧对应已接受的积分步。
    let report = json!({
        "digest":snapshot["digest"], "planDigest":plan["planDigest"],
        "parameterDigest":changed["planDigest"], "rewireDigest":rewired["planDigest"],
        "channels":plan["channels"], "samples":count, "events":events,
        "endTime":plan["endTime"], "samplePeriod":plan["samplePeriod"], "maxStep":plan["maxStep"],
        "coldSeconds":cold, "parameterSeconds":parameter, "rewireSeconds":rewire,
        "initSeconds":init.as_secs_f64(), "firstSeconds":first.as_secs_f64(),
        "advanceSeconds":advance.as_secs_f64(), "serializeSeconds":serialize.as_secs_f64(),
        "traceBytes":trace.len(), "acceptedSteps":stats.frames - 1, "retries":stats.retries,
        "roots":stats.roots, "edges":stats.edges, "luHits":stats.solver.hits,
        "factorizations":stats.solver.factorizations
    });
    println!("{report}");
    Ok(())
}
