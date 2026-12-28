//! 可信 C 专用作业的电路适配。宿主负责冻结、授权及 ABI 校验，仅隔离进程传入回调。
//! 冻结电路自身仍须通过原有内置白名单，原生声明不能混入电路工程或普通工作进程。
use anyhow::{Context, Result, ensure};
use ddea_compiler::{compile_static, feedback::FeedbackRun};
use ddea_project::control_ticks;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

type Ports = BTreeMap<String, f64>;
type Slots = BTreeMap<Vec<String>, Slot>;

#[derive(Deserialize)]
#[serde(untagged)]
enum Source {
    Scalar(String),
    Array(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bindings {
    inputs: BTreeMap<String, Source>,
    outputs: BTreeMap<String, String>,
}

struct Slot {
    bindings: Bindings,
    first_dt: u64,
    side: String,
    sequence: u64,
    last: Option<u64>,
}

fn rows<'a>(plan: &'a Value, name: &str) -> Result<&'a [Value]> {
    plan[name]
        .as_array()
        .map(Vec::as_slice)
        .with_context(|| format!("联合任务缺少 {name} 数组。"))
}

impl Slot {
    fn bind(plan: &Value, spec: &Value) -> Result<Self> {
        let path = &spec["path"];
        let control = &plan["controlPlan"];
        let mut tasks = rows(control, "tasks")?
            .iter()
            .filter(|t| t["path"] == *path);
        let task = tasks.next().context("实例路径不存在或没有控制任务。")?;
        ensure!(
            tasks.next().is_none()
                && task["clockId"] != "continuous"
                && task["phase"].as_f64() == Some(0.),
            "C 联合实例须有唯一的零相位离散时钟。"
        );
        let period = control_ticks(task["period"].as_f64().context("缺少控制任务周期。")?)?;
        let mut inputs = BTreeSet::new();
        let mut outputs = BTreeMap::new();
        for route in rows(control, "routes")? {
            let (from, to) = (&route["from"], &route["to"]);
            let root = |p: &Value| p["path"].as_array().is_some_and(Vec::is_empty);
            if root(from) && to["path"] == *path {
                inputs.insert(to["portId"].as_str().context("缺少实例输入名。")?);
            } else if root(to) && from["path"] == *path {
                outputs.insert(
                    to["portId"].as_str().context("缺少根端口名。")?,
                    from["portId"].as_str().context("缺少实例输出名。")?,
                );
            }
        }
        let mut hardware = false;
        let mut driven = false;
        for d in rows(&plan["coupling"], "drivers")? {
            let duty = outputs.contains_key(d["dutyPort"].as_str().context("缺少驱动端口。")?);
            let enable = d["enablePort"].as_str().map(|id| outputs.contains_key(id));
            ensure!(
                enable.is_none_or(|e| e == duty),
                "占空比和已绑定的使能须来自同一实例。"
            );
            if !duty {
                continue;
            }
            driven = true;
            hardware = d["mode"] == "hardware";
            let side = if hardware {
                &d["adc"]["side"]
            } else {
                &json!("left")
            };
            ensure!(
                spec["side"] == *side,
                "采样侧须与驱动及 ADC 一致，预期为 {side}。"
            );
        }
        ensure!(driven, "选择的实例未连接离散占空比驱动。");
        let first_dt = match spec["trigger"].as_str() {
            Some("periodic") if spec["periodTicks"].as_u64() == Some(period) => period,
            Some("edge")
                if hardware
                    && spec
                        .get("periodTicks")
                        .is_none_or(|n| n.as_u64().is_some_and(|p| p == 0 || p == period)) =>
            {
                0
            }
            _ => anyhow::bail!(
                "触发方式或周期与实例时钟不符。周期应为 {period} ps，边沿触发仅适用于硬件中断。"
            ),
        };
        let bindings: Bindings = serde_json::from_value(spec["bindings"].clone())
            .map_err(|_| anyhow::anyhow!("请输入 inputs 和 outputs 端口映射。"))?;
        for (id, source) in &bindings.inputs {
            let names = match source {
                Source::Scalar(port) => std::slice::from_ref(port),
                Source::Array(ports) => ports.as_slice(),
            };
            ensure!(
                !id.is_empty() && !names.is_empty(),
                "C 输入 {id} 的绑定不能为空。"
            );
            for port in names {
                ensure!(
                    inputs.contains(port.as_str()),
                    "C 输入 {id} 指向未接线的模板输入 {port}。"
                );
            }
        }
        let mut used = BTreeSet::new();
        for (id, port) in &bindings.outputs {
            ensure!(
                !id.is_empty()
                    && outputs.values().any(|&p| p == port)
                    && used.insert(port.as_str()),
                "C 输出 {id} 对模板输出 {port} 的绑定无效或重复。"
            );
        }
        for port in outputs.values() {
            ensure!(used.contains(port), "缺少驱动输出 {port} 的 C 端口映射。");
        }
        Ok(Self {
            bindings,
            first_dt,
            side: spec["side"].as_str().context("缺少采样侧。")?.into(),
            sequence: 0,
            last: None,
        })
    }

    fn fire(
        &mut self,
        path: &[String],
        tick: u64,
        values: &Ports,
        commands: &mut Ports,
        callback: &mut impl FnMut(&Value) -> Result<Value>,
    ) -> Result<Value> {
        let dt = match self.last {
            None => self.first_dt,
            Some(previous) => tick
                .checked_sub(previous)
                .filter(|&v| v > 0)
                .context("重复触发或触发时间倒退。")?,
        };
        let mut inputs = json!({});
        let read = |port: &String| {
            values
                .get(port)
                .copied()
                .with_context(|| format!("缺少已接受的测量值 {port}。"))
        };
        for (id, source) in &self.bindings.inputs {
            inputs[id] = match source {
                Source::Scalar(port) => json!(read(port)?),
                Source::Array(ports) => json!(ports.iter().map(read).collect::<Result<Vec<_>>>()?),
            };
        }
        let row = json!({"path":path,"tick":tick,"dtTicks":dt,"sequence":self.sequence,
            "inputs":inputs,"side":self.side,"reset":values.get("reset").is_some_and(|&v|v!=0.)});
        let mut event = callback(&row)?;
        ensure!(
            event["source"] == "cblock.step"
                && event["eventTime"].as_f64() == Some(tick as f64 / 1e12)
                && event["callCount"] == self.sequence + 1
                && ["path", "tick", "sequence", "dtTicks", "side", "reset"]
                    .iter()
                    .all(|&k| event[k] == row[k]),
            "C 回调报告的实例、序号、调用次数或时间与实际触发不符。"
        );
        let mut reference = json!({});
        for (id, port) in &self.bindings.outputs {
            let command = commands
                .get_mut(port)
                .with_context(|| format!("内置对照缺少输出 {port}。"))?;
            let value = event["outputs"][id]
                .as_f64()
                .filter(|v| v.is_finite())
                .with_context(|| format!("C 输出 {id} 缺失或不是有限标量。"))?;
            reference[id] = json!(*command);
            *command = value;
        }
        event["referenceOutputs"] = reference;
        event["referencePorts"] = json!(self.bindings.outputs);
        self.last = Some(tick);
        self.sequence += 1;
        Ok(event)
    }
}

fn prepare(snapshot: &Value, vectors: &Value) -> Result<(Value, Slots)> {
    ensure!(
        vectors["format"] == "ddea.cblock-input/1"
            && vectors.get("rows").is_none()
            && vectors["circuit"]["relativePath"]
                .as_str()
                .is_some_and(|v| !v.is_empty()),
        "联合调试须指定电路，不能同时指定独立输入行。"
    );
    ddea_record::authorize_builtin(snapshot)?;
    let plan = compile_static(snapshot)?;
    ensure!(
        plan["coupling"].is_object(),
        "须选择已绑定控制实例的统一 L1 联合电路。"
    );
    let instances = rows(vectors, "instances")?;
    ensure!(
        (1..=64).contains(&instances.len()),
        "联合调试需要 1 至 64 个 C 实例。"
    );
    let mut slots = Slots::new();
    for spec in instances {
        let path: Vec<String> =
            serde_json::from_value(spec["path"].clone()).context("实例路径须为分段字符串数组。")?;
        ensure!(
            !path.is_empty() && !slots.contains_key(&path),
            "C 实例路径为空或重复 {path:?}。"
        );
        let slot = Slot::bind(&plan, spec)
            .map_err(|e| anyhow::anyhow!("C 实例 {path:?} 绑定失败。{e}"))?;
        slots.insert(path, slot);
    }
    Ok((plan, slots))
}

/// 宿主和运行器复用同一静态校验，不初始化控制器，也不接收 DLL 路径。
pub fn validate(snapshot: &Value, vectors: &Value) -> Result<()> {
    prepare(snapshot, vectors).map(|_| ())
}

pub struct NativeCircuit<F> {
    run: FeedbackRun,
    steps: u64,
    channels: Vec<String>,
    units: Value,
    previous: f64,
    slots: Slots,
    callback: F,
}

impl<F: FnMut(&Value) -> Result<Value>> NativeCircuit<F> {
    pub fn new(snapshot: &Value, root: &Path, vectors: &Value, callback: F) -> Result<Self> {
        let (plan, slots) = prepare(snapshot, vectors)?;
        let mut units = json!({});
        let mut channels = Vec::new();
        for c in rows(&plan, "channels")? {
            let id = c["id"].as_str().context("电路缺少通道标识。")?;
            units[id] = c["unit"].clone();
            channels.push(id.into());
        }
        Ok(Self {
            run: FeedbackRun::new(snapshot, root)?,
            steps: plan["samples"].as_u64().context("缺少电路记录点数。")?,
            channels,
            units,
            previous: 0.,
            slots,
            callback,
        })
    }

    pub fn steps(&self) -> u64 {
        self.steps
    }

    pub fn step(&mut self) -> Result<Value> {
        let mut sample = self.run.step(&mut |path, tick, inputs, outputs| {
            let Some(slot) = self.slots.get_mut(path) else {
                return Ok(None);
            };
            slot.fire(path, tick, inputs, outputs, &mut self.callback)
                .map(Some)
                .map_err(|e| anyhow::anyhow!("C 实例 {path:?} 在 {tick} ps 调用失败。{e}"))
        })?;
        let time = sample["time"].as_f64().context("电路记录时间无效。")?;
        let values = sample["values"]
            .as_array_mut()
            .context("缺少电路记录值。")?;
        ensure!(values.len() == self.channels.len(), "记录通道数量不匹配。");
        let data = self
            .channels
            .iter()
            .cloned()
            .zip(values.drain(..))
            .collect::<serde_json::Map<_, _>>();
        let dt = time - self.previous;
        self.previous = time;
        Ok(
            json!({"s":sample["seq"],"time":time,"dt":dt,"microstep":0,"units":self.units,"values":data,
            "events":sample["events"].take()}),
        )
    }
}
