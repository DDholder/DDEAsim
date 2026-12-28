//! 从冻结计划重建各实例采样拍、块事件和载波，而非信任提交帧自报的实例名。
use super::*;
use std::collections::BTreeSet;
mod hardware;
use hardware::Hardware;

struct Instance {
    path: Value,
    inputs: BTreeSet<String>,
    sensors: BTreeMap<String, String>,
    consumers: BTreeMap<String, Vec<(String, String)>>,
    outputs: BTreeMap<String, usize>,
    aliases: BTreeMap<String, String>,
    trace: Trace,
    timer: Option<usize>,
}

#[derive(Clone)]
struct Drive {
    id: String,
    duty: String,
    period: u64,
    counts: Option<f64>,
    shadow: f64,
    active: f64,
}

pub(crate) struct JointTrace {
    instances: Vec<Instance>,
    drives: Vec<Drive>,
    timers: Vec<Hardware>,
    period: u64,
    end: u64,
    measurements: BTreeMap<String, (u64, f64)>,
}

fn bad() -> anyhow::Error {
    invalid(
        "/waves/events",
        "联合记录与冻结的实例端口、控制拍或驱动装载不一致。",
    )
}

fn subtasks(plan: &Value, path: &Value, key: &str) -> Vec<Value> {
    plan[key]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["path"] == *path)
        .cloned()
        .collect()
}
fn interval(start: u64, end: u64, period: u64, phase: u64) -> impl Iterator<Item = u64> {
    let k = start.saturating_sub(phase).div_ceil(period);
    (k..)
        .map(move |n| phase + n * period)
        .take_while(move |&t| t <= end)
}

impl JointTrace {
    pub(crate) fn hardware_time(&self, index: u64) -> Option<f64> {
        (!self.timers.is_empty()).then(|| seconds(index * self.period))
    }

    pub(crate) fn new(snapshot: &Value) -> Result<Option<Self>> {
        let exp = &snapshot["model"]["experiment"];
        if exp["workload"]["mode"] != "unified" {
            return Ok(None);
        }
        let plan = ddea_project::control_plan(snapshot)?;
        let mut instances = vec![];
        for item in plan["instances"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["kind"] == "control")
        {
            let path = &item["path"];
            let tasks = subtasks(&plan, path, "tasks");
            if tasks.iter().all(|t| t["clockId"] == "continuous") {
                continue;
            }
            let mut internal = vec![];
            let mut aliases = BTreeMap::new();
            let mut sensors = BTreeMap::new();
            let mut consumers = BTreeMap::<String, Vec<(String, String)>>::new();
            for route in plan["routes"].as_array().unwrap() {
                let (a, b) = (&route["from"], &route["to"]);
                if a["path"] == *path && b["path"] == *path {
                    internal.push(route);
                    if a.get("componentId").is_none() && route.get("transfer").is_none() {
                        consumers
                            .entry(b["componentId"].as_str().ok_or_else(bad)?.into())
                            .or_default()
                            .push((
                                b["portId"].as_str().ok_or_else(bad)?.into(),
                                a["portId"].as_str().ok_or_else(bad)?.into(),
                            ));
                    }
                } else if b["path"] == *path {
                    sensors.insert(
                        b["portId"].as_str().ok_or_else(bad)?.to_owned(),
                        a["portId"].as_str().ok_or_else(bad)?.to_owned(),
                    );
                } else if a["path"] == *path {
                    aliases.insert(
                        b["portId"].as_str().ok_or_else(bad)?.to_owned(),
                        a["portId"].as_str().ok_or_else(bad)?.to_owned(),
                    );
                }
            }
            let (_, trace, _) = Trace::from_plan(
                &json!({"tasks":tasks,"blocks":subtasks(&plan,path,"blocks"),"routes":internal,"digest":plan["digest"]}),
                exp,
            )?;
            let mut inputs = BTreeSet::new();
            let mut outputs = BTreeMap::new();
            for p in subtasks(&plan, path, "ports") {
                let id = p["portId"].as_str().ok_or_else(bad)?.to_owned();
                if p["direction"] == "input" {
                    inputs.insert(id);
                } else {
                    let source = &internal
                        .iter()
                        .find(|r| r["to"].get("componentId").is_none() && r["to"]["portId"] == id)
                        .ok_or_else(bad)?["from"];
                    let name = format!(
                        "{}.{}",
                        source["componentId"].as_str().ok_or_else(bad)?,
                        source["portId"].as_str().ok_or_else(bad)?
                    );
                    let i = trace
                        .channels
                        .iter()
                        .position(|c| c.id == name)
                        .ok_or_else(bad)?;
                    outputs.insert(id, i);
                }
            }
            instances.push(Instance {
                path: path.clone(),
                inputs,
                sensors,
                consumers,
                outputs,
                aliases,
                trace,
                timer: None,
            });
        }
        let mut drives = vec![];
        let mut timers = vec![];
        for d in exp["coupling"]["drivers"].as_array().ok_or_else(bad)? {
            let period = ticks(
                &json!(1. / d["frequency"].as_f64().ok_or_else(bad)?),
                "/experiment/coupling",
                false,
            )?;
            if d["mode"] == "hardware" {
                let duty = d["dutyPort"].as_str().ok_or_else(bad)?;
                let instance = instances
                    .iter_mut()
                    .find(|i| i.aliases.contains_key(duty))
                    .ok_or_else(bad)?;
                instance.timer = Some(timers.len());
                timers.push(Hardware::new(d, period, exp, instance)?);
                continue;
            }
            let counts = (d["mode"] == "synchronous").then_some((period / 100_000) as f64);
            let shadow = d["initialDuty"].as_f64().ok_or_else(bad)?;
            drives.push(Drive {
                id: d["id"].as_str().ok_or_else(bad)?.into(),
                duty: d["dutyPort"].as_str().ok_or_else(bad)?.into(),
                period,
                counts,
                shadow,
                active: counts.map_or(shadow, |n| (shadow * n).round()),
            });
        }
        Ok(Some(Self {
            instances,
            drives,
            timers,
            measurements: BTreeMap::new(),
            period: ticks(&exp["samplePeriod"], "/experiment/samplePeriod", false)?,
            end: ticks(&exp["endTime"], "/experiment/endTime", false)?,
        }))
    }

    pub(crate) fn observe(&mut self, frame: &Value, seen: u64) -> Result<()> {
        let start = if seen == 0 {
            0
        } else {
            (seen - 1) * self.period + 1
        };
        let end = (seen * self.period).min(self.end - 1);
        let events = frame["events"].as_array().ok_or_else(bad)?;
        let mut commands = BTreeMap::new();
        let mut samples = BTreeMap::new();
        let mut measurements = self.measurements.clone();
        let mut last = None;
        for e in events {
            if e.get("drive").is_some() && self.timers.iter().any(|h| h.id() == &e["drive"]) {
                continue;
            }
            let phase = if e.get("path").is_some()
                || e["source"] == "control.sample"
                || e.get("clockId").is_some()
            {
                let instance = self
                    .instances
                    .iter()
                    .find(|i| i.path == e["path"])
                    .ok_or_else(bad)?;
                if instance.timer.is_some() {
                    continue;
                }
                let tick = e["tick"].as_u64().ok_or_else(bad)?;
                let path = instance.path[0].as_str().ok_or_else(bad)?;
                if e["source"] == "control.sample" {
                    samples.insert(path, &e["inputs"]);
                    for (local, root) in &instance.sensors {
                        let value = e["inputs"][local].as_f64().ok_or_else(bad)?;
                        if let Some((t, x)) = measurements.insert(root.clone(), (tick, value))
                            && t == tick
                            && x != value
                        {
                            return Err(bad());
                        }
                    }
                    for (root, local) in &instance.aliases {
                        commands.insert(
                            (tick, root.as_str()),
                            e["outputs"][local].as_f64().ok_or_else(bad)?,
                        );
                    }
                } else {
                    let (block, _) = e["source"]
                        .as_str()
                        .and_then(|s| s.rsplit_once('.'))
                        .ok_or_else(bad)?;
                    let sample = samples.get(path).ok_or_else(bad)?;
                    if let Some(links) = instance.consumers.get(block) {
                        for (input, local) in links {
                            if e["inputs"][input] != sample[local] {
                                return Err(bad());
                            }
                        }
                    }
                }
                1
            } else if e.get("drive").is_some()
                || e.get("hardwareTick").is_some()
                || matches!(e["source"].as_str(), Some("pwm.load" | "isr.write"))
            {
                let drive = self
                    .drives
                    .iter()
                    .find(|d| d.id == e["drive"])
                    .ok_or_else(bad)?;
                if drive.counts.is_some() && e["source"] == "pwm.load" {
                    0
                } else {
                    2
                }
            } else {
                continue;
            };
            let current = (e["tick"].as_u64().ok_or_else(bad)?, phase);
            if last.is_some_and(|p| p > current) {
                return Err(bad());
            }
            last = Some(current);
        }
        for (name, &(_, x)) in &measurements {
            if frame["values"][format!("Y{}", json!([name]))].as_f64() != Some(x) {
                return Err(bad());
            }
        }
        let mut updated = Vec::new();
        let mut timers = self.timers.clone();
        for instance in &self.instances {
            if let Some(i) = instance.timer {
                updated.push(timers[i].observe(instance, frame, start, end)?);
                continue;
            }
            let mut iter = events.iter().filter(|v| v["path"] == instance.path);
            let mut due = BTreeMap::<u64, Vec<usize>>::new();
            for (rank, task) in instance.trace.tasks.iter().enumerate() {
                for t in interval(start, end, task.period, task.phase) {
                    due.entry(t).or_default().push(rank);
                }
            }
            let mut held = instance.trace.held.clone();
            let outputs_match = |v: &Value, values: &[f64]| {
                v.as_object().is_some_and(|m| {
                    m.len() == instance.outputs.len()
                        && instance
                            .outputs
                            .iter()
                            .all(|(name, &i)| v[name].as_f64() == Some(values[i]))
                })
            };
            for (tick, tasks) in due {
                let row = iter.next().ok_or_else(bad)?;
                let map = row["inputs"].as_object().ok_or_else(bad)?;
                if row["source"] != "control.sample"
                    || row["tick"] != tick
                    || row["eventTime"].as_f64() != Some(seconds(tick))
                    || !outputs_match(&row["left"], &held)
                    || map.len() != instance.inputs.len()
                    || !map
                        .iter()
                        .all(|(k, v)| instance.inputs.contains(k) && v.is_number())
                {
                    return Err(bad());
                }
                for rank in tasks {
                    let task = &instance.trace.tasks[rank];
                    instance.trace.observe_task(
                        tick,
                        rank,
                        (tick - task.phase) / task.period,
                        &mut iter,
                        &mut held,
                        11,
                    )?;
                }
                if row["right"] != row["outputs"] || !outputs_match(&row["right"], &held) {
                    return Err(bad());
                }
            }
            for (root, id) in &instance.aliases {
                if frame["values"][format!("Y{}", json!([root]))].as_f64()
                    != Some(held[instance.outputs[id]])
                {
                    return Err(bad());
                }
            }
            if iter.next().is_some() {
                return Err(bad());
            }
            updated.push(held);
        }
        let mut drives = self.drives.clone();
        for d in &mut drives {
            let mut iter = events.iter().filter(|v| v["drive"] == d.id);
            for tick in interval(start, end, d.period, 0) {
                let steps = if d.counts.is_some() {
                    ["pwm.load", "isr.write"]
                } else {
                    ["isr.write", "pwm.load"]
                };
                for step in steps {
                    let e = iter.next().ok_or_else(bad)?;
                    if e["source"] != step
                        || e["tick"] != tick
                        || e["eventTime"].as_f64() != Some(seconds(tick))
                    {
                        return Err(bad());
                    }
                    let left = e["left"].as_f64().ok_or_else(bad)?;
                    let right = e["right"].as_f64().ok_or_else(bad)?;
                    if step == "isr.write" {
                        if left != d.shadow
                            || !(0.0..=1.).contains(&right)
                            || commands.get(&(tick, d.duty.as_str())) != Some(&right)
                        {
                            return Err(bad());
                        }
                        d.shadow = right;
                    } else {
                        if left != d.active
                            || right != d.counts.map_or(d.shadow, |n| (n * d.shadow).round())
                        {
                            return Err(bad());
                        }
                        d.active = right;
                    }
                }
            }
            if iter.next().is_some() {
                return Err(bad());
            }
        }
        self.drives = drives;
        self.timers = timers;
        self.measurements = measurements;
        for (instance, next) in self.instances.iter_mut().zip(updated) {
            instance.trace.held = next;
        }
        Ok(())
    }
}
