//! 确定性内置工况。单案、批次和重放共用求解与记录路径。
use super::{portable, reserve_output};
use anyhow::{Context, Result, ensure};
use ddea_project::{local_root, sha256};
use ddea_record::study::{self, Writer};
use serde_json::{Value, json};
use std::cell::Cell;
use std::path::{Path, absolute};
use std::time::{Duration, Instant};
use uuid::Uuid;

fn metrics(m: &Value) -> (Value, Value) {
    let s = &m["summary"];
    if m["kind"] == "llc" {
        return (
            json!({}),
            json!({"acceptedSteps":s["accepted_steps"]["fine"]}),
        );
    }
    let energy = &s["energy"];
    let solver = &s["solver"];
    let metrics = json!({
        "voutMean":s["mean_bus_v"],
        "fundamentalAmplitude":s["thd"]["fundamental_peak_a"],
        "thdPercent":s["thd"]["ratio"].as_f64().map(|v|v*100.),
        "inputEnergyJ":energy["input_j"],"outputEnergyJ":energy["output_j"],
        "explicitLossEnergyJ":energy["loss_j"],"deltaStoredEnergyJ":energy["stored_delta_j"],
        "balanceResidualJ":energy["imbalance_j"]
    });
    (
        metrics,
        json!({"acceptedSteps":solver["accepted"],"rejectedSteps":solver["rejected"],
        "rootEvents":solver["roots"],"luFactorizations":solver["factorizations"]}),
    )
}

pub(super) fn run(
    snapshot: &Value,
    out: &Path,
    original: Option<&Path>,
    cancel: &dyn Fn() -> bool,
) -> Result<Value> {
    record(snapshot, out, original, cancel, false)
}

pub(super) fn profile(snapshot: &Value, out: Option<&Path>) -> Result<Value> {
    ensure!(snapshot["kind"] == "pfc", "性能分档只支持 PFC 内置工况。");
    if let Some(dir) = out {
        let cancel = dir.join("CANCEL");
        return record(snapshot, dir, None, &|| cancel.exists(), true);
    }
    let (summary, timing) = ddea_compiler::pfc::profile(&snapshot["config"], &|| false, None)?;
    Ok(
        json!({"ok":true,"caseId":snapshot["caseId"],"kind":"pfc","timing":timing,
        "frames":summary["periods"],"summary":summary}),
    )
}

fn record(
    snapshot: &Value,
    out: &Path,
    original: Option<&Path>,
    cancel: &dyn Fn() -> bool,
    profile: bool,
) -> Result<Value> {
    study::validate(snapshot)?;
    let target = absolute(out)?;
    ensure!(local_root(&target), "专项输出必须使用本地目录。");
    reserve_output(&target, original).context("专项输出必须为原记录以外的新目录。")?;
    let id = Uuid::new_v4().to_string();
    let mut writer = Writer::create(&target, snapshot, &id)?;
    let config = &snapshot["config"];
    let mut emit = |row: &Value| writer.push(row);
    let mut timing = Value::Null;
    // CLI 取消标志是目录下持续存在的文件。限制磁盘轮询频率，首次推进和发布前仍直接检查。
    let next_poll = Cell::new(Instant::now());
    let stopping = Cell::new(false);
    let poll = || {
        let now = Instant::now();
        if now >= next_poll.get() && !stopping.get() {
            stopping.set(cancel());
            next_poll.set(now + Duration::from_millis(1));
        }
        stopping.get()
    };
    let result = if profile {
        ddea_compiler::pfc::profile(config, &poll, Some(&mut emit)).map(|(summary, stats)| {
            timing = stats;
            summary
        })
    } else if snapshot["kind"] == "llc" {
        ddea_cli::llc::unified::run(config, &poll, &mut emit)
    } else {
        ddea_compiler::pfc::run(config, &poll, &mut emit)
    };
    let flush = Instant::now();
    let manifest = writer.finish(&target, &result, stopping.get() || cancel())?;
    let flush_ms = flush.elapsed().as_secs_f64() * 1000.;
    let summary = result?;
    ensure!(
        manifest["recordComplete"] == true,
        "专项运行取消或未生成完整记录。"
    );
    let (metrics, stats) = metrics(&manifest);
    let mut reply = json!({"ok":true,"format":study::FORMAT,"kind":snapshot["kind"],"caseId":snapshot["caseId"],
        "runId":id,"status":"completed","simulated":true,"output":portable(&target),
        "metrics":metrics,"solverStats":stats,"summary":summary,"snapshotSha256":manifest["snapshotSha256"],
        "framesSha256":manifest["framesSha256"],"frames":manifest["D"]});
    if profile {
        timing["publishMs"] = flush_ms.into();
        reply["timing"] = timing;
    }
    Ok(reply)
}

fn row_hash(row: &Value) -> Result<String> {
    Ok(sha256(&serde_json::to_vec(row)?))
}

fn difference(a: &Value, b: &Value, path: &str) -> Result<Option<Value>> {
    if serde_json::to_vec(a)? == serde_json::to_vec(b)? {
        return Ok(None);
    }
    if let (Some(left), Some(right)) = (a.as_object(), b.as_object()) {
        for key in left.keys().chain(right.keys()) {
            let child = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
            if !left.contains_key(key) || !right.contains_key(key) {
                return Ok(Some(
                    json!({"path":child,"missing":if left.contains_key(key){"right"}else{"left"}}),
                ));
            }
            if let Some(v) = difference(&a[key], &b[key], &child)? {
                return Ok(Some(v));
            }
        }
    }
    if let (Some(left), Some(right)) = (a.as_array(), b.as_array()) {
        for (i, (x, y)) in left.iter().zip(right).enumerate() {
            if let Some(v) = difference(x, y, &format!("{path}/{i}"))? {
                return Ok(Some(v));
            }
        }
        return Ok(Some(
            json!({"path":path,"leftCount":left.len(),"rightCount":right.len()}),
        ));
    }
    Ok(Some(json!({"path":path,"left":a,"right":b})))
}

pub(super) fn compare(a: &Path, b: &Path) -> Result<Value> {
    let mut hashes = Vec::new();
    let left = study::read(a, &mut |row| {
        hashes.push(row_hash(row)?);
        Ok(())
    })?;
    let mut cursor = 0;
    let mut mismatch = None;
    let right = study::read(b, &mut |row| {
        if mismatch.is_none() && hashes.get(cursor) != Some(&row_hash(row)?) {
            mismatch = Some((cursor, row.clone()));
        }
        cursor += 1;
        Ok(())
    })?;
    ensure!(
        left["kind"] == right["kind"],
        "仅能逐拍比较相同类型的专项工况。"
    );
    let first = if let Some((index, row)) = mismatch {
        let mut n = 0;
        let mut found = None;
        let reread = study::read(a, &mut |other| {
            if n == index {
                found = difference(other, &row, "")?;
            }
            n += 1;
            Ok(())
        })?;
        ensure!(
            reread["manifestSha256"] == left["manifestSha256"],
            "比较过程中原记录改变。"
        );
        let mut data = found.context("未能定位改变的帧。")?;
        data["frame"] = (index + 1).into();
        Some(data)
    } else {
        difference(&left["summary"], &right["summary"], "/summary")?
    };
    let same_input = left["snapshotSha256"] == right["snapshotSha256"];
    let identical = same_input && first.is_none() && left["framesSha256"] == right["framesSha256"];
    Ok(
        json!({"ok":true,"leftCase":left["caseId"],"rightCase":right["caseId"],
        "leftRunId":left["runId"],"rightRunId":right["runId"],"frames":cursor,
        "sameInput":same_input,"identical":identical,"firstDifference":first}),
    )
}

pub(super) fn replay(record: &Path, out: &Path) -> Result<Value> {
    let m = study::read(record, &mut |_| Ok(()))?;
    let snapshot = study::input(&record.join("snapshot.json"))?;
    ensure!(
        m["snapshotSha256"] == sha256(&serde_json::to_vec(&snapshot)?),
        "重放输入已改变。"
    );
    let mut reply = run(&snapshot, out, Some(record), &|| {
        out.join("CANCEL").exists()
    })?;
    let evidence = compare(record, out)?;
    ensure!(
        evidence["identical"] == true,
        "重放与原记录不一致，首个差异为 {}",
        evidence["firstDifference"]
    );
    reply["replay"] = evidence;
    Ok(reply)
}
