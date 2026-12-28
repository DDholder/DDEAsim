//! 按实例路径展开信号。端口别名不创建采样拍，时钟由实际收发块声明。
use super::{items, name, qualify};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Wiring {
    blocks: Vec<Value>,
    drives: Vec<Value>,
    ports: BTreeMap<String, (String, String)>,
    sources: BTreeMap<String, (String, String, String)>,
    pairs: Vec<Value>,
    channels: BTreeSet<String>,
    groups: Vec<Value>,
    pub aliases: BTreeMap<String, String>,
}

pub(super) fn path_name<'a>(v: &'a Value, at: &str) -> Result<&'a str> {
    let id = v.as_str().context("信号标识应为字符串。")?;
    for part in id.split('/') {
        name(&json!(part), at)?;
    }
    Ok(id)
}

fn boundary(path: &str, instance: &str, pin: &str) -> String {
    let owner = if instance == "self" {
        path.to_owned()
    } else {
        qualify(path, instance)
    };
    format!("B{}", json!([owner, pin]))
}

fn channel(path: &str, signal: &str, net: &impl Fn(&str) -> String) -> Result<String> {
    let Some((prefix, args)) = signal.split_once('[') else {
        name(&json!(signal), "/experiment/controls/inputs")?;
        return Ok(qualify(path, signal));
    };
    let mut data: Vec<Value> =
        serde_json::from_str(&format!("[{args}")).context("通道标识无效。")?;
    let valid = match prefix {
        "B" | "V" => data.len() == 2,
        "W" | "J" => matches!(data.len(), 2 | 4),
        "G" | "I" | "D" | "Y" => data.len() == 1,
        _ => false,
    };
    ensure!(valid, "信号通道 {signal} 无效。");
    if prefix == "B" {
        return Ok(boundary(
            path,
            name(&data[0], "instanceId")?,
            name(&data[1], "portId")?,
        ));
    }
    for (i, value) in data.iter_mut().enumerate() {
        if prefix == "V" || i >= 2 {
            *value = json!(net(name(value, "node")?));
        } else if i == 0 {
            *value = json!(qualify(path, name(value, "component")?));
        }
    }
    Ok(format!("{prefix}{}", json!(data)))
}

impl Wiring {
    pub fn collect(
        &mut self,
        path: &str,
        doc: &Value,
        net: &impl Fn(&str) -> String,
    ) -> Result<()> {
        let exp = &doc["experiment"];
        super::connections::validate(doc).map_err(|err| {
            super::error(
                "circuit.wiring_mismatch",
                "/experiment/wiring",
                format!(
                    "{}接线校验失败，{err}",
                    if path.is_empty() {
                        String::new()
                    } else {
                        format!("实例 {path} ")
                    }
                ),
            )
        })?;
        ensure!(
            exp["wiringVersion"] == 2 && exp["workload"]["kind"] == "circuit-l1",
            "实例 {path} 需要新版电气接线工程，不能混用旧模板。"
        );
        ensure!(
            ![
                "step",
                "sources",
                "feedback",
                "fixedDuty",
                "dutySource",
                "gateVoltage",
                "signals",
                "faults",
                "coupling"
            ]
            .iter()
            .any(|k| exp.get(k).is_some())
                && exp["workload"]["mode"] != "pi",
            "实例 {path} 有绕过信号接线的旧配置。"
        );
        for port in items(doc, "ports")?
            .iter()
            .filter(|p| p["kind"] == "signal")
        {
            let pin = name(&port["portId"], "portId")?;
            ensure!(
                port["width"] == 1,
                "实例 {path} 的端口 {pin} 需要标量信号。"
            );
            self.ports.insert(
                boundary(path, "self", pin),
                (
                    port["direction"].as_str().unwrap_or("").into(),
                    port["unit"].as_str().unwrap_or("1").into(),
                ),
            );
        }
        for b in items(exp, "signalBindings")? {
            let instance = name(&b["instanceId"], "instanceId")?;
            let pin = name(&b["portId"], "portId")?;
            let key = boundary(path, instance, pin);
            let source = channel(
                path,
                b["source"].as_str().context("对外端口缺少信号来源。")?,
                net,
            )?;
            let unit = b["unit"].as_str().unwrap_or("1");
            let direction = if instance == "self" {
                "output"
            } else {
                "input"
            };
            ensure!(
                self.sources
                    .insert(key.clone(), (source, direction.into(), unit.into()))
                    .is_none(),
                "端口 {key} 存在多个驱动。"
            );
        }
        for block in items(exp, "controls")? {
            let mut block = block.clone();
            block["id"] = json!(qualify(path, name(&block["id"], "controls/id")?));
            if block.get("source").is_some() {
                ensure!(block["source"].is_object(), "数值源参数无效。");
                block["source"]["id"] = block["id"].clone();
            }
            for input in block
                .get_mut("inputs")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                *input = json!(channel(
                    path,
                    input.as_str().context("控制块输入标识无效。")?,
                    net
                )?);
            }
            self.blocks.push(block);
        }
        for drive in items(exp, "drives")? {
            let mut drive = drive.clone();
            ensure!(
                drive.get("duty").is_none() && drive.get("dutySource").is_none(),
                "PWM 需要连接占空比输入。"
            );
            for key in ["id", "control"] {
                drive[key] = json!(qualify(path, name(&drive[key], key)?));
            }
            if let Some(enable) = drive.get("enable") {
                drive["enable"] = json!(qualify(path, name(enable, "enable")?));
            }
            self.drives.push(drive);
        }
        for pair in items(&exp["observations"], "pairs")? {
            self.pairs
                .push(json!({"p":net(name(&pair["p"],"p")?),"n":net(name(&pair["n"],"n")?)}));
        }
        let plan = &exp["measurementPlan"];
        if !plan.is_null() {
            ensure!(
                plan["version"] == 1 && plan["analysis"] == false,
                "新版电路需要通过整机分析元件的输入接线指定测量范围。"
            );
            for item in items(plan, "channels")? {
                let id = item.as_str().context("测量通道标识无效。")?;
                let key = channel(path, id, net)?;
                if id.starts_with("B[") && path.is_empty() {
                    self.aliases.insert(id.to_owned(), key.clone());
                }
                self.channels.insert(key);
            }
            for item in items(plan, "groups")? {
                let mut group = item.clone();
                group["id"] = json!(qualify(path, name(&item["id"], "groups/id")?));
                for role in ["input", "load", "loss"] {
                    if let Some(id) = item[role].as_str() {
                        group[role] = json!(channel(path, id, net)?);
                    }
                }
                self.groups.push(group);
            }
        }
        Ok(())
    }

    pub fn expand(&mut self, root: &Value) -> Result<Value> {
        let mut exp = root.clone();
        let resolve = |mut key: String| -> Result<String> {
            let mut seen = BTreeSet::new();
            while key.starts_with("B[") {
                ensure!(
                    seen.insert(key.clone()),
                    "对外信号端口形成无来源的转发环 {key}。"
                );
                let (source, dir, unit) = self
                    .sources
                    .get(&key)
                    .with_context(|| format!("对外信号端口 {key} 未连接。"))?;
                let (expected, declared) = self
                    .ports
                    .get(&key)
                    .with_context(|| format!("端口 {key} 已失效。"))?;
                ensure!(
                    dir == expected && unit == declared,
                    "对外信号端口 {key} 的方向或单位不一致。"
                );
                key = source.clone();
            }
            Ok(key)
        };
        for port in self.sources.keys() {
            resolve(port.clone())?;
        }
        for block in &mut self.blocks {
            for input in block
                .get_mut("inputs")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                if let Some(value) = input.as_str().filter(|s| s.starts_with("B[")) {
                    let source = resolve(value.into())?;
                    *input = if let Some(key) = source.strip_prefix('Y') {
                        let [id]: [String; 1] = serde_json::from_str(key)?;
                        json!(id)
                    } else {
                        json!(source)
                    };
                }
            }
        }
        for key in self.aliases.values_mut() {
            *key = resolve(key.clone())?;
        }
        for group in &mut self.groups {
            for role in ["input", "load", "loss"] {
                let Some(id) = group[role].as_str() else {
                    continue;
                };
                let source = resolve(id.into())?;
                if let Some(key) = source.strip_prefix('Y') {
                    let [block]: [String; 1] = serde_json::from_str(key)?;
                    let (path, local) = block.rsplit_once('/').unwrap_or(("", &block));
                    let energy = qualify(path, &format!("__energy_{local}"));
                    if !self.blocks.iter().any(|c| c["id"] == energy) {
                        let c = self
                            .blocks
                            .iter()
                            .find(|c| c["id"] == block)
                            .context("整机分析的功率来源不存在。")?;
                        let mut integrator =
                            json!({"id":energy,"type":"Integrator","inputs":[block],"unit":"J"});
                        for k in ["period", "phase"] {
                            if let Some(value) = c.get(k) {
                                integrator[k] = value.clone();
                            }
                        }
                        self.blocks.push(integrator);
                    }
                }
                group[role] = json!(source);
            }
        }
        let requested = self
            .channels
            .iter()
            .cloned()
            .map(resolve)
            .collect::<Result<BTreeSet<_>>>()?;
        exp["controls"] = json!(self.blocks);
        exp["drives"] = json!(self.drives);
        if !self.pairs.is_empty() {
            exp["observations"] = json!({"version":1,"pairs":self.pairs});
        }
        if root.get("measurementPlan").is_some() || !requested.is_empty() || !self.groups.is_empty()
        {
            exp["measurementPlan"] =
                json!({"version":1,"channels":requested,"analysis":false,"groups":self.groups});
        }
        Ok(exp)
    }
}
