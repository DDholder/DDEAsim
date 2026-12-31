//! Frozen circuit adapter. Never reopen model files after digest verification.
use crate::{Device, DeviceKind, Element, Kind, Network};
use anyhow::{Result, anyhow, bail, ensure};
use ddea_project::BuckPlant;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

fn text<'a>(item: &'a Value, key: &str) -> Result<&'a str> {
    item[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("{}: expected nonempty {key}", item["id"]))
}
fn number(item: &Value, key: &str, path: &str) -> Result<f64> {
    item[key]
        .as_f64()
        .filter(|x| x.is_finite())
        .ok_or_else(|| anyhow!("{path}: expected finite {key}"))
}
fn fields(item: &Value, allowed: &[&str]) -> Result<()> {
    let Some(map) = item.as_object() else {
        bail!("expected component object")
    };
    for key in map.keys() {
        ensure!(
            matches!(key.as_str(), "id" | "type" | "p" | "n") || allowed.contains(&key.as_str()),
            "{}: unexpected field {key}",
            item["id"]
        );
    }
    Ok(())
}

fn engineering(item: &Value) -> Result<bool> {
    match item.get("modelLevel") {
        None => Ok(false),
        Some(level) if level == "ideal" => Ok(false),
        Some(level) if level == "engineering" => Ok(true),
        _ => bail!("{} 的模型等级无效。", item["id"]),
    }
}

fn parasitic(item: &Value, key: &str) -> Result<f64> {
    let Some(raw) = item.get(key) else {
        return Ok(0.);
    };
    raw.as_f64()
        .filter(|x| x.is_finite() && (*x == 0. || *x > 0. && x.recip().is_finite()))
        .ok_or_else(|| anyhow!("{} 的 {key} 须为非负有限数。", item["id"]))
}

/// 展开在冻结网表之外，原始 ID 仍指向储能元件或独立源，互感、初值与源阶跃
/// 因此保持原有引用。串联寄生从正端依次接入，漏电阻跨在理想电容两端。
fn add_linear(net: &mut Network, item: &Value, mut part: Element) -> Result<()> {
    let allowed: &[&str] = match part.kind {
        Kind::L => &[
            "value",
            "initialCurrent",
            "modelLevel",
            "dcr",
            "temperatureC",
            "temperatureCurve",
        ],
        Kind::C => &[
            "value",
            "initialVoltage",
            "modelLevel",
            "esr",
            "esl",
            "leakageResistance",
        ],
        Kind::Voltage => &[
            "value",
            "modelLevel",
            "internalResistance",
            "pwmDrive",
            "lowVoltage",
            "signalControl",
        ],
        Kind::Current => &["value", "signalControl"],
        Kind::R => &["value", "powerRole"],
        _ => &["value"],
    };
    fields(item, allowed)?;
    if matches!(part.kind, Kind::C | Kind::L) {
        let key = if part.kind == Kind::C {
            "initialVoltage"
        } else {
            "initialCurrent"
        };
        let initial = item
            .get(key)
            .map_or(Ok(0.), |_| number(item, key, &part.id))?;
        net.initial.insert(part.id.clone(), initial);
    }
    let enabled = engineering(item)?;
    let mut series = |kind, key| -> Result<()> {
        let value = parasitic(item, key)?;
        if value > 0. && enabled {
            let node = format!("/{key}/{}", part.id);
            net.linear
                .push(Element::new(kind, &node, &part.p, &node, value));
            if kind == Kind::L {
                net.initial.insert(node.clone(), 0.);
            }
            part.p = node;
        }
        Ok(())
    };
    match part.kind {
        Kind::L => series(Kind::R, "dcr")?,
        Kind::Voltage => series(Kind::R, "internalResistance")?,
        Kind::C => {
            series(Kind::R, "esr")?;
            series(Kind::L, "esl")?;
            if item.get("leakageResistance").is_some() {
                let r = parasitic(item, "leakageResistance")?;
                ensure!(
                    r > 0. && r.recip().is_finite(),
                    "{} 的漏电阻须为正数且电导有限。",
                    part.id
                );
                if enabled {
                    net.linear.push(Element::new(
                        Kind::R,
                        &format!("/leakage/{}", part.id),
                        &part.p,
                        &part.n,
                        r,
                    ));
                }
            }
        }
        _ => {}
    }
    net.linear.push(part);
    Ok(())
}

/// Compile only the circuit. Input ports identify drives, not an executable
/// experiment, controller or script.
pub fn network_from_snapshot(snapshot: &Value, root: &Path) -> Result<Network> {
    compile_network(snapshot, root, &BTreeMap::new(), None)
}

/// 从同一份冻结输入生成初始网络与后续调阻计划。模型卡仍对原始快照验签，
/// 不把可变电阻改写成普通电阻后再尝试授权或重新计算摘要。
pub fn buck_network_from_snapshot(snapshot: &Value, root: &Path) -> Result<(Network, BuckPlant)> {
    let plant = BuckPlant::from_model(&snapshot["model"])?;
    let loads = plant
        .loads
        .iter()
        .map(|v| (v.id.as_str(), v.initial))
        .collect();
    let network = compile_network(snapshot, root, &loads, None)?;
    Ok((network, plant))
}

/// 直接从已验签的快照重建通用支路，不接受外部传入的已展平模型。
pub fn circuit_network(snapshot: &Value, root: &Path) -> Result<Network> {
    let mut plan = ddea_project::circuit_plan(snapshot)?;
    // 每个参考域单独消元。域间未加入连接，禁止跨域采样由计划层保证。
    let domains = plan["referenceDomains"].take();
    for c in plan["components"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter(|c| c["type"] != "Mutual")
    {
        for key in ["p", "n", "controlP", "controlN", "gate"] {
            if let Some(name) = c[key].as_str()
                && domains[name] == name
            {
                c[key] = Value::from("0");
            }
        }
    }
    let parts = plan["components"].as_array().unwrap();
    let inputs = ddea_project::circuit_loads(&snapshot["model"]["experiment"], parts)?;
    let initial = inputs
        .iter()
        .map(|(id, source)| Ok((id.as_str(), source.sample(0.)?)))
        .collect::<Result<_>>()?;
    compile_network(snapshot, root, &initial, Some(parts))
}

fn compile_network(
    snapshot: &Value,
    root: &Path,
    loads: &BTreeMap<&str, f64>,
    flat: Option<&[Value]>,
) -> Result<Network> {
    let bytes = ddea_project::read_verified_models(snapshot, root)?;
    let doc = &snapshot["model"];
    ensure!(
        doc["kind"] == "circuit",
        "Expected a circuit project with components"
    );
    let parts = flat
        .or_else(|| doc["components"].as_array().map(Vec::as_slice))
        .filter(|x| !x.is_empty())
        .ok_or_else(|| anyhow!("Expected a circuit project with components"))?;
    let mut gates = BTreeSet::new();
    for port in doc["ports"]
        .as_array()
        .ok_or_else(|| anyhow!("Expected ports"))?
    {
        if port["direction"] == "input"
            && port["kind"] == "signal"
            && port["width"].as_f64() == Some(1.)
            && port["unit"] == "1"
        {
            gates.insert(text(port, "portId")?);
        }
    }
    let mut cards = BTreeMap::new();
    for (name, content) in bytes {
        ensure!(!content.contains(&0), "{name}: embedded NUL");
        let card = ddea_project::parse_json(&content).map_err(|e| anyhow!("{name}: {e}"))?;
        cards.insert(name, card);
    }
    let mut net = Network::default();
    for item in parts {
        // 只有通用电路计划会校验温度表并在展平副本上计算工作点参数。
        if flat.is_none() {
            ensure!(
                item.get("temperatureC").is_none() && item.get("temperatureCurve").is_none(),
                "温度表仅适用于通用 L1 电路。"
            );
        }
        let (id, ty, p, n) = (
            text(item, "id")?,
            text(item, "type")?,
            text(item, "p")?,
            text(item, "n")?,
        );
        ensure!(p != n, "{id}: identical terminals");
        if let Some(role) = item.get("powerRole") {
            ensure!(
                matches!(ty, "R" | "VariableResistor")
                    && matches!(role.as_str(), Some("load" | "loss")),
                "{id} 的功率用途无效。"
            );
        }
        if flat.is_some() && ty == "StateSpace" {
            fields(
                item,
                &["controlP", "controlN", "a", "b", "c", "d", "initial"],
            )?;
            // x' = a x + b u，y = c x + d u。额外的未知量是数学状态，
            // 只经受控源读取输入；输出支路保留原始器件 ID 与电流方向。
            let u = text(item, "controlP")?;
            let v = text(item, "controlN")?;
            let x = format!("/state/{id}");
            let z = format!("/feedthrough/{id}");
            net.initial.insert(x.clone(), number(item, "initial", id)?);
            net.linear.extend([
                Element::new(Kind::C, &x, &x, "0", 1.),
                Element::new(
                    Kind::VCCS,
                    &format!("/a/{id}"),
                    "0",
                    &x,
                    number(item, "a", id)?,
                )
                .voltage_control(&x, "0"),
                Element::new(
                    Kind::VCCS,
                    &format!("/b/{id}"),
                    "0",
                    &x,
                    number(item, "b", id)?,
                )
                .voltage_control(u, v),
                Element::new(Kind::VCVS, id, p, &z, number(item, "c", id)?)
                    .voltage_control(&x, "0"),
                Element::new(Kind::VCVS, &z, &z, n, number(item, "d", id)?).voltage_control(u, v),
            ]);
            continue;
        }
        if flat.is_some() && matches!(ty, "VCCS" | "VCVS" | "CCCS" | "CCVS" | "Mutual") {
            let kind = match ty {
                "VCCS" => Kind::VCCS,
                "VCVS" => Kind::VCVS,
                "CCCS" => Kind::CCCS,
                "CCVS" => Kind::CCVS,
                _ => Kind::Mutual,
            };
            let e = Element::new(kind, id, p, n, number(item, "value", id)?);
            net.linear.push(match kind {
                Kind::VCCS | Kind::VCVS => {
                    fields(item, &["value", "controlP", "controlN"])?;
                    e.voltage_control(text(item, "controlP")?, text(item, "controlN")?)
                }
                Kind::CCCS | Kind::CCVS => {
                    fields(item, &["value", "controlBranch"])?;
                    e.current_control(text(item, "controlBranch")?)
                }
                _ => {
                    fields(item, &["value"])?;
                    e
                }
            });
            continue;
        }
        if ty == "VariableResistor" {
            if flat.is_some() && item.get("signalControl").is_some() {
                fields(item, &["signalControl", "powerRole", "value"])?;
                text(item, "signalControl")?;
                // 在第一次装配前，编译器会写入所连接信号的初值。
                let initial = item
                    .get("value")
                    .map_or(Ok(1.), |_| number(item, "value", id))?;
                net.linear.push(Element::new(Kind::R, id, p, n, initial));
                continue;
            }
            fields(item, &["resistanceSource", "powerRole"])?;
            let initial = loads
                .get(id)
                .ok_or_else(|| anyhow!("{id}：可变电阻须绑定已编译的数值信号源。"))?;
            net.linear.push(Element::new(Kind::R, id, p, n, *initial));
            continue;
        }
        let kind = match ty {
            "R" => Some(Kind::R),
            "L" => Some(Kind::L),
            "C" => Some(Kind::C),
            "Voltage" => Some(Kind::Voltage),
            "Current" => Some(Kind::Current),
            _ => None,
        };
        if let Some(kind) = kind {
            let value = if flat.is_some()
                && matches!(kind, Kind::Voltage | Kind::Current)
                && item.get("signalControl").is_some()
            {
                text(item, "signalControl")?;
                item.get("value")
                    .map_or(Ok(0.), |_| number(item, "value", id))?
            } else {
                number(item, "value", id)?
            };
            if item.get("lowVoltage").is_some() || item.get("pwmDrive").is_some() {
                ensure!(
                    flat.is_some() && kind == Kind::Voltage && item.get("signalControl").is_none(),
                    "{id} 的 PWM 输出必须是独立的双端电压源。"
                );
                text(item, "pwmDrive")?;
                if item.get("lowVoltage").is_some() {
                    number(item, "lowVoltage", id)?;
                }
            }
            if matches!(kind, Kind::R | Kind::L | Kind::C) {
                ensure!(
                    value > 0. && (kind != Kind::R || value.recip().is_finite()),
                    "{id}: invalid passive value"
                );
            }
            add_linear(&mut net, item, Element::new(kind, id, p, n, value))?;
            continue;
        }
        let kind = match ty {
            "Switch" => DeviceKind::Switch,
            "IGBT" => DeviceKind::Igbt,
            "Mosfet" => DeviceKind::Mosfet,
            "Diode" => DeviceKind::Diode,
            _ => bail!("{id}: unsupported component type {ty}"),
        };
        let mut d = Device::new(kind, id, p, n, "");
        if kind != DeviceKind::Diode {
            if kind == DeviceKind::Igbt {
                fields(
                    item,
                    &[
                        "model",
                        "drive",
                        "gate",
                        "thresholdVoltage",
                        "modelLevel",
                        "saturationVoltage",
                        "onResistance",
                        "temperatureC",
                        "temperatureCurve",
                    ],
                )?;
                let drop = parasitic(item, "saturationVoltage")?;
                let resistance = parasitic(item, "onResistance")?;
                if engineering(item)? {
                    d.forward_voltage = drop;
                    d.on_resistance = resistance;
                }
            } else if flat.is_some() && item.get("model").is_none() {
                let common = &[
                    "drive",
                    "gate",
                    "thresholdVoltage",
                    "modelLevel",
                    "onResistance",
                    "offConductance",
                    "temperatureC",
                    "temperatureCurve",
                ];
                if kind == DeviceKind::Mosfet {
                    fields(
                        item,
                        &[&common[..], &["forwardVoltage", "bodyResistance"]].concat(),
                    )?;
                } else {
                    fields(item, common)?;
                }
            } else {
                fields(item, &["model", "drive", "gate", "thresholdVoltage"])?;
            }
            if item.get("thresholdVoltage").is_some() {
                ensure!(
                    number(item, "thresholdVoltage", id)? > 0.,
                    "{id}：门极阈值须为有限正数。"
                );
            }
            if item.get("gate").is_some() {
                ensure!(
                    flat.is_some() && item.get("drive").is_none(),
                    "{id} 的电气栅极与逻辑驱动不能同时使用。"
                );
                text(item, "gate")?;
                // 求解器的模式向量按器件索引。每个器件由其 G−E 或 G−S 独立判定。
                d.drive = id.into();
            } else {
                let drive = text(item, "drive")?;
                ensure!(
                    flat.is_some() || gates.contains(drive),
                    "{id}: expected scalar dimensionless signal input: {drive}"
                );
                d.drive = drive.into();
            }
        } else if flat.is_some() && item.get("model").is_none() {
            fields(
                item,
                &[
                    "modelLevel",
                    "forwardVoltage",
                    "onResistance",
                    "offConductance",
                    "temperatureC",
                    "temperatureCurve",
                ],
            )?;
        } else {
            fields(item, &["model"])?;
        }
        if flat.is_some()
            && kind != DeviceKind::Igbt
            && item.get("model").is_none()
            && engineering(item)?
        {
            d.on_resistance = parasitic(item, "onResistance")?;
            d.off_conductance = parasitic(item, "offConductance")?;
            d.forward_voltage = parasitic(item, "forwardVoltage")?;
            d.body_resistance = parasitic(item, "bodyResistance")?;
        }
        if kind == DeviceKind::Igbt || (flat.is_some() && item.get("model").is_none()) {
            // 旧卡引用仍须验签，IGBT 导通参数仅取自元件，不能继承 MOS 的特性。
            if item.get("model").is_some() {
                ensure!(
                    cards.contains_key(text(item, "model")?),
                    "{id}：找不到已验证的模型卡。"
                );
            }
            net.devices.push(d);
            continue;
        }
        let name = text(item, "model")?;
        let card = cards
            .get(name)
            .ok_or_else(|| anyhow!("{id}: missing model {name}"))?;
        let parameter = |section: &str, key: &str| -> Result<f64> {
            let path = format!("{name}/{section}");
            ensure!(card.get(section).is_some(), "Missing model section: {path}");
            let value = number(&card[section], key, &path)?;
            ensure!(value >= 0., "{path}: negative {key}");
            Ok(value)
        };
        if kind != DeviceKind::Diode {
            d.on_resistance = parameter("switch", "onResistance")?;
            d.off_conductance = parameter("switch", "offConductance")?;
        }
        if kind != DeviceKind::Switch {
            d.forward_voltage = parameter("diode", "forwardVoltage")?;
            let r = parameter("diode", "onResistance")?;
            if kind == DeviceKind::Mosfet {
                d.body_resistance = r;
            } else {
                d.on_resistance = r;
                if card["diode"].get("offConductance").is_some() {
                    d.off_conductance = parameter("diode", "offConductance")?;
                }
            }
        }
        net.devices.push(d);
    }
    Ok(net)
}
