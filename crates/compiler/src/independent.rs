//! 独立控制时间轴。采样记录只读取已发布的值，绝不驱动任务时钟。
use anyhow::{Result, ensure};
use ddea_control::unified::Machine;
use ddea_project::{Diagnostics, control_ticks};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

type Inputs = BTreeMap<String, f64>;
const SCALE: f64 = 1e12;

fn invalid(at: &str, reason: &str) -> anyhow::Error {
    Diagnostics::one("control.input", at, reason).into()
}

fn issue(message: String) -> anyhow::Error {
    let code = message
        .split([' ', ':', '：'])
        .next()
        .filter(|c| {
            c.starts_with("control.")
                && c.bytes()
                    .all(|b| b.is_ascii_lowercase() || matches!(b, b'_' | b'.'))
        })
        .unwrap_or("control.execution");
    Diagnostics::one(code, "/components", &message).into()
}

#[derive(Clone)]
struct Stimulus {
    current: Inputs,
    changes: VecDeque<(u64, Inputs)>,
}

impl Stimulus {
    fn compile(model: &Value, end: u64) -> Result<Self> {
        let experiment = &model["experiment"];
        let mut current = Inputs::new();
        let mut types = BTreeMap::new();
        for p in model["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["direction"] == "input")
        {
            let id = p["portId"]
                .as_str()
                .ok_or_else(|| invalid("/ports", "工程输入缺少端口标识。"))?;
            let initial = &experiment["inputs"][id]["initial"];
            let value = initial
                .as_f64()
                .or_else(|| initial.get(0)?.as_f64())
                .filter(|x| x.is_finite())
                .ok_or_else(|| {
                    invalid(
                        "/experiment/inputs",
                        &format!("端口 {id} 需要有限的标量初值。"),
                    )
                })?;
            current.insert(id.to_string(), value);
            types.insert(id, p["dtype"].as_str().unwrap_or_default());
        }
        let mut changes = VecDeque::new();
        if let Some(rows) = experiment.get("inputSequence") {
            let rows = rows
                .as_array()
                .filter(|rows| rows.len() <= 100_000)
                .ok_or_else(|| {
                    invalid(
                        "/experiment/inputSequence",
                        "输入序列须为不超过 100000 行的数组。",
                    )
                })?;
            for (index, row) in rows.iter().enumerate() {
                let at = format!("/experiment/inputSequence/{index}");
                let t = row["time"]
                    .as_f64()
                    .and_then(|t| control_ticks(t).ok())
                    .filter(|t| *t < end && changes.back().is_none_or(|(last, _)| t > last))
                    .ok_or_else(|| {
                        invalid(
                            &format!("{at}/time"),
                            "激励时间须按整数皮秒严格递增，且在 [0,T) 内。",
                        )
                    })?;
                let fields = row["values"]
                    .as_object()
                    .filter(|v| !v.is_empty() && row.as_object().is_some_and(|r| r.len() == 2))
                    .ok_or_else(|| invalid(&at, "激励行仅包含时间和非空端口值表。"))?;
                let mut values = Inputs::new();
                for (key, value) in fields {
                    let valid = match types.get(key.as_str()).copied() {
                        Some("double") => value.as_f64().is_some_and(f64::is_finite),
                        Some("float") => value.as_f64().is_some_and(|v| (v as f32).is_finite()),
                        Some("int32_t") => value.as_i64().is_some_and(|n| i32::try_from(n).is_ok()),
                        Some("uint8_t") => value.as_u64().is_some_and(|n| u8::try_from(n).is_ok()),
                        _ => false,
                    };
                    if !valid {
                        return Err(invalid(
                            &format!("{at}/values"),
                            &format!("端口 {key} 未声明或值不符合输入类型。"),
                        ));
                    }
                    values.insert(key.clone(), value.as_f64().unwrap());
                }
                changes.push_back((t, values));
            }
        }
        Ok(Self { current, changes })
    }

    fn at(&mut self, tick: u64) -> &Inputs {
        while self.changes.front().is_some_and(|(t, _)| *t <= tick) {
            let (_, patch) = self.changes.pop_front().unwrap();
            self.current.extend(patch);
        }
        &self.current
    }
}

/// 编译期间不处理零时刻，也不通过原生接口调用用户代码。
pub struct Independent {
    machine: Machine,
    interrupts: Option<VecDeque<(u64, u64)>>,
    stimulus: Stimulus,
    next_sample: u64,
    period: u64,
    end: u64,
    digest: Value,
    units: Value,
    done: bool,
}

impl Independent {
    pub fn compile(snapshot: &Value, plan: &Value) -> Result<Self> {
        let model = &snapshot["model"];
        if !ddea_project::control_inspection::is_unified(model)
            || model["kind"] != "control"
            || model.get("templates").is_some()
            || plan["mode"] != "unified"
        {
            return Err(Diagnostics::one(
                "control.unavailable",
                "/experiment/workload/kind",
                "当前独立控制执行器只接受显式单根控制实验。",
            )
            .into());
        }
        if plan["requiresTrust"] == true {
            return Err(Diagnostics::one(
                "trust.denied",
                "/components",
                "原生模块需要独立授权，无法作为内置控制块执行。",
            )
            .into());
        }
        let seconds = |key: &str| {
            model["experiment"][key]
                .as_f64()
                .and_then(|v| control_ticks(v).ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| {
                    invalid(
                        &format!("/experiment/{key}"),
                        "请输入能以整数皮秒表示的正时间。",
                    )
                })
        };
        let period = seconds("samplePeriod")?;
        let end = seconds("endTime")?;
        let stimulus = Stimulus::compile(model, end)?;
        let machine = Machine::compile(plan).map_err(issue)?;
        let interrupts = if let Some(times) = plan.get("interruptTicks") {
            let invalid_time = || {
                invalid(
                    "/experiment/interruptTicks",
                    "缺少合法的实际触发时刻或名义周期。",
                )
            };
            let nominal = plan["tasks"][0]["period"]
                .as_f64()
                .and_then(|v| control_ticks(v).ok())
                .ok_or_else(invalid_time)?;
            let mut queue = VecDeque::new();
            let mut previous = None;
            for v in times.as_array().ok_or_else(invalid_time)? {
                let t = v
                    .as_u64()
                    .filter(|&t| t < end && previous.is_none_or(|p| t > p))
                    .ok_or_else(invalid_time)?;
                queue.push_back((t, previous.map_or(nominal, |p| t - p)));
                previous = Some(t);
            }
            Some(queue)
        } else {
            None
        };
        let observed = ddea_project::recorded_control_outputs(plan);
        let mut units = json!({});
        for b in plan["blocks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] != "Scope")
        {
            let output = b["ports"]
                .as_array()
                .and_then(|p| p.iter().find(|p| p["direction"] == "output"))
                .ok_or_else(|| invalid("/components", "找不到控制块的标量输出。"))?;
            let id = b["id"]
                .as_str()
                .ok_or_else(|| invalid("/components", "控制块缺少标识。"))?;
            let port = output["portId"]
                .as_str()
                .ok_or_else(|| invalid("/components", "控制块缺少输出端口标识。"))?;
            let key = format!("{id}.{port}");
            if observed.as_ref().is_none_or(|ids| ids.contains(&key)) {
                units[key] = output["unit"].clone();
            }
        }
        Ok(Self {
            machine,
            interrupts,
            stimulus,
            next_sample: 0,
            period,
            end,
            digest: plan["digest"].clone(),
            units,
            done: false,
        })
    }

    /// 仅工作进程使用。任意一次触发失败即终止当前作业，未完成帧绝不发布。
    pub fn step(&mut self) -> Result<Value> {
        ensure!(!self.done, "独立控制已到终点。");
        let tick = self
            .next_sample
            .checked_mul(self.period)
            .ok_or_else(|| invalid("/experiment/endTime", "记录时间溢出。"))?
            .min(self.end);
        let mut events = vec![];
        if let Some(queue) = &mut self.interrupts {
            while let Some((t, dt)) = queue.front().copied().filter(|&(t, _)| t <= tick) {
                let mut group = self
                    .machine
                    .fire_interrupt(t, dt, self.stimulus.at(t))
                    .map_err(issue)?;
                events.append(&mut group);
                queue.pop_front();
            }
        } else {
            while let Some(t) = self
                .machine
                .next_tick()
                .filter(|&t| t <= tick && t < self.end)
            {
                let mut group = self.machine.fire(t, self.stimulus.at(t)).map_err(issue)?;
                ensure!(
                    self.machine.next_tick().is_none_or(|n| n > t),
                    "控制任务未推进时间。"
                );
                events.append(&mut group);
            }
        }
        self.next_sample += 1;
        self.done = tick == self.end;
        let mut values = self.machine.values();
        values.retain(|name, _| self.units.get(name).is_some());
        let mut result = json!({"s":self.next_sample,"time":tick as f64 / SCALE,
            "microstep":0,"values":values,"units":self.units,"events":events});
        if self.next_sample == 1 {
            result["planDigest"] = self.digest.clone();
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uc14_buck_output_uses_declared_port_id_and_unit() -> Result<()> {
        let snapshot = ddea_project::lock_project(&ddea_project::Project {
            source: "平均对象.ddea".into(),
            document: json!({
                "schemaVersion":"1.0","interfaceVersion":"1.0","projectId":"plant","kind":"control",
                "clocks":[{"clockId":"sample","period":1e-5}],"ports":[],
                "components":[
                    {"id":"u","type":"Constant","clockId":"sample","value":0.5},
                    {"id":"buck","type":"BuckAveragePlant","clockId":"sample","vin":24,"l":0.0001,
                        "c":0.00022,"rLoad":12,"switchingHz":100000,"duty":0.5}
                ],
                "controlLinks":[{"from":{"componentId":"u","portId":"out"},
                    "to":{"componentId":"buck","portId":"duty"}}],
                "experiment":{"workload":{"kind":"control-unified"},"endTime":1e-5,"samplePeriod":1e-5}
            }),
        })?;
        let plan = ddea_project::control_plan(&snapshot)?;
        let mut run = Independent::compile(&snapshot, &plan)?;
        let frame = run.step()?;
        assert_eq!(frame["units"], json!({"u.out":"1","buck.vout":"V"}));
        assert_eq!(frame["values"]["buck.vout"], 12.);
        assert_eq!(frame["events"][0]["source"], "buck.vout");
        assert_eq!(frame["events"][0]["state"]["x"], json!([1., 12.]));
        Ok(())
    }
}
