//! 核对可编辑端口与冻结输入，避免文件断线后继续执行旧任务。这里不读取视图。
use super::{items, name};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Pin<'a> = (&'a str, &'a str);
type Parts<'a> = BTreeMap<&'a str, &'a Value>;

fn endpoint(v: &Value) -> Result<Pin<'_>> {
    let owner = v.get("componentId").unwrap_or(&v["instanceId"]);
    Ok((name(owner, "instanceId")?, name(&v["portId"], "portId")?))
}

fn index(list: &[Value]) -> Result<Parts<'_>> {
    let mut out = Parts::new();
    for v in list {
        let id = name(&v["id"], "id")?;
        ensure!(out.insert(id, v).is_none(), "标识 {id} 重复。");
    }
    Ok(out)
}

struct Connections<'a> {
    native: Parts<'a>,
    parts: Parts<'a>,
    edges: BTreeMap<Pin<'a>, Pin<'a>>,
}

impl<'a> Connections<'a> {
    fn kind(&self, id: &str) -> &str {
        self.parts
            .get(id)
            .or_else(|| self.native.get(id))
            .and_then(|v| v["type"].as_str())
            .unwrap_or("")
    }

    fn source(&self, id: &str, pin: &str) -> Result<Pin<'a>> {
        self.edges
            .get(&(id, pin))
            .copied()
            .with_context(|| format!("{id}.{pin} 缺少接线。"))
    }

    fn node(&self, id: &str, pin: &str) -> Result<&str> {
        let part = self
            .native
            .get(id)
            .with_context(|| format!("{id}.{pin} 没有对应的电气器件。"))?;
        let field = match (self.kind(id), pin) {
            ("PWM", "out") => "p",
            ("PWM", "ref") => "n",
            ("Ground", "gnd") => return Ok(part["gnd"].as_str().unwrap_or("0")),
            (_, "drive") => "gate",
            (_, "p" | "n" | "controlP" | "controlN") => pin,
            _ => bail!("{id}.{pin} 不是可测电气端子。"),
        };
        part[field]
            .as_str()
            .with_context(|| format!("{id}.{pin} 没有对应电气节点。"))
    }

    fn pair(&self, id: &str) -> Result<(&str, &str)> {
        let resolve = |pin| {
            let (part, term) = self.source(id, pin)?;
            self.node(part, term)
        };
        Ok((resolve("p")?, resolve("n")?))
    }

    fn meter(&self, id: &str) -> Result<Option<String>> {
        let energy = self.kind(id) == "EnergyMeter";
        let power = if energy {
            self.source(id, "power")?.0
        } else {
            id
        };
        if self.kind(power) != "PowerMeter" {
            return Ok(None);
        }
        let (v, vpin) = self.source(power, "voltage")?;
        let (i, ipin) = self.source(power, "current")?;
        if !(ipin == "current" || self.kind(i) == "Ammeter" && ipin == "out") {
            return Ok(None);
        }
        let (p, n) = if self.kind(v) == "MeasurementProbe" && vpin == "out" {
            self.pair(v)?
        } else if vpin == "voltage" {
            (self.node(v, "p")?, self.node(v, "n")?)
        } else {
            return Ok(None);
        };
        let sign = |key: &str| {
            if self.parts[key]["sign"].as_f64() == Some(-1.0) {
                -1
            } else {
                1
            }
        };
        let dir = sign(power) * if energy { sign(id) } else { 1 };
        let target = self.native.get(i).context("电流来源没有对应的电气支路。")?;
        let args = if self.kind(i) != "Ammeter" && target["p"] == p && target["n"] == n {
            json!([i, dir])
        } else if self.kind(i) != "Ammeter" && target["p"] == n && target["n"] == p {
            json!([i, -dir])
        } else {
            json!([i, dir, p, n])
        };
        Ok(Some(format!("{}{args}", if energy { "J" } else { "W" })))
    }

    fn signal(&self, (id, pin): Pin<'_>, channel: bool) -> Result<String> {
        let output = || {
            if channel {
                format!("Y{}", json!([id]))
            } else {
                id.to_owned()
            }
        };
        Ok(match (self.kind(id), pin) {
            ("", _) => format!("B{}", json!([id, pin])),
            ("MeasurementProbe", "out") => format!("V{}", json!(self.pair(id)?)),
            ("Ammeter", "out") | (_, "current") => format!("I{}", json!([id])),
            (_, "voltage") => format!("V{}", json!([self.node(id, "p")?, self.node(id, "n")?])),
            (_, "gateState") => format!("G{}", json!([id])),
            ("PWM", "appliedDuty") => format!("D{}", json!([id])),
            ("PowerMeter" | "EnergyMeter", "out") => self.meter(id)?.unwrap_or_else(output),
            ("PWM", "commandDuty") | (_, "out") => output(),
            _ => bail!("{id}.{pin} 没有有效的输出信号。"),
        })
    }

    fn dependency(&self, id: &str, pin: &str, channel: bool) -> Result<String> {
        let mut src = self.source(id, pin)?;
        let mut seen = BTreeSet::new();
        while src.1 == "commandDuty" && self.kind(src.0) == "PWM" {
            ensure!(seen.insert(src.0), "PWM {} 指令形成直通环。", src.0);
            src = self.source(src.0, "in")?;
        }
        self.signal(src, channel)
    }
}

pub(super) fn validate(doc: &Value) -> Result<()> {
    let exp = &doc["experiment"];
    let Some(graph) = exp.get("wiring") else {
        return Ok(());
    };
    ensure!(
        graph.is_object() && graph["connections"].is_array() && graph["components"].is_array(),
        "接线表无效。"
    );
    let mut map = Connections {
        native: index(items(doc, "components")?)?,
        parts: index(items(graph, "components")?)?,
        edges: BTreeMap::new(),
    };
    let controls = index(items(exp, "controls")?)?;
    let drives = index(items(exp, "drives")?)?;
    let plan = &exp["measurementPlan"];
    let groups = index(items(plan, "groups")?)?;
    for edge in items(graph, "connections")? {
        let to = endpoint(&edge["to"])?;
        ensure!(
            map.edges.insert(to, endpoint(&edge["from"])?).is_none(),
            "{}.{} 存在多个信号驱动。",
            to.0,
            to.1
        );
    }
    let mut channels = BTreeSet::new();
    for (&(id, pin), &src) in &map.edges {
        if map.kind(id) == "Scope" {
            let count = map.parts[id]["inputCount"].as_u64().unwrap_or(4);
            ensure!(
                pin.strip_prefix("in")
                    .and_then(|n| n.parse::<u64>().ok())
                    .is_some_and(|n| (1..=count).contains(&n))
                    && count <= 256,
                "示波器 {id}.{pin} 超出通道范围。"
            );
            channels.insert(map.signal(src, true)?);
        }
    }
    let recorded = items(plan, "channels")?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    ensure!(
        plan.is_object() && recorded == channels,
        "示波器接线与记录通道不一致，请重新保存工程。"
    );
    for (&id, part) in &map.parts {
        let kind = map.kind(id);
        let sum_inputs: Vec<String>;
        let inputs: Vec<&str> = if kind == "Sum" {
            let count = part
                .get("signs")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(2);
            ensure!(
                (2..=256).contains(&count),
                "求和器 {id} 至少需要两个且不超过 256 个输入权重。"
            );
            sum_inputs = (1..=count).map(|n| format!("in{n}")).collect();
            sum_inputs.iter().map(String::as_str).collect()
        } else {
            match kind {
                "Comparator" => vec!["in1", "in2"],
                "PowerMeter" => vec!["voltage", "current"],
                "EnergyMeter" => vec!["power"],
                "Gain" | "PI" | "PID" | "Saturation" | "Hold" | "UnitDelay" | "ADC" | "ISR" => {
                    vec!["in"]
                }
                _ => vec![],
            }
        };
        if kind == "Sum" {
            for &(target, pin) in map.edges.keys() {
                if target == id {
                    ensure!(inputs.contains(&pin), "求和器 {id}.{pin} 超出输入范围。");
                }
            }
        }
        if let Some(block) = controls.get(id)
            && kind == "Sum"
        {
            ensure!(
                block["inputs"].as_array().map(Vec::len) == Some(inputs.len()),
                "求和器 {id} 的输入数量与冻结输入不一致。"
            );
        }
        for (idx, pin) in inputs.iter().enumerate() {
            let expected = map.dependency(id, pin, false)?;
            if let Some(block) = controls.get(id) {
                ensure!(
                    block["inputs"][idx] == expected,
                    "{id}.{pin} 的接线与冻结输入不一致。"
                );
            }
        }
        if matches!(kind, "ADC" | "ISR") {
            let (source, port) = map.source(id, "trig")?;
            ensure!(
                (map.kind(source) == "ClockSource" && port == "trig")
                    || (kind == "ISR" && map.kind(source) == "ADC" && port == "ready"),
                "{id}.trig 触发信号无效。"
            );
        }
        if kind == "MeasurementProbe" {
            map.pair(id)?;
        }
        if kind == "SystemAnalysis" {
            let group = groups.get(id).context("整机分析缺少测量分组。")?;
            for pin in ["input", "load", "loss"] {
                if pin == "loss" && group.get(pin).is_none() && !map.edges.contains_key(&(id, pin))
                {
                    continue;
                }
                ensure!(
                    map.signal(map.source(id, pin)?, true)? == group[pin],
                    "{id}.{pin} 与分析输入不一致。"
                );
            }
        }
        if matches!(
            kind,
            "PWM"
                | "ControlledVoltage"
                | "ControlledCurrent"
                | "VariableResistor"
                | "CCVS"
                | "CCCS"
        ) {
            let physical = map
                .native
                .get(id)
                .with_context(|| format!("{id} 缺少电气支路。"))?;
            let check = |pin: &str, key: &Value| -> Result<()> {
                let expected = map.dependency(id, pin, false)?;
                let task = key
                    .as_str()
                    .with_context(|| format!("{id}.{pin} 缺少执行任务。"))?;
                if task != expected {
                    let prefix = if pin == "enable" {
                        "__sample_enable_"
                    } else {
                        "__sample_"
                    };
                    ensure!(
                        task == format!("{prefix}{id}")
                            && controls.get(task).is_some_and(
                                |v| v["type"] == "ZOH" && v["inputs"] == json!([expected])
                            ),
                        "{id}.{pin} 与控制输入不一致。"
                    );
                }
                Ok(())
            };
            match kind {
                "PWM" => {
                    let drive = drives.get(id).context("PWM 缺少对应的驱动任务。")?;
                    ensure!(
                        physical["pwmDrive"] == id
                            && physical["value"].as_f64()
                                == Some(part["gateVoltage"].as_f64().unwrap_or(15.0))
                            && physical["lowVoltage"].as_f64()
                                == Some(part["lowVoltage"].as_f64().unwrap_or(0.0)),
                        "PWM {id} 的输出电平与端口配置不一致。"
                    );
                    check("in", &drive["control"])?;
                    if drive.get("enable").is_some() || map.edges.contains_key(&(id, "enable")) {
                        check("enable", &drive["enable"])?;
                    }
                }
                "CCVS" | "CCCS" => ensure!(
                    map.dependency(id, "in", false)?
                        == format!("I{}", json!([physical["controlBranch"]])),
                    "{id}.in 与电流支路不一致。"
                ),
                _ => check(
                    if kind == "VariableResistor" {
                        "resistance"
                    } else {
                        "in"
                    },
                    &physical["signalControl"],
                )?,
            }
        }
    }
    for b in items(exp, "signalBindings")? {
        let id = name(&b["instanceId"], "instanceId")?;
        let pin = name(&b["portId"], "portId")?;
        ensure!(
            map.dependency(id, pin, true)? == b["source"],
            "{id}.{pin} 与端口绑定不一致。"
        );
    }
    ensure!(
        drives.keys().all(|id| map.kind(id) == "PWM")
            && groups.keys().all(|id| map.kind(id) == "SystemAnalysis"),
        "存在未接线的驱动或分析任务。"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate;
    use serde_json::json;

    fn sum6_doc(signs: serde_json::Value, control_inputs: serde_json::Value) -> serde_json::Value {
        json!({
            "components": [],
            "experiment": {
                "wiringVersion": 2,
                "controls": [
                    {"id": "a", "type": "Constant", "value": 10.0},
                    {"id": "b", "type": "Constant", "value": 3.0},
                    {"id": "c", "type": "Constant", "value": 5.0},
                    {"id": "d", "type": "Constant", "value": 2.0},
                    {"id": "e", "type": "Constant", "value": 8.0},
                    {"id": "f", "type": "Constant", "value": 4.0},
                    {"id": "sum6", "type": "Sum", "inputs": control_inputs, "weights": [1.0, -1.0, 1.0, -1.0, 1.0, -1.0]}
                ],
                "drives": [],
                "measurementPlan": {"version": 1, "analysis": false, "channels": [r#"Y["sum6"]"#], "groups": []},
                "wiring": {
                    "components": [
                        {"id": "a", "type": "Constant"},
                        {"id": "b", "type": "Constant"},
                        {"id": "c", "type": "Constant"},
                        {"id": "d", "type": "Constant"},
                        {"id": "e", "type": "Constant"},
                        {"id": "f", "type": "Constant"},
                        {"id": "sum6", "type": "Sum", "signs": signs},
                        {"id": "scope", "type": "Scope"}
                    ],
                    "connections": [
                        {"from": {"instanceId": "a", "portId": "out"}, "to": {"instanceId": "sum6", "portId": "in1"}},
                        {"from": {"instanceId": "b", "portId": "out"}, "to": {"instanceId": "sum6", "portId": "in2"}},
                        {"from": {"instanceId": "c", "portId": "out"}, "to": {"instanceId": "sum6", "portId": "in3"}},
                        {"from": {"instanceId": "d", "portId": "out"}, "to": {"instanceId": "sum6", "portId": "in4"}},
                        {"from": {"instanceId": "e", "portId": "out"}, "to": {"instanceId": "sum6", "portId": "in5"}},
                        {"from": {"instanceId": "f", "portId": "out"}, "to": {"instanceId": "sum6", "portId": "in6"}},
                        {"from": {"instanceId": "sum6", "portId": "out"}, "to": {"instanceId": "scope", "portId": "in1"}}
                    ]
                }
            }
        })
    }

    #[test]
    fn sum_accepts_many_wired_inputs_and_rejects_mismatched_arity() {
        validate(&sum6_doc(
            json!([1, -1, 1, -1, 1, -1]),
            json!(["a", "b", "c", "d", "e", "f"]),
        ))
        .expect("六路 +-+-+- 求和器接线应通过校验");

        let err = validate(&sum6_doc(json!([1, -1]), json!(["a", "b"]))).unwrap_err();
        assert!(err.to_string().contains("超出输入范围"), "{err}");

        let err = validate(&sum6_doc(json!([1, -1, 1, -1, 1, -1]), json!(["a", "b"]))).unwrap_err();
        assert!(
            err.to_string().contains("输入数量与冻结输入不一致"),
            "{err}"
        );
    }
}
