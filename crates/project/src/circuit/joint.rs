//! 电气端口绑定。只从冻结的父子工程、实际端子和信号连线派生。
use super::*;
use crate::{control_plan, control_ticks};
mod hardware;

pub(super) struct Joint {
    pub slots: BTreeSet<usize>,
    pub plan: Value,
    pub bindings: Value,
}

fn invalid(at: &str, why: impl Into<String>) -> anyhow::Error {
    error("control.binding", &format!("/experiment/coupling{at}"), why)
}

fn allowed(v: &Value, fields: &[&str], at: &str) -> Result<()> {
    let object = v
        .as_object()
        .ok_or_else(|| invalid(at, "端口绑定应为对象。"))?;
    if let Some(field) = object.keys().find(|s| !fields.contains(&s.as_str())) {
        return Err(invalid(at, format!("控制绑定包含未登记的字段 {field}。")));
    }
    Ok(())
}

fn key<'a>(v: &'a Value, field: &str, at: &str) -> Result<&'a str> {
    v[field]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| invalid(at, format!("请填写 {field}。")))
}

fn root_ports(p: &Value) -> impl Iterator<Item = &Value> {
    p["ports"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["path"].as_array().is_some_and(Vec::is_empty) && v["kind"] == "signal")
}

impl Joint {
    pub fn compile(snapshot: &Value) -> Result<Option<Self>> {
        let root = &snapshot["model"];
        let exp = &root["experiment"];
        if exp["workload"]["mode"] != "unified" {
            if exp.get("coupling").is_some() {
                return Err(invalid("", "联合绑定需要显式选择统一控制模式。"));
            }
            return Ok(None);
        }
        for field in [
            "drives",
            "controls",
            "feedback",
            "fixedDuty",
            "dutySource",
            "inputs",
            "inputSequence",
            "interruptTicks",
        ] {
            if exp.get(field).is_some() {
                return Err(invalid(
                    "",
                    format!("请移除与联合绑定冲突的旧字段 {field}。"),
                ));
            }
        }
        let mut bindings = exp["coupling"].clone();
        allowed(
            &bindings,
            &["version", "measurements", "drivers", "continuous"],
            "",
        )?;
        if bindings["version"] != 1 {
            return Err(invalid("/version", "不支持该联合绑定版本。"));
        }
        for (field, id) in [
            ("drivers", "id"),
            ("measurements", "portId"),
            ("continuous", "id"),
        ] {
            if field == "continuous" && bindings.get(field).is_none() {
                bindings[field] = json!([]);
            }
            let a = bindings[field]
                .as_array_mut()
                .ok_or_else(|| invalid("", format!("{field} 应为数组。")))?;
            a.sort_by(|a, b| a[id].as_str().cmp(&b[id].as_str()));
            if a.windows(2).any(|w| w[0][id] == w[1][id]) {
                return Err(invalid("", format!("{field} 出现重复标识。")));
            }
        }
        let mut slots = BTreeSet::new();
        let tree = instance_plan(snapshot)?;
        for instance in tree.instances.iter().skip(1) {
            let doc = &root["templates"][&instance.source];
            if doc["kind"] != "control" {
                continue;
            }
            if instance.effective.fidelity != "L1"
                || instance.path.contains('/')
                || doc.get("experiment").is_some()
                || !items(doc, "instances")?.is_empty()
                || !items(doc, "resources")?.is_empty()
            {
                return Err(invalid(
                    "",
                    format!(
                        "控制实例 {} 需要直接引用无实验、无子实例和无资源的 L1 模板。",
                        instance.path
                    ),
                ));
            }
            slots.insert(instance.slot);
        }
        if slots.is_empty() || slots.len() > 64 {
            return Err(invalid("", "联合实验需要 1 至 64 个控制实例。"));
        }
        for connection in &tree.connections {
            if !matches!((connection.from.instance,connection.to.instance),
                (0,slot)|(slot,0) if slots.contains(&slot))
            {
                return Err(invalid(
                    "",
                    "每条联合连线须在电路根端口与一个控制实例之间建立。",
                ));
            }
        }
        let plan = control_plan(snapshot)?;
        if plan["mode"] != "unified" || plan["requiresTrust"] != false {
            return Err(invalid("", "当前联合版本只接收统一计划中的内置控制块。"));
        }
        for port in items(&plan, "ports")?.iter().chain(
            items(&plan, "blocks")?
                .iter()
                .flat_map(|b| b["ports"].as_array().into_iter().flatten()),
        ) {
            if port["kind"] != "physical"
                && (port["kind"] != "signal" || port["dtype"] != "double" || port["width"] != 1)
            {
                return Err(invalid("", "联合控制信号须为双精度标量。"));
            }
        }
        let result = Self {
            slots,
            plan,
            bindings,
        };
        result.check(root, exp)?;
        Ok(Some(result))
    }

    fn check(&self, root: &Value, exp: &Value) -> Result<()> {
        let time = |v: &Value| {
            v.as_f64()
                .and_then(|s| control_ticks(s).ok())
                .ok_or_else(|| invalid("", "作业时间与时钟须为整数皮秒。"))
        };
        let end = time(&exp["endTime"])?;
        let period = time(&exp["samplePeriod"])?;
        if end == 0 || period == 0 {
            return Err(invalid("", "联合实验需要正的结束时间和记录周期。"));
        }
        let mut clocks = BTreeMap::new();
        for clock in items(root, "clocks")? {
            let tick = time(&clock["period"])?;
            if tick == 0 {
                return Err(invalid("", "时钟周期不得为零。"));
            }
            clocks.insert(key(clock, "clockId", "")?, (tick, clock.get("phase")));
        }
        let mut seen = BTreeSet::new();
        let ports: BTreeMap<_, _> = root_ports(&self.plan)
            .filter(|p| p["clockId"] != "continuous")
            .map(|p| (p["portId"].as_str().unwrap(), p))
            .collect();
        let mut bind = |id: &str, direction: &str, unit: &str, at: &str| -> Result<u64> {
            let Some(port) = ports.get(id) else {
                return Err(invalid(at, format!("找不到根离散信号端口 {id}。")));
            };
            if port["direction"] != direction || (!unit.is_empty() && port["unit"] != unit) {
                return Err(invalid(at, format!("端口 {id} 方向或单位错误。")));
            }
            if !seen.insert(id.to_owned()) {
                return Err(invalid(at, format!("端口 {id} 被重复绑定。")));
            }
            let clock = key(port, "clockId", at)?;
            let &(tick, phase) = clocks
                .get(clock)
                .ok_or_else(|| invalid(at, "未声明的根端口时钟。"))?;
            if phase.is_some_and(|v| v.as_f64() != Some(0.)) {
                return Err(invalid(at, "离散联合端口的根时钟须为零相位。"));
            }
            let (k, other) = if direction == "output" {
                ("from", "to")
            } else {
                ("to", "from")
            };
            let mut connected = false;
            for edge in items(&self.plan, "routes")? {
                let end = &edge[k];
                if end["path"].as_array().is_some_and(Vec::is_empty) && end["portId"] == id {
                    let peer = &edge[other];
                    let pin = items(&self.plan, "ports")?
                        .iter()
                        .find(|p| p["path"] == peer["path"] && p["portId"] == peer["portId"])
                        .ok_or_else(|| invalid(at, "关联的控制实例端口不存在。"))?;
                    let task = items(&self.plan, "tasks")?
                        .iter()
                        .find(|t| t["path"] == peer["path"] && t["clockId"] == pin["clockId"])
                        .ok_or_else(|| invalid(at, "控制实例端口未声明采样时钟。"))?;
                    if time(&task["period"])? != tick || task["phase"].as_f64() != Some(0.) {
                        return Err(invalid(
                            at,
                            format!("根端口 {id} 与控制实例必须使用相同周期和零相位。"),
                        ));
                    }
                    connected = true;
                }
            }
            if !connected {
                return Err(invalid(at, format!("端口 {id} 未连接控制实例。")));
            }
            Ok(tick)
        };
        for (i, m) in items(&exp["coupling"], "measurements")?.iter().enumerate() {
            let at = &format!("/measurements/{i}");
            let port = key(m, "portId", at)?;
            let unit = match m["kind"].as_str() {
                Some("voltage") => {
                    allowed(m, &["portId", "kind", "p", "n"], at)?;
                    key(m, "p", at)?;
                    key(m, "n", at)?;
                    "V"
                }
                Some("current") => {
                    allowed(m, &["portId", "kind", "component", "sign"], at)?;
                    key(m, "component", at)?;
                    if !matches!(m["sign"].as_f64(), Some(1. | -1.)) {
                        return Err(invalid(at, "支路电流方向必须为 1 或 −1。"));
                    }
                    "A"
                }
                Some("stimulus") => {
                    allowed(m, &["portId", "kind", "initial", "changes"], at)?;
                    if !m["initial"].is_number() {
                        return Err(invalid(at, "激励须给出初值。"));
                    }
                    let mut previous = 0;
                    for change in items(m, "changes")? {
                        allowed(change, &["time", "value"], at)?;
                        let tick = time(&change["time"])?;
                        if tick <= previous || tick >= end || !change["value"].is_number() {
                            return Err(invalid(at, "激励变化须严格递增、早于终点并给出数值。"));
                        }
                        previous = tick;
                    }
                    ""
                }
                _ => return Err(invalid(at, "测量类型未登记。")),
            };
            bind(port, "output", unit, at)?;
        }
        let mut total = 0u64;
        for (i, d) in items(&exp["coupling"], "drivers")?.iter().enumerate() {
            let at = &format!("/drivers/{i}");
            if d["mode"] != "hardware" {
                allowed(
                    d,
                    &[
                        "id",
                        "frequency",
                        "mode",
                        "dutyPort",
                        "enablePort",
                        "initialDuty",
                    ],
                    at,
                )?;
            }
            key(d, "id", at)?;
            let cycle = bind(key(d, "dutyPort", at)?, "input", "1", at)?;
            if d.get("enablePort").is_some()
                && bind(key(d, "enablePort", at)?, "input", "1", at)? != cycle
            {
                return Err(invalid(at, "使能与占空比更新周期不一致。"));
            }
            let freq = d["frequency"]
                .as_f64()
                .filter(|&v| v > 0.)
                .ok_or_else(|| invalid(at, "载波频率须为正数。"))?;
            if control_ticks(1. / freq).ok() != Some(cycle)
                || !d["initialDuty"]
                    .as_f64()
                    .is_some_and(|v| (0.0..=1.).contains(&v))
            {
                return Err(invalid(at, "载波与命令周期不一致或初始占空比无效。"));
            }
            match d["mode"].as_str() {
                Some("hardware") => {
                    total = total.saturating_add(self.hardware(d, at, cycle, end, period, exp)?);
                }
                Some("synchronous") if cycle >= 200_000 && cycle.is_multiple_of(100_000) => {
                    let counts = (cycle / 100_000) as f64;
                    if (d["initialDuty"].as_f64().unwrap() * counts).round() >= counts {
                        return Err(invalid(at, "初始占空比量化后达到计数上限。"));
                    }
                }
                Some("ideal") => {}
                _ => return Err(invalid(at, "请选择理想 PWM、同步 PWM 或硬件时序。")),
            }
        }
        if let Some(missing) = ports.keys().find(|id| !seen.contains(**id)) {
            return Err(invalid(
                "",
                format!("根端口 {missing} 没有测量或驱动绑定。"),
            ));
        }
        for task in items(&self.plan, "tasks")? {
            if task["clockId"] == "continuous" || task["path"].as_array().is_some_and(Vec::is_empty)
            {
                continue;
            }
            let t = time(&task["period"])?;
            if t == 0 {
                return Err(invalid("", "任务周期不得为零。"));
            }
            let count = items(&self.plan, "blocks")?
                .iter()
                .filter(|b| b["path"] == task["path"] && b["clockId"] == task["clockId"])
                .count() as u64;
            total = total.saturating_add(end.div_ceil(t).saturating_mul(count + 1));
        }
        if total > 2_000_000 {
            return Err(invalid("", "控制任务事件超出 200 万次预算。"));
        }
        Ok(())
    }

    pub fn measurements(
        &self,
        bindings: &Value,
        flat: &Flat,
        voltage: &mut impl FnMut(&str, &str) -> Result<()>,
    ) -> Result<()> {
        Self::protection_inputs(bindings, flat, voltage)?;
        for m in items(&self.bindings, "measurements")? {
            if m["kind"] == "voltage" {
                voltage(key(m, "p", "")?, key(m, "n", "")?)?;
            } else if m["kind"] == "current" {
                let branch = key(m, "component", "")?;
                if !flat
                    .parts
                    .get(branch)
                    .is_some_and(|v| v["type"] != "Mutual")
                {
                    return Err(invalid(
                        "",
                        format!("电流测量引用了不存在的支路 {branch}。"),
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn channels(&self, channels: &mut Vec<Value>) -> Result<()> {
        for port in root_ports(&self.plan).filter(|p| p["clockId"] != "continuous") {
            let id = &port["portId"];
            channels.push(json!({"id":format!("Y{}",json!([id])),"unit":port["unit"],"kind":"control","block":id,"side":"right"}));
        }
        Ok(())
    }
}
