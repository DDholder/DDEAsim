//! 从离线计划推导采样网格、每个任务的事件序列及观测字典，不推进任何控制状态。
use anyhow::Result;
use ddea_project::{Diagnostics, control_ticks};
use serde_json::{Value, json};
use std::collections::BTreeMap;
mod joint;
pub(crate) use joint::JointTrace;

const BLOCK_EVENTS: u64 = 8192;

fn invalid(at: &str, reason: &str) -> anyhow::Error {
    Diagnostics::one("record.invalid", at, reason).into()
}

fn limit(at: &str, reason: &str) -> anyhow::Error {
    Diagnostics::one("control.limit", at, reason).into()
}

fn ticks(v: &Value, path: &str, zero: bool) -> Result<u64> {
    v.as_f64()
        .and_then(|s| control_ticks(s).ok())
        .filter(|&t| zero || t > 0)
        .ok_or_else(|| {
            Diagnostics::one(
                "control.clock",
                path,
                if zero {
                    "相位须为非负整数皮秒，且不超出可表示范围。"
                } else {
                    "周期和结束时间须为正整数皮秒，且不超出可表示范围。"
                },
            )
            .into()
        })
}

fn seconds(tick: u64) -> f64 {
    tick as f64 / 1e12
}

struct Task {
    id: String,
    period: u64,
    phase: u64,
    microstep: u64,
    priority: i64,
    outputs: Vec<usize>,
}

struct Channel {
    id: String,
    inputs: Vec<String>,
    kind: String,
    order: Option<usize>,
}

impl Channel {
    fn dictionaries(&self, event: &Value) -> bool {
        let Some(inputs) = event["inputs"].as_object() else {
            return false;
        };
        let Some(state) = event["state"].as_object() else {
            return false;
        };
        if inputs.len() != self.inputs.len()
            || !self
                .inputs
                .iter()
                .all(|id| inputs.get(id).is_some_and(Value::is_number))
        {
            return false;
        }
        if let Some(n) = self.order {
            return state.len() == 1
                && event["state"]["x"]
                    .as_array()
                    .is_some_and(|x| x.len() == n && x.iter().all(Value::is_number));
        }
        match self.kind.as_str() {
            "UnitDelay" => state.len() == 1 && state.get("stored").is_some_and(Value::is_number),
            "PI" | "PID" => {
                let pid = self.kind == "PID";
                state.len() == if pid { 9 } else { 7 }
                    && ["error", "trial", "integral", "unclamped"]
                        .iter()
                        .all(|k| event["state"][*k].is_number())
                    && ["frozen", "reset", "enabled"]
                        .iter()
                        .all(|k| event["state"][*k].is_boolean())
                    && (!pid
                        || (event["state"]["filter"].is_number()
                            && event["state"]["derivative"].is_number()))
            }
            _ => state.is_empty(),
        }
    }
}

/// 仅依据冻结工程构建记录契约。启动者可在返回对象中另填正整数 pid。
pub fn worker(snapshot: &Value) -> Result<Value> {
    Ok(Trace::derive(snapshot)?.0)
}

/// 预算和执行白名单优先。含 ISR 的非法环只走静态编译以补充端口路径，
/// 即便编译器以后支持了该块，拒绝的图也绝不返回执行对象。
pub fn prepare_worker<T>(
    snapshot: &Value,
    compile: impl FnOnce(&Value) -> Result<T>,
) -> Result<(Value, T)> {
    let plan = match crate::trust::control::plan(snapshot) {
        Ok(plan) => plan,
        Err(denied) => {
            if let Some(plan) = crate::trust::control::interrupt_diagnostic(snapshot)
                && Trace::from_plan(&plan, &snapshot["model"]["experiment"]).is_ok()
                && let Err(error) = compile(&plan)
                && error.downcast_ref::<Diagnostics>().is_some_and(|d| {
                    d.0.first()
                        .is_some_and(|item| item.code == "control.loop_isr")
                })
            {
                return Err(error);
            }
            return Err(denied);
        }
    };
    let (info, _, _) = Trace::from_plan(&plan, &snapshot["model"]["experiment"])?;
    Ok((info, compile(&plan)?))
}

/// 宿主按最密采样区间限制单块事件量。授权失败时仅返回保守尺寸，不能代替启动校验。
pub fn block_size(snapshot: &Value) -> usize {
    if !ddea_project::control_inspection::is_unified(&snapshot["model"]) {
        return 64;
    }
    Trace::derive(snapshot).map_or(1, |(_, _, size)| size)
}

pub struct Trace {
    digest: Value,
    units: Value,
    channels: Vec<Channel>,
    recorded: Vec<usize>,
    tasks: Vec<Task>,
    interrupts: Option<Vec<u64>>,
    period: u64,
    end: u64,
    samples: u64,
    seen: u64,
    held: Vec<f64>,
}

impl Trace {
    pub fn new(snapshot: &Value, worker: &Value) -> Result<Self> {
        Self::checked(snapshot, worker, false)
    }

    /// 旧版独立控制把每个块的输出都写入采样字典。只在读取历史记录时兼容完整旧字典。
    pub fn from_record(snapshot: &Value, worker: &Value) -> Result<Self> {
        Self::checked(snapshot, worker, true)
    }

    fn checked(snapshot: &Value, worker: &Value, history: bool) -> Result<Self> {
        let (mut expected, mut trace, _) = Self::derive(snapshot)?;
        if history && worker["channels"] != expected["channels"] {
            let plan = crate::trust::control::plan(snapshot)?;
            (expected, trace, _) = Self::build(&plan, &snapshot["model"]["experiment"], true)?;
        }
        if let Some(pid) = worker
            .get("pid")
            .filter(|v| v.as_u64().is_some_and(|n| n > 0))
        {
            expected["pid"] = pid.clone();
        }
        if worker != &expected {
            return Err(invalid(
                "/worker",
                "控制计划、任务时钟或通道与冻结输入不一致。",
            ));
        }
        Ok(trace)
    }

    fn derive(snapshot: &Value) -> Result<(Value, Self, usize)> {
        let plan = crate::trust::control::plan(snapshot)?;
        let experiment = &snapshot["model"]["experiment"];
        Self::from_plan(&plan, experiment)
    }

    fn from_plan(plan: &Value, experiment: &Value) -> Result<(Value, Self, usize)> {
        Self::build(plan, experiment, false)
    }

    fn build(plan: &Value, experiment: &Value, legacy_all: bool) -> Result<(Value, Self, usize)> {
        let period = ticks(
            &experiment["samplePeriod"],
            "/experiment/samplePeriod",
            false,
        )?;
        let end = ticks(&experiment["endTime"], "/experiment/endTime", false)?;
        let samples = end.div_ceil(period) + 1;
        if samples > 1_000_001 {
            return Err(limit(
                "/experiment/samplePeriod",
                "控制记录最多允许 1000001 帧，含终点。",
            ));
        }
        let mut tasks = vec![];
        for task in plan["tasks"].as_array().unwrap() {
            let id = task["clockId"].as_str().unwrap();
            if id.len() > 128 || id.contains(char::is_control) {
                return Err(limit("/clocks", "时钟标识限 128 字节且不能含控制字符。"));
            }
            let path = format!("/clocks/{id}");
            let phase = ticks(&task["phase"], &format!("{path}/phase"), true)?;
            let period = ticks(&task["period"], &format!("{path}/period"), false)?;
            if phase >= period {
                return Err(Diagnostics::one("control.clock", path, "任务相位须小于周期。").into());
            }
            tasks.push(Task {
                id: id.to_owned(),
                period,
                phase,
                priority: task["priority"].as_i64().unwrap(),
                microstep: task["microstep"].as_u64().unwrap(),
                outputs: vec![],
            });
        }
        tasks.sort_by(|a, b| {
            (a.microstep, a.priority, &a.id).cmp(&(b.microstep, b.priority, &b.id))
        });
        let mut inputs = BTreeMap::<&str, Vec<String>>::new();
        for route in plan["routes"].as_array().unwrap() {
            let to = &route["to"];
            if let Some(block) = to["componentId"].as_str() {
                inputs
                    .entry(block)
                    .or_default()
                    .push(to["portId"].as_str().unwrap().to_owned());
            }
        }
        let observed = if legacy_all {
            None
        } else {
            ddea_project::recorded_control_outputs(plan)
        };
        let mut channels = vec![];
        let mut recorded = vec![];
        let mut dictionary = vec![];
        let mut units = json!({});
        let mut held = vec![];
        // 控制计划已按块标识排序。每个任务保留此序，避免按带后缀的通道名重排。
        for block in plan["blocks"].as_array().unwrap() {
            let name = block["id"].as_str().unwrap();
            if name.len() > 128 || name.contains(char::is_control) {
                return Err(limit(
                    "/components",
                    "控制块标识限 128 字节且不能含控制字符。",
                ));
            }
            if block["type"] == "Scope" {
                continue;
            }
            let task = tasks
                .iter_mut()
                .find(|task| block["clockId"] == task.id)
                .ok_or_else(|| invalid("/clocks", "控制块没有对应的离散任务。"))?;
            let output = block["ports"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["direction"] == "output")
                .ok_or_else(|| invalid("/components", "缺少控制块输出端口。"))?;
            let port = output["portId"]
                .as_str()
                .ok_or_else(|| invalid("/components", "缺少控制块输出端口标识。"))?;
            let id = format!("{name}.{port}");
            task.outputs.push(channels.len());
            if observed.as_ref().is_none_or(|ids| ids.contains(&id)) {
                recorded.push(channels.len());
                units[&id] = output["unit"].clone();
                dictionary.push(
                    json!({"id":id,"unit":output["unit"],"name":name,"kind":"control","side":"right"}),
                );
            }
            held.push(initial(block)?);
            let p = &block["parameters"];
            let order = match block["type"].as_str() {
                Some("StateSpace") => Some(p["a"].as_array().unwrap().len()),
                Some("TransferFn" | "TransferFunction") => Some(
                    p.get("denominator")
                        .unwrap_or(&p["den"])
                        .as_array()
                        .unwrap()
                        .len()
                        - 1,
                ),
                Some("BuckAveragePlant") => Some(2),
                _ => None,
            };
            channels.push(Channel {
                id,
                kind: block["type"].as_str().unwrap().to_owned(),
                order,
                inputs: inputs.remove(name).unwrap_or_default(),
            });
        }
        if channels.is_empty() || samples * recorded.len() as u64 > 10_000_000 {
            return Err(limit(
                "/components",
                "需要至少一个观测通道，通道数乘以帧数不得超过 10000000。",
            ));
        }
        let interrupts = plan
            .get("interruptTicks")
            .map(|v| serde_json::from_value::<Vec<u64>>(v.clone()))
            .transpose()?;
        let mut work = 0u64;
        let mut per_frame = 0u64;
        for task in &tasks {
            let (count, peak) = if let Some(times) = &interrupts {
                let mut previous = None;
                let mut n = 0;
                let mut peak = 0;
                for t in times {
                    let index = t.div_ceil(period);
                    n = if previous == Some(index) { n + 1 } else { 1 };
                    previous = Some(index);
                    peak = peak.max(n);
                }
                (times.len() as u64, peak)
            } else {
                let count = end.saturating_sub(task.phase).div_ceil(task.period);
                (count, count.min(period.div_ceil(task.period)))
            };
            // 只有外部输入的任务也会发布跨速率传输，不能用零输出规避调度预算。
            let cost = task.outputs.len().max(1) as u64;
            work = work.saturating_add(count.saturating_mul(cost));
            per_frame = per_frame.saturating_add(peak.saturating_mul(cost));
            if work > 2_000_000 || per_frame > BLOCK_EVENTS {
                return Err(limit(
                    "/clocks",
                    &format!(
                        "计入任务 {} 后，调度与记录总量超过 2000000 或每帧上界超过 8192。每个任务每拍至少计一次。",
                        task.id
                    ),
                ));
            }
        }
        let metadata = json!({"workload":"control-unified","steps":samples,"samples":samples,
            "planDigest":plan["digest"],"channels":dictionary,"samplePeriod":seconds(period),"endTime":seconds(end)});
        Ok((
            metadata,
            Self {
                digest: plan["digest"].clone(),
                units,
                channels,
                recorded,
                tasks,
                interrupts,
                period,
                end,
                samples,
                seen: 0,
                held,
            },
            (BLOCK_EVENTS / per_frame.max(1)).min(64) as usize,
        ))
    }

    /// 校验整个提交区间后再接受右值。任一事件无效时，原有连续前缀仍可使用。
    pub fn observe(&mut self, frame: &Value) -> Result<()> {
        let seq = self.seen + 1;
        let tick = (self.seen * self.period).min(self.end);
        if seq > self.samples
            || frame["s"].as_u64() != Some(seq)
            || frame["microstep"].as_u64() != Some(0)
            || frame["time"].as_f64() != Some(seconds(tick))
            || frame["units"] != self.units
            || frame.get("planDigest") != (seq == 1).then_some(&self.digest)
            || frame
                .as_object()
                .is_none_or(|m| m.len() != 6 + usize::from(seq == 1))
            || frame["values"]
                .as_object()
                .is_none_or(|m| m.len() != self.recorded.len())
        {
            return Err(invalid(
                "/waves",
                "控制帧序号、时标、摘要或字典与计划不一致。",
            ));
        }
        let events = frame["events"]
            .as_array()
            .ok_or_else(|| invalid("/waves/events", "控制事件须为数组。"))?;
        // 第一个区间只含 0，后续左开右闭。任务不在终点触发。
        let start = if seq == 1 {
            0
        } else {
            (self.seen - 1) * self.period + 1
        };
        let mut due = Vec::new();
        if let Some(times) = &self.interrupts {
            let first = times.partition_point(|&t| t < start);
            for (index, &t) in times
                .iter()
                .enumerate()
                .skip(first)
                .take_while(|&(_, t)| *t <= tick)
            {
                due.push((t, 0, index as u64));
            }
        } else {
            for (rank, task) in self.tasks.iter().enumerate() {
                if task.outputs.is_empty() {
                    continue;
                }
                let first = start.saturating_sub(task.phase).div_ceil(task.period);
                let mut next = task.phase + first * task.period;
                while next <= tick && next < self.end {
                    due.push((next, rank, (next - task.phase) / task.period));
                    next += task.period;
                }
            }
        }
        due.sort_unstable();
        let mut events = events.iter();
        let mut held = self.held.clone();
        for (time, rank, sequence) in due {
            self.observe_task(time, rank, sequence, &mut events, &mut held, 10)?;
        }
        if events.next().is_some()
            || self
                .recorded
                .iter()
                .any(|&i| frame["values"][&self.channels[i].id].as_f64() != Some(held[i]))
        {
            return Err(invalid(
                "/waves",
                "控制帧有额外事件，或采样值与事件右值不一致。",
            ));
        }
        self.held = held;
        self.seen = seq;
        Ok(())
    }

    fn observe_task<'a>(
        &self,
        time: u64,
        rank: usize,
        sequence: u64,
        events: &mut impl Iterator<Item = &'a Value>,
        held: &mut [f64],
        fields: usize,
    ) -> Result<()> {
        let task = &self.tasks[rank];
        for &index in &task.outputs {
            let channel = &self.channels[index];
            let invalid_event = || {
                invalid(
                    "/waves/events",
                    &format!(
                        "任务 {} 在 {time} ps 的 {} 事件与计划或上一拍不一致。",
                        task.id, channel.id
                    ),
                )
            };
            let event = events.next().ok_or_else(invalid_event)?;
            if event.as_object().is_none_or(|m| m.len() != fields)
                || event["source"] != channel.id
                || event["tick"].as_u64() != Some(time)
                || event["eventTime"].as_f64() != Some(seconds(time))
                || event["clockId"] != task.id
                || event["sequence"].as_u64() != Some(sequence)
                || event["microstep"].as_u64() != Some(task.microstep)
                || event["left"].as_f64() != Some(held[index])
                || !channel.dictionaries(event)
            {
                return Err(invalid_event());
            }
            held[index] = event["right"].as_f64().ok_or_else(invalid_event)?;
        }
        Ok(())
    }
}

// 首次触发前的保持值由计划指定，后续只校验已提交事件的左右侧连续性。
fn initial(block: &Value) -> Result<f64> {
    let p = &block["parameters"];
    let initial = p["initial"].as_f64().unwrap_or(0.0);
    match block["type"].as_str() {
        Some("BuckAveragePlant") => Ok(p["vin"].as_f64().unwrap() * p["duty"].as_f64().unwrap()),
        Some("UnitDelay" | "ZOH" | "Hold") => Ok(p["initialValue"].as_f64().unwrap_or(initial)),
        Some("PI" | "PID") => {
            let min = p
                .get("min")
                .unwrap_or(&p["lowerLimit"])
                .as_f64()
                .unwrap_or(0.05);
            let max = p
                .get("max")
                .unwrap_or(&p["upperLimit"])
                .as_f64()
                .unwrap_or(0.95);
            let base = p["bias"].as_f64().unwrap_or(0.5)
                + p["initialIntegral"].as_f64().unwrap_or(initial);
            if min >= max || !base.is_finite() {
                return Err(invalid("/components", "控制器上下限或初值无效。"));
            }
            Ok(base.clamp(min, max))
        }
        _ => Ok(initial),
    }
}
