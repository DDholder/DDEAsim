//! 只读电路计划。记录重放可以重建描述，无需求解器或动态模块。
use crate::{Diagnostics, canonical_json, instance_plan, sha256, validate_snapshot};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
mod connections;
mod continuous;
mod joint;
mod power;
mod wired;

/// 用户工程入口统一校验。历史作业回放仍由原冻结快照及其记录引擎负责。
pub fn check_wiring_version(doc: &Value) -> Result<()> {
    // 纯信号的实例采样任务借用层级容器，没有电气网络。
    if doc["kind"] != "circuit"
        || (doc["experiment"]["workload"]["kind"] == "instance-samples"
            && doc
                .get("components")
                .is_none_or(|c| c.as_array().is_some_and(Vec::is_empty)))
    {
        return Ok(());
    }
    let check = |model: &Value, location: &str| -> Result<()> {
        if model["kind"] == "circuit"
            && (model["experiment"]["wiringVersion"] != 2
                || model["experiment"]["workload"]["kind"] != "circuit-l1")
        {
            return Err(error(
                "circuit.wiring_version",
                "/experiment/wiringVersion",
                format!(
                    "{location}使用旧版电路格式或不支持的接线版本。请新建电路并通过端口连接控制与测量。原文件保持不变。"
                ),
            ));
        }
        Ok(())
    };
    check(doc, "当前工程")?;
    if let Some(templates) = doc["templates"].as_object() {
        for (path, child) in templates {
            check(child, path)?;
        }
    }
    Ok(())
}

fn error(code: &str, path: &str, message: impl Into<String>) -> anyhow::Error {
    Diagnostics::one(code, path, message).into()
}
fn items<'a>(obj: &'a Value, key: &str) -> Result<&'a [Value]> {
    match obj.get(key) {
        None => Ok(&[]),
        Some(v) => v
            .as_array()
            .map(Vec::as_slice)
            .ok_or_else(|| error("field.array", &format!("/{key}"), "应提供数组。")),
    }
}
fn name<'a>(v: &'a Value, path: &str) -> Result<&'a str> {
    v.as_str()
        .filter(|id| {
            !id.trim().is_empty()
                && id.len() <= 96
                && !id.contains('/')
                && !id.chars().any(char::is_control)
        })
        .ok_or_else(|| {
            error(
                "circuit.open_terminal",
                path,
                "端子或标识未填写，或包含非法分隔符。",
            )
        })
}
fn qualify(path: &str, id: &str) -> String {
    if path.is_empty() {
        id.to_owned()
    } else {
        format!("{path}/{id}")
    }
}

#[derive(Default)]
struct Flat {
    parts: BTreeMap<String, Value>,
    sources: BTreeMap<String, Value>,
    nets: BTreeMap<String, Vec<String>>,
    grounds: Vec<String>,
    local_references: BTreeSet<String>,
    ammeters: BTreeSet<String>,
    wiring: wired::Wiring,
}

impl Flat {
    fn check_constraints(&self, dc: bool) -> Result<()> {
        let mut voltages = BTreeMap::new();
        for (id, item) in &self.parts {
            let ty = item["type"].as_str().unwrap();
            let pointer = self.sources[id]["pointer"].as_str().unwrap();
            for key in ["initialVoltage", "initialCurrent"] {
                if item.get(key).is_some_and(|v| !v.is_number()) {
                    return Err(error(
                        "circuit.parameter",
                        &format!("{pointer}/{key}"),
                        format!("请为 {id} 指定有限的储能初值。"),
                    ));
                }
            }
            // 受控源的初值由第一拍控制及 PWM 装载结果给出，在数值初始化时核对约束。
            if (ty != "Voltage" && (ty != "C" || dc))
                || power::has_series_element(item)
                || item.get("signalControl").is_some()
                || item.get("pwmDrive").is_some()
            {
                continue;
            }
            let (a, b) = (item["p"].as_str().unwrap(), item["n"].as_str().unwrap());
            let key = if ty == "C" { "initialVoltage" } else { "value" };
            let v = if ty == "C" {
                item[key].as_f64().unwrap_or(0.)
            } else {
                item[key].as_f64().ok_or_else(|| {
                    error(
                        "circuit.parameter",
                        &format!("{pointer}/{key}"),
                        format!("{id} 缺少电压值。"),
                    )
                })?
            };
            let (pair, signed) = if a < b { ((a, b), v) } else { ((b, a), -v) };
            if let Some(&(other, expected)) = voltages.get(&pair) {
                let diff: f64 = signed - expected;
                if diff.abs() > 1e-11 * (1. + signed.abs()) {
                    let reason = format!(
                        "{id} 与 {other} 跨接同一对节点，沿 {} 到 {} 的电压分别为 {signed} V 和 {expected} V，请核对初值和极性。",
                        pair.0, pair.1
                    );
                    let mut ds = Diagnostics::one(
                        "circuit.initial_conflict",
                        format!("{pointer}/{key}"),
                        &reason,
                    );
                    ds.push(
                        "circuit.initial_conflict",
                        self.sources[other]["pointer"].as_str().unwrap(),
                        reason,
                    );
                    return Err(ds.into());
                }
            } else {
                voltages.insert(pair, (id, signed));
            }
        }
        Ok(())
    }
    /// 每个导电连通分量必须恰有一个参考。互感和受控源的信号端不提供导电通路。
    fn domains(&self) -> Result<BTreeMap<String, String>> {
        let mut adjacent = BTreeMap::<&str, Vec<&str>>::new();
        for c in self.parts.values().filter(|c| c["type"] != "Mutual") {
            let (p, n) = (c["p"].as_str().unwrap(), c["n"].as_str().unwrap());
            adjacent.entry(p).or_default().push(n);
            adjacent.entry(n).or_default().push(p);
        }
        let mut domains = BTreeMap::new();
        for key in self.nets.keys() {
            if domains.contains_key(key) {
                continue;
            }
            let mut seen = BTreeSet::new();
            let mut stack = vec![key.as_str()];
            while let Some(node) = stack.pop() {
                if seen.insert(node)
                    && let Some(neighbors) = adjacent.get(node)
                {
                    stack.extend(neighbors);
                }
            }
            let mut refs = seen
                .iter()
                .copied()
                .filter(|n| *n == "0" || self.local_references.contains(*n));
            let Some(reference) = refs.next() else {
                return Err(error(
                    "circuit.underdetermined",
                    "/components",
                    format!(
                        "节点 {key} 所在网络缺少参考端，请检查 {:?}。",
                        self.nets[key]
                    ),
                ));
            };
            ensure!(
                refs.next().is_none(),
                "网络 {key} 跨接了不同参考域，请显式绑定公共地。"
            );
            for node in seen {
                domains.insert(node.to_owned(), reference.to_owned());
            }
        }
        for (id, c) in &self.parts {
            if let Some(gate) = c["gate"].as_str() {
                ensure!(
                    domains.get(gate) == domains.get(c["n"].as_str().unwrap()),
                    "{id} 的栅极 G 和发射极或源极不在同一参考域。"
                );
            }
            if let (Some(p), Some(n)) = (c["controlP"].as_str(), c["controlN"].as_str()) {
                ensure!(
                    domains.get(p) == domains.get(n),
                    "{id} 的控制端不可跨参考域测量。"
                );
            }
        }
        Ok(domains)
    }
    fn collect(snapshot: &Value, controllers: &BTreeSet<usize>) -> Result<Self> {
        let root = &snapshot["model"];
        let mut flat = Self::default();
        let tree = if !items(root, "instances")?.is_empty() {
            Some(instance_plan(snapshot)?)
        } else {
            None
        };
        let instances = tree.as_ref().map_or(&[][..], |t| t.instances.as_slice());
        if let Some(t) = &tree {
            ensure!(
                !controllers.is_empty() || t.connections.is_empty(),
                "控制连线未绑定，请使用受支持的控制接口。"
            );
        }
        let mut boundary = BTreeMap::new();
        for slot in 0..instances.len().max(1) {
            let inst = instances.get(slot);
            let (path, source) = inst.map_or(("", ""), |i| (i.path.as_str(), i.source.as_str()));
            let doc = if slot == 0 {
                root
            } else {
                &root["templates"][source]
            };
            if controllers.contains(&slot) {
                continue;
            } // 控制模板由独立端口计划完整校验。
            ensure!(
                (slot == 0 && !controllers.is_empty()) || items(doc, "connections")?.is_empty(),
                "实例 {path} 仍有未解析的信号连线。"
            );
            ensure!(
                doc["kind"] == "circuit",
                "实例 {path} 不是受支持的电路模板。"
            );
            ensure!(
                inst.is_none_or(|i| i.effective.fidelity == "L1"),
                "实例 {path} 需要 L1 保真度。"
            );
            ensure!(
                slot == 0
                    || ((doc.get("experiment").is_none()
                        || root["experiment"]["wiringVersion"] == 2
                            && doc["experiment"]["wiringVersion"] == 2)
                        && items(doc, "resources")?.is_empty()),
                "子电路 {path} 不可声明独立实验或外部资源。"
            );
            let mut local = BTreeMap::new();
            let mut consumed = BTreeSet::new();
            for b in items(doc, "netBindings")?
                .iter()
                .filter(|b| b["instanceId"] == "self")
            {
                let port = name(&b["portId"], "/netBindings/portId")?;
                ensure!(
                    slot != 0
                        && items(doc, "ports")?.iter().any(|p| p["portId"] == port
                            && p["kind"] == "physical"
                            && p["width"] == 1
                            && p["unit"] == "V"),
                    "实例 {path} 的物理端口 {port} 未声明或量纲不匹配。"
                );
                let node = name(&b["node"], "/netBindings/node")?;
                let key = qualify(path, port);
                let parent = boundary
                    .remove(&key)
                    .with_context(|| format!("实例 {path} 的端口 {port} 尚未接线。"))?;
                ensure!(
                    local.insert(node, parent).is_none(),
                    "实例 {path} 的网络 {node} 有多个外部绑定。"
                );
            }
            let net = |n: &str| local.get(n).cloned().unwrap_or_else(|| qualify(path, n));
            if root["experiment"]["wiringVersion"] == 2 {
                flat.wiring.collect(path, doc, &net)?;
            }
            for p in items(doc, "ports")?
                .iter()
                .filter(|p| p["kind"] == "physical")
            {
                ensure!(
                    items(doc, "netBindings")?
                        .iter()
                        .any(|b| b["instanceId"] == "self" && b["portId"] == p["portId"]),
                    "实例 {path} 的端口 {} 未绑定内部网络。",
                    p["portId"]
                );
            }
            for b in items(doc, "netBindings")?
                .iter()
                .filter(|b| b["instanceId"] != "self")
            {
                let child = name(&b["instanceId"], "/netBindings/instanceId")?;
                let key = qualify(
                    &qualify(path, child),
                    name(&b["portId"], "/netBindings/portId")?,
                );
                ensure!(
                    boundary
                        .insert(key.clone(), net(name(&b["node"], "/netBindings/node")?))
                        .is_none(),
                    "端口 {key} 重复绑定。"
                );
            }
            for (i, part) in items(doc, "components")?.iter().enumerate() {
                let pointer = format!("/components/{i}");
                let id = qualify(path, name(&part["id"], &pointer)?);
                flat.sources.insert(
                    id.clone(),
                    json!({"path":path,"source":source,"pointer":pointer}),
                );
                let mut item = part.clone();
                item["id"] = json!(id);
                for key in ["signalControl", "pwmDrive"] {
                    if let Some(target) = part.get(key) {
                        item[key] = json!(qualify(path, name(target, key)?));
                    }
                }
                let ty = match part["type"].as_str().unwrap_or("") {
                    "Ammeter" => {
                        // 串联理想电流表保留支路 ID，由零压降约束求出 p 到 n 的电流。
                        ensure!(
                            part.as_object()
                                .unwrap()
                                .keys()
                                .all(|k| matches!(k.as_str(), "id" | "type" | "p" | "n")),
                            "电流表 {id} 只允许指定正负端。"
                        );
                        ensure!(
                            !items(&root["experiment"], "sources")?
                                .iter()
                                .any(|s| s["component"] == id),
                            "电流表 {id} 不能作为阶跃激励源。"
                        );
                        item["type"] = json!("Voltage");
                        item["value"] = json!(0.0);
                        flat.ammeters.insert(id.clone());
                        "Voltage"
                    }
                    "MOSFET" => {
                        item["type"] = json!("Mosfet");
                        "Mosfet"
                    }
                    other => other,
                };
                if ty == "Ground" {
                    ensure!(
                        part.as_object().unwrap().len() == 2,
                        "{id} 的地标记不能携带额外端子。"
                    );
                    if net("0") != "0" {
                        ensure!(
                            net("0") == qualify(path, "0"),
                            "{id} 的局部地不能接到非参考节点。"
                        );
                        flat.local_references.insert(net("0"));
                    }
                    flat.grounds.push(id);
                    continue;
                }
                ensure!(
                    matches!(
                        ty,
                        "R" | "L"
                            | "C"
                            | "Voltage"
                            | "Current"
                            | "VariableResistor"
                            | "Switch"
                            | "IGBT"
                            | "Diode"
                            | "Mosfet"
                            | "VCCS"
                            | "VCVS"
                            | "StateSpace"
                            | "CCCS"
                            | "CCVS"
                            | "Mutual"
                    ),
                    "{id} 的器件类型 {ty} 尚未绑定 L1 方程。"
                );
                if matches!(ty, "Switch" | "IGBT" | "Mosfet") {
                    ensure!(
                        item.get("gate").is_none() || item.get("drive").is_none(),
                        "{id} 的栅极不能同时绑定驱动标识和电气节点。"
                    );
                    if root["experiment"]["wiringVersion"] == 2 {
                        ensure!(item.get("gate").is_some(), "{id} 的栅极 G 尚未连接。");
                    }
                }
                for key in ["p", "n", "controlP", "controlN", "controlBranch", "gate"] {
                    if key != "p" && key != "n" && part.get(key).is_none() {
                        continue;
                    }
                    let raw = name(&part[key], &format!("{pointer}/{key}")).map_err(|_| {
                        error(
                            "circuit.open_terminal",
                            &format!("{pointer}/{key}"),
                            format!("{id}.{key} 未接完或网络名称无效。"),
                        )
                    })?;
                    let value = if ty == "Mutual" || key == "controlBranch" {
                        qualify(path, raw)
                    } else {
                        let value = net(raw);
                        flat.nets
                            .entry(value.clone())
                            .or_default()
                            .push(format!("{id}.{key}"));
                        value
                    };
                    item[key] = json!(value);
                }
                if let Some(raw) = item.get("parameter") {
                    let k = name(raw, &pointer)?;
                    let value = inst
                        .and_then(|i| i.effective.parameters.get(k))
                        .with_context(|| format!("{id} 引用的参数 {k} 未声明。"))?;
                    consumed.insert(k.to_owned());
                    item.as_object_mut().unwrap().remove("parameter");
                    item["value"] = json!(value);
                }
                if item["p"] == item["n"] {
                    return Err(error(
                        "circuit.short",
                        &pointer,
                        format!("{id} 两端接在同一节点。"),
                    ));
                }
                if matches!(ty, "R" | "L" | "C")
                    && !item["value"]
                        .as_f64()
                        .is_some_and(|v| v > 0. && v.recip().is_finite())
                {
                    return Err(error(
                        "circuit.parameter",
                        &format!("{pointer}/value"),
                        format!("{id} 的参数须为有限正数。"),
                    ));
                }
                power::resolve(&mut item, &pointer)?;
                if ty == "StateSpace" {
                    for key in ["a", "b", "c", "d", "initial"] {
                        ensure!(
                            item[key].as_f64().is_some_and(f64::is_finite),
                            "{id} 缺少连续状态参数 {key}。"
                        );
                    }
                }
                ensure!(
                    flat.parts.insert(id.clone(), item).is_none(),
                    "重复的支路 {id}。"
                );
            }
            if let Some(i) = inst {
                ensure!(
                    consumed.len() == i.effective.parameters.len(),
                    "实例 {path} 存在未使用的参数。"
                );
            }
            ensure!(
                local
                    .values()
                    .all(|v| flat.nets.contains_key(v) || boundary.values().any(|x| x == v)),
                "实例 {path} 存在未使用的端口。"
            );
        }
        ensure!(
            boundary.is_empty(),
            "存在未解析的跨实例端口 {:?}。",
            boundary.keys()
        );
        ensure!(!flat.parts.is_empty(), "请先放置电路元件并完成接线。");
        ensure!(
            flat.nets.contains_key("0"),
            "电路缺少参考节点 0，请连接地。"
        );
        for terminals in flat.nets.values_mut() {
            terminals.sort();
        }
        Ok(flat)
    }
}

fn positive(exp: &Value, key: &str, fallback: f64) -> Result<f64> {
    let x = exp.get(key).map_or(Some(fallback), Value::as_f64);
    x.filter(|v| v.is_finite() && *v > 0.)
        .with_context(|| format!("实验参数 {key} 应为有限正数。"))
}

/// 纯数据计划是持久化和重放的共同依据。就绪状态只由数值层给出。
pub fn circuit_plan(snapshot: &Value) -> Result<Value> {
    validate_snapshot(snapshot)?;
    let model = &snapshot["model"];
    let exp = &model["experiment"];
    if let Some(version) = exp.get("wiringVersion") {
        ensure!(version == 2, "电路接线版本不受支持，请使用新版工程。");
        ensure!(
            ![
                "step",
                "sources",
                "feedback",
                "fixedDuty",
                "dutySource",
                "gateVoltage"
            ]
            .iter()
            .any(|k| exp.get(k).is_some())
                && exp["workload"]["mode"] != "pi",
            "新版电路必须通过元件接线指定激励、反馈和驱动。"
        );
    }
    ensure!(
        exp["workload"]["kind"] == "circuit-l1",
        "此实验缺少可执行的电路仿真配置。"
    );
    let pi = exp["workload"]["mode"] == "pi";
    let joint = joint::Joint::compile(snapshot)?;
    ensure!(
        pi || joint.is_some()
            || exp["workload"]["mode"] == "open"
            || exp["workload"].get("mode").is_none(),
        "未知的控制模式。"
    );
    let sampled = crate::sampled_pi(snapshot)?;
    let mut slots = BTreeSet::new();
    if let Some(pi) = &sampled {
        slots.insert(pi.slot);
    }
    if let Some(j) = &joint {
        slots.extend(&j.slots);
    }
    let mut flat = Flat::collect(snapshot, &slots)?;
    let expanded;
    let exp = if exp["wiringVersion"] == 2 {
        expanded = flat.wiring.expand(exp)?;
        &expanded
    } else {
        exp
    };
    if let Some(j) = &joint {
        continuous::assemble(&mut flat, &j.plan, &exp["coupling"])?;
    }
    flat.check_constraints(exp["initialization"] == "dc")?;
    let domains = flat.domains()?;
    let end = positive(exp, "endTime", 0.)?;
    let frequency = positive(exp, "switchFrequency", 1e5)?;
    let period = positive(
        exp,
        "samplePeriod",
        if pi { frequency.recip() } else { end / 1000. },
    )?;
    let step = positive(exp, "maxStep", period.min(1e-5))?;
    let count = end / period;
    ensure!(
        count <= 1e6 && end / step <= 2e7 && count > 0.,
        "仿真超出采样或积分预算，请缩短时长或调大步长。"
    );
    let samples = if (count - count.round()).abs() <= 8. * f64::EPSILON * count {
        count.round()
    } else {
        count.ceil()
    } as u64
        + 1;
    let mut channels = Vec::new();
    let mut seen = BTreeSet::new();
    let mut voltage = |p: &str, n: &str| -> Result<()> {
        ensure!(
            flat.nets.contains_key(p) && flat.nets.contains_key(n),
            "测量端子 {p}、{n} 引用了不存在的节点。"
        );
        ensure!(
            domains[p] == domains[n],
            "节点 {p}、{n} 不在同一参考域，不能直接做电位差。"
        );
        let id = format!("V{}", json!([p, n]));
        if seen.insert(id.clone()) {
            channels.push(json!({"id":id,"p":p,"n":n,"unit":"V","side":"right","kind":"voltage"}));
        }
        Ok(())
    };
    for (node, reference) in &domains {
        if node != reference {
            voltage(node, reference)?;
        }
    }
    if let Some(obs) = exp.get("observations") {
        ensure!(
            obs["version"] == 1 && obs["pairs"].is_array(),
            "电压观测版本或端子对无效。"
        );
        for pair in items(obs, "pairs")? {
            voltage(
                pair["p"].as_str().unwrap_or(""),
                pair["n"].as_str().unwrap_or(""),
            )?;
        }
    }
    if let Some((p, n)) = sampled
        .as_ref()
        .and_then(|binding| binding.feedback.as_ref())
    {
        voltage(p, n)?;
    }
    if let Some(j) = &joint {
        j.measurements(&exp["coupling"], &flat, &mut voltage)?;
    }
    let mut drives = BTreeSet::new();
    let mut electrical_gates = BTreeSet::new();
    let mut modulators = BTreeSet::new();
    for (id, c) in &flat.parts {
        if c["type"] != "Mutual" {
            channels.push(json!({"id":format!("I{}",json!([id])),"unit":"A","kind":"current","side":"right","component":id,"p":c["p"],"n":c["n"]}));
        }
        if matches!(c["type"].as_str(), Some("Switch" | "IGBT" | "Mosfet")) {
            if c.get("gate").is_some() {
                electrical_gates.insert(id.as_str());
            } else {
                drives.insert(name(&c["drive"], "/components/drive")?);
            }
        }
        if let Some(pwm) = c.get("pwmDrive") {
            let pwm = wired::path_name(pwm, "/components/pwmDrive")?;
            ensure!(
                c["type"] == "Voltage" && modulators.insert(pwm),
                "{id} 的 PWM 输出必须唯一绑定到一个双端电压源。"
            );
            drives.insert(pwm);
        }
    }
    let mut bound = BTreeSet::new();
    if let Some(j) = &joint {
        for drive in items(&j.bindings, "drivers")? {
            for gate in std::iter::once(&drive["id"]).chain(drive.get("lowDrive")) {
                let id = name(gate, "/experiment/coupling/drivers/id")?;
                ensure!(bound.insert(id), "门极 {id} 被多个驱动重复绑定。");
            }
        }
    }
    if let Some(binding) = &sampled {
        bound.insert(binding.drive.as_str());
    }
    let mut signals = BTreeMap::new();
    for item in items(exp, "signals")?
        .iter()
        .chain(exp.get("dutySource"))
        .chain(
            items(exp, "drives")?
                .iter()
                .filter_map(|d| d.get("dutySource")),
        )
    {
        let id = name(&item["id"], "/experiment/signals/id")?;
        let source = crate::signals::Signal::parse(item, "/experiment/signals")?;
        ensure!(
            !flat.parts.contains_key(id)
                && signals
                    .insert(id, source.clone())
                    .is_none_or(|old| old == source),
            "数值源 {id} 与电气元件重名，或各处信号定义不一致。"
        );
    }
    for d in items(exp, "drives")? {
        ensure!(
            bound.insert(wired::path_name(&d["id"], "/experiment/drives")?),
            "驱动标识重复。"
        );
    }
    ensure!(
        bound == drives,
        "门极与驱动未一一绑定，电路需要 {drives:?}，已提供 {bound:?}。"
    );
    ensure!(
        bound.is_disjoint(&electrical_gates),
        "调制器与开关的标识不能重复。"
    );
    for id in bound.into_iter().chain(electrical_gates) {
        channels.push(json!({"id":format!("G{}",json!([id])),"unit":"1","kind":"gate","drive":id,"side":"right"}));
    }
    let mut controls = BTreeSet::new();
    for id in modulators {
        channels.push(json!({"id":format!("D{}",json!([id])),"unit":"1","kind":"duty","drive":id,"side":"right"}));
        controls.insert(id);
    }
    if let Some(binding) = &sampled {
        controls.insert(binding.drive.as_str());
    }
    for block in items(exp, "controls")? {
        ensure!(
            controls.insert(wired::path_name(&block["id"], "/experiment/controls")?),
            "控制块标识重复。"
        );
    }
    for (id, part) in &flat.parts {
        if let Some(source) = part.get("signalControl") {
            let key = wired::path_name(source, "/components/signalControl")?;
            ensure!(
                items(exp, "controls")?
                    .iter()
                    .any(|block| block["id"] == key)
                    && part.get("pwmDrive").is_none(),
                "{id} 缺少唯一的信号输入 {key}。"
            );
        }
    }
    for id in controls {
        let unit = items(exp, "controls")?
            .iter()
            .find(|block| block["id"] == id)
            .and_then(|block| block["unit"].as_str())
            .unwrap_or("1");
        channels.push(json!({"id":format!("Y{}",json!([id])),"unit":unit,"kind":"control","block":id,"side":"right"}));
    }
    if let Some(j) = &joint {
        j.channels(&mut channels)?;
    }
    let feedback_channels = power::select_channels(exp, &flat, &mut channels)?;
    for (alias, key) in &flat.wiring.aliases {
        let mut channel = channels
            .iter()
            .find(|c| c["id"] == *key)
            .with_context(|| format!("端口 {alias} 不能观测信号 {key}。"))?
            .clone();
        channel["id"] = json!(alias);
        channels.push(channel);
    }
    let rows = flat.nets.len() - 1
        + flat
            .parts
            .values()
            .map(power::additional_rows)
            .sum::<usize>()
        + flat
            .parts
            .values()
            .filter(|c| {
                matches!(
                    c["type"].as_str(),
                    Some(
                        "Voltage" | "L" | "VCVS" | "CCVS" | "Switch" | "IGBT" | "Mosfet" | "Diode"
                    )
                )
            })
            .count()
            * 2
        + 4 * flat
            .parts
            .values()
            .filter(|c| c["type"] == "StateSpace")
            .count();
    let estimate = rows.saturating_mul(rows).saturating_mul(192);
    ensure!(
        rows <= 512
            && flat.parts.len() <= 1024
            && channels.len() <= 512
            && channels.len() as u64 * samples <= 8_000_000,
        "电路超过稠密求解或记录预算，预计 {rows} 行，工作区约 {estimate} B，{} 通道，{samples} 帧。",
        channels.len()
    );
    let mut power = model.clone();
    // 接线图包含示波器及仪表。实际驱动和控制已编译到网表和任务中。
    if exp["wiringVersion"] == 2 {
        power["experiment"]
            .as_object_mut()
            .unwrap()
            .remove("wiring");
    }
    power["experiment"]
        .as_object_mut()
        .unwrap()
        .remove("observations");
    power["experiment"]
        .as_object_mut()
        .unwrap()
        .remove("measurementPlan");
    let mut report = json!({
        "format":"ddea.circuit-plan/1","engine":"circuit-l1/1","target":"L1",
        "backend":"dense-tr-bdf2","modelDigest":snapshot["digest"],
        "powerDigest":sha256(canonical_json(&(power,&snapshot["resources"])).as_bytes()),
        "observationDigest":sha256(canonical_json(&channels).as_bytes()),
        "stage":"structural","channels":channels,"samples":samples,"samplePeriod":period,
        "endTime":end,"maxStep":step,"components":flat.parts.into_values().collect::<Vec<_>>(),
        "nets":flat.nets,"sources":flat.sources,"references":flat.grounds,"referenceDomains":domains,
        "budget":{"rows":rows,"workspaceBytes":estimate},"diagnostics":[],
        "controls":items(exp,"controls")?,"drives":items(exp,"drives")?,
        "initialization":exp.get("initialization").cloned().unwrap_or(json!("storage"))
    });
    if exp["wiringVersion"] == 2 {
        report["wiringVersion"] = json!(2);
    }
    if !feedback_channels.is_empty() {
        report["feedbackChannels"] = json!(feedback_channels);
    }
    if let Some(j) = joint {
        report["controlPlan"] = j.plan;
        report["coupling"] = j.bindings;
    }
    report["planDigest"] = json!(sha256(canonical_json(&report).as_bytes()));
    Ok(report)
}
