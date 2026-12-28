//! 从已校验的联合记录提取本地端口序列，在新的独立工作进程复算同一实例。
use super::*;
use anyhow::ensure;
use ddea_project::{Project, prepare_input};

#[derive(Default)]
struct Reference {
    initial: Value,
    rows: Vec<Value>,
    events: Vec<[u8; 32]>,
    samples: usize,
    interrupts: Vec<u64>,
}

fn capture(frames: &mut dyn Iterator<Item = Value>, id: &str) -> Result<Reference> {
    let mut reference = Reference::default();
    let mut previous = Value::Null;
    let mut last = None;
    let path = json!([id]);
    for frame in frames {
        for e in frame["events"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["path"] == path)
        {
            let tick = e["tick"].as_u64().context("缺少实际控制拍的时刻。")?;
            if e["source"] == "control.sample" {
                ensure!(
                    last.is_none_or(|t| t < tick),
                    "控制输入采样时刻未严格递增。"
                );
                let inputs = e["inputs"].as_object().context("控制拍没有端口值。")?;
                if e.get("hardwareTick").is_some() {
                    ensure!(
                        reference.interrupts.len() == reference.samples
                            && reference.samples < 100_000,
                        "硬件中断回放时标不完整，或超出十万次触发预算。"
                    );
                    reference.interrupts.push(tick);
                } else {
                    ensure!(reference.interrupts.is_empty(), "硬件中断记录缺少时标。");
                }
                let mut values = json!({});
                for (port, value) in inputs {
                    if value != &previous[port] {
                        values[port] = value.clone();
                    }
                }
                if last.is_none() {
                    reference.initial = json!({});
                    for (key, v) in inputs {
                        reference.initial[key] = json!({"initial":v});
                    }
                } else if !values.as_object().unwrap().is_empty() {
                    ensure!(
                        reference.rows.len() < 100_000,
                        "输入变化超过独立控制的十万行预算。"
                    );
                    reference
                        .rows
                        .push(json!({"time":tick as f64 / 1e12,"values":values}));
                }
                last = Some(tick);
                previous = e["inputs"].clone();
                reference.samples += 1;
            } else if e.get("clockId").is_some() {
                ensure!(last == Some(tick), "控制块事件与输入采样时刻不一致。");
                let mut event = e.clone();
                event.as_object_mut().unwrap().remove("path");
                reference.events.push(trace_digest(std::iter::once(event)));
            }
        }
    }
    ensure!(
        reference.samples > 0 && !reference.events.is_empty(),
        "所选实例没有可重放的离散控制拍。"
    );
    Ok(reference)
}

pub(super) fn run(
    record: &Path,
    out: &Path,
    root: &Path,
    manifest: &Value,
    snapshot: &Value,
    id: &str,
) -> Reply {
    let invalid = |e| Failure::from_error(3, record, "record.invalid", e);
    let model = &snapshot["model"];
    let exp = &model["experiment"];
    if !ddea_record::is_circuit_l1(snapshot) || exp["workload"]["mode"] != "unified" {
        return Err(Failure::new(
            3,
            record,
            "record.invalid",
            "/experiment",
            "请选择含实际端口采样的联合控制记录。",
        ));
    }
    let plan = instance_plan(snapshot).map_err(invalid)?;
    let instance = plan
        .instances
        .iter()
        .skip(1)
        .find(|instance| {
            instance.path == id && model["templates"][&instance.source]["kind"] == "control"
        })
        .ok_or_else(|| {
            Failure::new(
                2,
                record,
                "control.instance",
                "/instances",
                "未找到指定的控制实例。",
            )
        })?;
    let frozen = verify_record_with(record, manifest, snapshot, |frames| capture(frames, id))
        .map_err(invalid)?
        .map_err(invalid)?;
    let mut document = model["templates"][&instance.source].clone();
    if let Some(params) = document["parameters"].as_array_mut() {
        for p in params {
            let name = p["parameterId"].as_str().unwrap_or_default();
            if let Some(value) = instance.effective.parameters.get(name) {
                p["default"] = json!(value);
            }
        }
    }
    let mut experiment = json!({"workload":{"kind":"control-unified"},"samplePeriod":exp["samplePeriod"],
        "endTime":exp["endTime"],"inputSequence":frozen.rows});
    if frozen.initial.as_object().is_some_and(|o| !o.is_empty()) {
        experiment["inputs"] = frozen.initial;
    }
    if !frozen.interrupts.is_empty() {
        experiment["interruptTicks"] = json!(frozen.interrupts);
    }
    document["experiment"] = experiment;
    let project = Project {
        source: root.join("control-replay.ddea"),
        document,
    };
    let (_, standalone) = prepare_input(&project).map_err(invalid)?;
    let mut result = execute(
        &standalone,
        root,
        out,
        record,
        Some(&Replay::Instance(frozen.events)),
        None,
    )?;
    result["sourceRunId"] = manifest["runId"].clone();
    result["sourcePlanDigest"] = manifest["worker"]["planDigest"].clone();
    result["instanceId"] = id.into();
    result["samples"] = frozen.samples.into();
    Ok(result)
}
