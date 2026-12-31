//! 只读接入 P4 发布的器件记录。不执行网表，不从当前工程或样例补齐缺项。
use super::{OPEN_LOOP_REPLAY_LABEL, payload};
use anyhow::{Context, Result, ensure};
use ddea_project::{BuckLoad, BuckTiming, local_root, read_json};
use ddea_runtime::{switching, window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, absolute};

/// 字段存在即为显式导入，空值、错误路径和未完成记录也必须在这里终止。
pub(super) fn requested(request: &Value, replay: bool) -> Option<Value> {
    if request.get("recordPath").is_none() && request.get("expectedRunId").is_none() {
        return None;
    }
    let mut manifest = Value::Null;
    let kind = if replay { "shortWindow" } else { "dpt" };
    let mut result = load(request, replay, &mut manifest).unwrap_or_else(|err| {
        let cancelled = manifest["status"] == "cancelled";
        let status = if cancelled { "cancelled" } else { "failed" };
        let id = manifest["runId"].as_str().unwrap_or("l2-record-error");
        json!({
            "runId":id, "status":status, "ok":false, "reason":manifest["reason"],
            "windowStart":0, "windowEnd":0, "preRunS":0, "convergenceStatus":status,
            "modelSource":"none", "metrics":null,
            "dataset":{"schemaVersion":"1.0", "fixtureId":id, "signals":[], "events":[]},
            "diagnostics":[payload::diag_item("error", if cancelled {"l2.record_cancelled"} else {"l2.record_invalid"},
                &err.to_string(), "/recordPath")]
        })
    });
    result["kind"] = json!(kind);
    result["source"] = json!("p4");
    result["openLoopReplay"] = json!(replay);
    result["openLoopLabel"] = json!(OPEN_LOOP_REPLAY_LABEL);
    Some(result)
}

fn load(request: &Value, replay: bool, manifest: &mut Value) -> Result<Value> {
    let raw = text(&request["recordPath"]).context("请指定 P4 记录目录或 manifest.json")?;
    let path = absolute(Path::new(raw)).context("无法解析 P4 记录路径")?;
    ensure!(local_root(&path), "只允许读取本机 P4 记录");
    let dir = if path.is_dir() {
        path.as_path()
    } else {
        ensure!(
            path.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("manifest.json")),
            "请指定有效的 P4 记录目录或 manifest.json"
        );
        path.parent().context("找不到 P4 记录目录")?
    };
    *manifest = read_json(dir.join("manifest.json")).context("无法读取 P4 终态清单")?;
    let m = &*manifest;
    ensure!(
        m["format"] == "ddea.l2/1" && text(&m["runId"]).is_some(),
        "无效的 ddea.l2/1 记录或运行标识"
    );
    if let Some(expected) = request.get("expectedRunId") {
        ensure!(expected == &m["runId"], "P4 运行标识与所选工况不符");
    }
    ensure!(
        m["status"] != "cancelled",
        "P4 求解已取消，不能使用残留波形"
    );
    ensure!(
        m["ok"] == true && m["status"] == "completed",
        "P4 求解失败或记录未完成，不能使用残留波形"
    );
    ensure!(
        m["openLoop"] == replay,
        "P4 记录类型与所选入口不符，请区分双脉冲和开环短窗"
    );
    let sw = check_device(m, replay)?;
    let wave = read_json(dir.join("waves.json")).context("无法读取 P4 观察波形 waves.json")?;
    ensure!(
        wave["openLoop"] == replay
            && wave["timeBase"] == if replay { "L1" } else { "transient" }
            && ["timeBase", "units", "solver", "process", "initialization"]
                .iter()
                .all(|k| m[*k] == wave[*k]),
        "P4 波形的时基、单位、求解进程或初态与终态清单不符"
    );
    let ts = wave["timeS"].as_array().context("P4 波形缺少时间轴")?;
    ensure!(
        sw == wave.get("vswV").is_some() && sw == wave["units"].get("vswV").is_some(),
        "P4 的 Vsw 探针声明、单位和采样列不一致"
    );
    ensure!(
        (2..=1_000_000).contains(&ts.len())
            && m["samples"] == ts.len()
            && wave["units"]["timeS"] == "s",
        "P4 采样点数或时间单位错误"
    );
    let metrics = &m["metrics"];
    let measured = switching::measure(&wave, &metrics["windows"])
        .context("P4 时间戳、波形采样或积分窗口无效")?;
    ensure!(
        measured == *metrics,
        "P4 波形复算的峰值、斜率或开关能量与终态清单不符"
    );
    let windows = metrics["windows"].as_array().unwrap(); // measure 已验证为数组。
    let start = number(&ts[0])?;
    let end = number(&ts[ts.len() - 1])?;
    if replay {
        check_replay(m, &wave, start, end)?;
    } else {
        ensure!(
            start >= 0.
                && m["replay"].is_null()
                && m["initialization"].is_null()
                && number(&m["diff"]["observationStartS"])? == 0.
                && windows.len() == 2
                && windows[0]["kind"] == "off"
                && windows[1]["kind"] == "on"
                && number(&windows[0]["endS"])? <= number(&windows[1]["startS"])?,
            "双脉冲必须记录首次关断与第二次开通的完整积分窗"
        );
    }
    let diff = &m["diff"];
    let drive = &diff["drive"];
    let par = &diff["parasitics"];
    let model = &m["model"]["path"];
    let interval = |kind: &str| {
        let mut matched = windows.iter().filter(|w| w["kind"] == kind);
        let w = matched.next()?;
        matched
            .next()
            .is_none()
            .then(|| json!([w["startS"], w["endS"]]))
    };
    let mut result = json!({
        "runId":m["runId"], "status":"completed", "ok":true, "evidence":m,
        "windowStart":start, "windowEnd":end, "preRunS":diff["observationStartS"],
        "convergenceStatus":m["model"]["convergence"], "modelSource":model, "diagnostics":[],
        "metrics":{
            "vdsPeakV":metrics["vdsPeakV"], "dvDtVPerNs":number(&metrics["maxAbsDvDtVPerS"])? * 1e-9,
            "diDtAPerNs":number(&metrics["maxAbsDiDtAPerS"])? * 1e-9,
            "eOnJ":metrics["eOnJ"], "eOffJ":metrics["eOffJ"], "tOnWindow":interval("on"), "tOffWindow":interval("off"),
            "tempC":diff["temperatureC"], "rgOnOhm":drive["resistanceOhm"], "rgOffOhm":drive["resistanceOhm"],
            "vgsOnV":drive["highV"], "vgsOffV":drive["lowV"], "modelSource":model,
            "parasiticPolicy":format!("漏极电感 {} / 并联电容 {}", par["drainL"]["policy"].as_str().unwrap(), par["shuntC"]["policy"].as_str().unwrap())
        },
        "dataset":{"schemaVersion":"1.0", "fixtureId":m["runId"], "timescale":{"timeUnit":"s", "tickSeconds":1e-9}, "events":[]}
    });
    let mut signals = vec![];
    for (key, name, unit) in [
        ("vdsV", "Vds", "V"),
        ("idsA", "Ids", "A"),
        ("vgsV", "Vgs", "V"),
        ("iLA", "iL", "A"),
        ("voutV", "Vout", "V"),
        ("vswV", "Vsw", "V"),
    ] {
        if (!replay && matches!(key, "iLA" | "voutV")) || (!sw && key == "vswV") {
            continue;
        }
        let values = wave[key].as_array().context("缺少 P4 观察波形")?;
        ensure!(
            wave["units"][key] == unit
                && values.len() == ts.len()
                && values.iter().all(Value::is_number),
            "P4 波形 {key} 的单位、样本数或数值无效"
        );
        let mut signal = json!({"descriptor":{"id":key, "name":name, "unit":unit, "kind":"analog",
            "quantity":if unit == "V" {"voltage"} else {"current"}}, "rawSampleCount":ts.len()});
        signal["samples"] = Value::Array(
            ts.iter()
                .zip(values)
                .map(|(t, v)| json!({"time":t,"value":v,"side":"continuous"}))
                .collect(),
        );
        signals.push(signal);
    }
    result["dataset"]["signals"] = Value::Array(signals);
    Ok(result)
}

fn number(v: &Value) -> Result<f64> {
    v.as_f64().context("P4 终态清单缺少有效数值")
}

fn text(v: &Value) -> Option<&str> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn check_device(m: &Value, replay: bool) -> Result<bool> {
    let model = &m["model"];
    let process = &m["process"];
    ensure!(
        text(&m["solver"]).is_some_and(|s| s.starts_with("ngspice-"))
            && process["exitCode"] == 0
            && process["interrupted"].is_null()
            && [
                &model["sha256"],
                &process["librarySha256"],
                &process["netlistSha256"]
            ]
            .into_iter()
            .all(|h| text(h)
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())))
            && text(&model["path"]).is_some()
            && text(&model["subcircuit"]).is_some()
            && model["syntax"] == "validated"
            && model["convergence"] == "converged"
            && model["calibration"] == "unverified",
        "P4 模型、求解器或收敛证据无效；当前版本仅支持未经实物校准的模型"
    );
    let d = &m["diff"];
    let (topology, source, port) = if replay {
        ("buckHighSide", "sw", "bus")
    } else {
        ("doublePulseLowSide", "0", "sw")
    };
    let sw = d["probes"].get("Vsw").is_some();
    let mut probes = json!({"Vds":"D-S","Ids":"into D via Vsense","Vgs":"G-S"});
    if sw {
        probes["Vsw"] = json!("SW-0");
    }
    ensure!(
        text(&d["componentId"]).is_some()
            && d["openLoop"] == replay
            && d["topology"] == topology
            && model["pins"] == json!(["D", "G", "S"])
            && d["pins"] == json!({"D":"d","G":"g","S":source})
            && d["probes"] == probes,
        "P4 拓扑、引脚或探针方向不符"
    );
    let drive = &d["drive"];
    ensure!(
        drive["reference"] == "S"
            && number(&drive["resistanceOhm"])? > 0.
            && number(&drive["highV"])? > number(&drive["lowV"])?
            && number(&drive["riseS"])? > 0.
            && number(&drive["fallS"])? > 0.
            && (-100.0..=250.).contains(&number(&d["temperatureC"])?),
        "P4 驱动参考、阻值、电平、边沿或温度错误"
    );
    let l = &d["parasitics"]["drainL"];
    let c = &d["parasitics"]["shuntC"];
    let loop_r = d["parasitics"].get("loopResistanceOhm");
    if model["subcircuit"] == "CSD18543Q3A" || model["origin"] == "TI SLPM286" || loop_r.is_some() {
        ensure!(
            sw && loop_r.and_then(Value::as_f64) == Some(0.005)
                && d["parasitics"]["padCapacitancePerDeviceF"].as_f64() == Some(8e-12)
                && number(&d["busV"])? > 0.
                && number(&d["busV"])? < 60.
                && number(&d["temperatureC"])? == 25.
                && model["origin"] == "TI SLPM286"
                && model["subcircuit"] == "CSD18543Q3A"
                && model["version"] == "1.00"
                && model["adapter"] == "bsim3-vds/1"
                && model["sha256"] == ddea_runtime::device::SLPM286_SHA256,
            "TI 器件记录缺少 Vsw 探针、原件标识不符或换流条件无效"
        );
    }
    let lead = if l["policy"] == "keep" {
        "lead"
    } else if loop_r.is_some() {
        "trace"
    } else {
        port
    };
    ensure!(
        (l["policy"] == "keep" || l["policy"] == "short")
            && (c["policy"] == "keep" || c["policy"] == "open")
            && number(&l["valueH"])? > 0.
            && number(&c["valueF"])? > 0.
            && d["foldedDrain"]
                == json!({"external":port,"sensePositive":lead,"senseNegative":"d"}),
        "P4 寄生或折叠网络错误"
    );
    Ok(sw)
}

fn check_replay(m: &Value, wave: &Value, start: f64, end: f64) -> Result<()> {
    let r = &m["replay"];
    let init = &m["initialization"];
    let pre = number(&r["preRunSeconds"])?;
    let origin = number(&r["originSeconds"])?;
    ensure!(
        r["openLoop"] == true
            && r["side"] == "right"
            && text(&r["source"]["runId"]).is_some()
            && text(&r["source"]["digest"]).is_some()
            && m["diff"]["componentId"] == "Q1"
            && m["diff"]["initial"]["mappedL1"] == r["initial"]
            && pre > 0.
            && pre == number(&m["diff"]["observationStartS"])?
            && origin >= 0.
            && (origin + pre - start).abs() <= 1e-15
            && (number(&r["startSeconds"])? - start).abs() <= 1e-15
            && (number(&r["endSeconds"])? - end).abs() <= number(&r["durationSeconds"])? * 1e-9,
        "P4 短窗来源、预运行或 L1 观察时标错误"
    );
    ensure!(
        init["method"] == "pre-run" && init["preRunVerified"] == true,
        "P4 预运行初态未校验"
    );
    if r["source"]["engine"] == "circuit-l1/1" {
        check_continuous(r, &m["metrics"]["windows"])?;
    } else {
        check_gate_clock(r, &m["metrics"]["windows"])?;
    }
    for (key, target, error) in [
        ("iLA", "iL", "currentErrorA"),
        ("voutV", "vout", "voltageErrorV"),
    ] {
        let delta = (number(&wave[key][0])? - number(&r["startState"][target])?).abs();
        ensure!(
            delta == number(&init[error])?
                && delta <= number(&r["tolerances"][key])?
                && delta <= 0.1,
            "P4 预运行初态 {key} 超差或与波形不符"
        );
    }
    Ok(())
}

// G1 的门极事件存储绝对 tick 和相对预运行起点的秒值，能量窗则已映射回 L1。
fn check_gate_clock(r: &Value, windows: &Value) -> Result<()> {
    let tick = |v: &Value| {
        v.as_u64()
            .filter(|&t| t <= BuckTiming::MAX_TICK)
            .context("无效的 G1 时钟计数")
    };
    let seconds = |t: u64| t as f64 * BuckTiming::TICK_SECONDS;
    let origin = tick(&r["originTick"])?;
    let start = tick(&r["startTick"])?;
    let end = tick(&r["endTick"])?;
    ensure!(
        origin < start
            && start < end
            && tick(&r["preRunTicks"])? == start - origin
            && number(&r["tickSeconds"])? == BuckTiming::TICK_SECONDS
            && [
                ("originSeconds", origin),
                ("startSeconds", start),
                ("endSeconds", end),
                ("durationSeconds", end - origin),
                ("preRunSeconds", start - origin)
            ]
            .iter()
            .all(|(name, t)| r[name]
                .as_f64()
                .is_some_and(|s| (s - seconds(*t)).abs() < 1e-15)),
        "P4 短窗的 L1 时钟与记录不符"
    );
    let initial = &r["initial"];
    ensure!(
        ["busV", "inductanceH", "capacitanceF", "loadOhm"]
            .iter()
            .all(|&key| initial[key].as_f64().is_some_and(|v| v > 0.)),
        "P4 短窗的母线、储能元件或负载无效"
    );
    // 旧版离线 P4 记录仅有映射值，不从当前工程推测其工况。新记录须整组复核。
    let source = &r["source"];
    if ["loads", "switchId", "endTick"]
        .iter()
        .any(|&key| source.get(key).is_some())
    {
        let loads =
            Vec::<BuckLoad>::deserialize(&source["loads"]).context("P4 缺少有效的源负载记录")?;
        ensure!(
            text(&source["switchId"]).is_some()
                && end <= tick(&source["endTick"])?
                && number(&initial["loadOhm"])? == window::load_ohms(&loads, origin, end)?,
            "P4 短窗的源开关、停止时间或等效负载与记录不符"
        );
    }
    check_edges(
        r,
        windows,
        seconds(origin),
        seconds(start),
        seconds(end),
        |edge| {
            let t = tick(&edge["tick"])?;
            ensure!(
                t > origin && (number(&edge["time"])? - seconds(t - origin)).abs() < 1e-15,
                "P4 门极沿刻度与相对时间不符"
            );
            Ok(seconds(t))
        },
    )
}

// 连续门极事件可能落在提交点之间。只允许两种时间计算顺序造成的末位差。
pub(super) fn check_continuous(r: &Value, windows: &Value) -> Result<()> {
    let source = &r["source"];
    let initial = &r["initial"];
    let count = source["endCommit"].as_u64().context("缺少 L1 总提交数")?;
    let period = number(&source["samplePeriod"])?;
    let stop = number(&source["endSeconds"])?;
    let same = |a: f64, b: f64| (a - b).abs() <= 32. * f64::EPSILON * a.abs().max(b.abs());
    ensure!(
        (3..=(1u64 << 53)).contains(&count)
            && source["S"] == count
            && source["D"] == count
            && period > 0.
            && stop > (count - 2) as f64 * period
            && (stop <= (count - 1) as f64 * period || same(stop, (count - 1) as f64 * period))
            && [
                "switchId",
                "inductorId",
                "capacitorId",
                "loadId",
                "switchType"
            ]
            .iter()
            .all(|&k| text(&source[k]).is_some())
            && ["busV", "inductanceH", "capacitanceF", "loadOhm"]
                .iter()
                .all(|&k| initial[k].as_f64().is_some_and(|x| x > 0.))
            && initial["loadOhm"] == source["loadOhm"]
            && initial["gateLeft"].as_u64().is_some_and(|v| v <= 1)
            && [
                "originTick",
                "startTick",
                "endTick",
                "tickSeconds",
                "preRunTicks"
            ]
            .iter()
            .all(|&k| r.get(k).is_none()),
        "通用 L1 的提交计数、器件或时钟与短窗不符"
    );
    let boundary = |key: &str| -> Result<f64> {
        let seq = r[format!("{key}Commit")]
            .as_u64()
            .filter(|&n| n > 0 && n <= count)
            .context("无效的短窗提交号")?;
        let t = number(&r[format!("{key}Seconds")])?;
        let expected = if seq == count {
            stop
        } else {
            (seq - 1) as f64 * period
        };
        ensure!(same(t, expected), "短窗边界与 L1 提交时刻不符");
        Ok(t)
    };
    let (origin, start, end) = (boundary("origin")?, boundary("start")?, boundary("end")?);
    ensure!(
        origin < start
            && start < end
            && start - origin == number(&r["preRunSeconds"])?
            && end - origin == number(&r["durationSeconds"])?,
        "通用 L1 的预运行或观察时长错误"
    );
    check_edges(r, windows, origin, start, end, |edge| {
        let t = number(&edge["eventTime"])?;
        let relative = if same(t, end) {
            end - origin
        } else {
            t - origin
        };
        ensure!(
            edge.get("tick").is_none() && number(&edge["time"])? == relative,
            "连续门极事件的相对时间错误"
        );
        Ok(if same(t, start) {
            start
        } else if same(t, end) {
            end
        } else {
            t
        })
    })
}

fn check_edges(
    r: &Value,
    windows: &Value,
    origin: f64,
    start: f64,
    end: f64,
    event_time: impl Fn(&Value) -> Result<f64>,
) -> Result<()> {
    let mut gate = r["initial"]["gate"].as_u64().context("缺少初始门极状态")?;
    ensure!(gate <= 1, "P4 预运行起点门极不是二值电平");
    let mut sides = (gate, gate);
    let mut last = origin;
    let edges = r["gates"].as_array().context("缺少 P4 门极沿记录")?;
    let mut windows = windows
        .as_array()
        .context("缺少 P4 能量窗")?
        .iter()
        .peekable();
    for edge in edges {
        let t = event_time(edge)?;
        ensure!(
            t > last && t <= end && edge["left"] == gate && edge["right"] == 1 - gate,
            "P4 门极沿时间戳或左右极限错误"
        );
        last = t;
        gate = 1 - gate;
        if t < start {
            sides = (gate, gate);
        } else if t == start {
            sides = (1 - gate, gate);
        }
        if let Some(w) = windows.peek()
            && number(&w["startS"])? <= t
            && t < number(&w["endS"])?
        {
            ensure!(
                w["kind"] == if gate == 1 { "on" } else { "off" },
                "P4 能量窗与门极方向不符"
            );
            windows.next();
        }
    }
    ensure!(
        windows.next().is_none()
            && r["startState"]["gateLeft"] == sides.0
            && r["startState"]["gate"] == sides.1,
        "P4 能量窗或观察起点与门极沿不符"
    );
    Ok(())
}

#[cfg(test)]
#[path = "l2_record_tests.rs"]
mod tests;
