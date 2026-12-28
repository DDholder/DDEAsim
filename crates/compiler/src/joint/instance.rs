//! 控制实例按分段路径隔离状态，P3 连线只负责本地端口与根别名间的映射。
use super::*;
use ddea_control::unified::{Machine, Observation};

struct Wiring {
    path: Vec<String>,
    inputs: BTreeMap<String, String>,
    outputs: Observation,
    aliases: BTreeMap<String, String>,
}

pub(super) struct Interrupt<'a> {
    pub drive: &'a str,
    pub tick: u64,
    pub source: u64,
    pub dt: u64,
    pub step: u64,
}

#[derive(Clone)]
pub(super) struct Instance {
    wiring: Arc<Wiring>,
    machine: Machine,
}

fn mapped(links: &BTreeMap<String, String>, values: &Storage) -> Result<Storage> {
    links
        .iter()
        .map(|(to, from)| {
            let v = values
                .get(from)
                .with_context(|| format!("端口 {to} 找不到输入 {from}。"))?;
            Ok((to.clone(), *v))
        })
        .collect()
}

impl Instance {
    pub(super) fn new(plan: &Value, instance: &Value) -> Result<Option<Self>> {
        let id = &instance["path"];
        let tasks = rows(plan, "tasks")?
            .iter()
            .filter(|task| task["path"] == *id);
        if tasks.clone().any(|t| t["clockId"] == "continuous") {
            ensure!(
                tasks.clone().all(|t| t["clockId"] == "continuous"),
                "控制实例 {id} 不支持混合连续与离散任务。"
            );
            return Ok(None);
        }
        let path: Vec<String> = serde_json::from_value(id.clone()).context("控制实例路径无效。")?;
        let machine = Machine::compile_instance(plan, &path).map_err(|reason| {
            let code = reason
                .split_whitespace()
                .next()
                .unwrap_or("control.binding");
            Diagnostics::one(
                code,
                "/instances",
                format!("控制实例 {id} 无法编译。{reason}"),
            )
        })?;
        let mut inputs = BTreeMap::new();
        let mut outputs = BTreeMap::new();
        let mut aliases = BTreeMap::new();
        for route in rows(plan, "routes")? {
            let (from, to) = (&route["from"], &route["to"]);
            if root(from) && to["path"] == *id {
                inputs.insert(key(to, "portId")?.into(), key(from, "portId")?.into());
            } else if root(to) && from["path"] == *id {
                aliases.insert(key(to, "portId")?.into(), key(from, "portId")?.into());
            } else if from["path"] == *id && to["path"] == *id && to.get("componentId").is_none() {
                ensure!(
                    route.get("transfer").is_none(),
                    "控制实例 {id} 需要在本地块之间显式转换速率，再接到输出。"
                );
                let source = format!("{}.{}", key(from, "componentId")?, key(from, "portId")?);
                outputs.insert(key(to, "portId")?.into(), source);
            }
        }
        let outputs = machine.observation(&outputs).map_err(anyhow::Error::msg)?;
        Ok(Some(Self {
            machine,
            wiring: Arc::new(Wiring {
                path,
                inputs,
                outputs,
                aliases,
            }),
        }))
    }

    pub(super) fn next(&self) -> Option<u64> {
        self.machine.next_tick()
    }

    pub(super) fn receives(&self, port: &str) -> bool {
        self.wiring.inputs.values().any(|id| id == port)
    }

    pub(super) fn drives(&self, port: &str) -> bool {
        self.wiring.aliases.contains_key(port)
    }

    fn outputs(&self) -> Result<Storage> {
        self.machine
            .read_selected(&self.wiring.outputs)
            .map_err(anyhow::Error::msg)
    }

    pub(super) fn initial(&self) -> Result<Storage> {
        mapped(&self.wiring.aliases, &self.outputs()?)
    }

    pub(super) fn fire(
        &mut self,
        tick: u64,
        values: &mut Storage,
        events: &mut Vec<Value>,
        control: &mut AcceptedControl<'_>,
    ) -> Result<()> {
        let outputs = self.evaluate(tick, values, None, events, control)?;
        values.extend(outputs);
        Ok(())
    }

    pub(super) fn evaluate(
        &mut self,
        tick: u64,
        values: &Storage,
        interrupt: Option<Interrupt<'_>>,
        events: &mut Vec<Value>,
        control: &mut AcceptedControl<'_>,
    ) -> Result<Storage> {
        let w = &self.wiring;
        let left = self.outputs()?;
        let inputs = mapped(&w.inputs, values)?;
        let mut updates = match &interrupt {
            Some(i) => self.machine.fire_interrupt(
                tick,
                i.dt.checked_mul(i.step).context("中断间隔溢出。")?,
                &inputs,
            ),
            None => self.machine.fire(tick, &inputs),
        }
        .map_err(|reason| {
            anyhow::anyhow!("控制实例 {:?} 在 {tick} ps 触发失败。{reason}", w.path)
        })?;
        let mut outputs = self.outputs()?;
        let mut sample = json!({"source":"control.sample","path":w.path,"tick":tick,"eventTime":seconds(tick),
            "inputs":inputs,"outputs":outputs,"left":left,"right":outputs});
        if let Some(i) = interrupt {
            sample["drive"] = json!(i.drive);
            sample["hardwareTick"] = json!(i.tick);
            sample["sourceTick"] = json!(i.source);
            sample["dtTicks"] = json!(i.dt);
        }
        events.push(sample);
        for update in &mut updates {
            update["path"] = json!(w.path);
        }
        events.extend(updates);
        // 内置事件已经冻结，回调只改实际送往根端口或待写回寄存器的命令。
        if let Some(event) = control(&w.path, tick, &inputs, &mut outputs)? {
            events.push(event);
        }
        mapped(&w.aliases, &outputs)
    }
}
