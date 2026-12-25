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
        for key in ["p", "n", "controlP", "controlN"] {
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
        let (id, ty, p, n) = (
            text(item, "id")?,
            text(item, "type")?,
            text(item, "p")?,
            text(item, "n")?,
        );
        ensure!(p != n, "{id}: identical terminals");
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
            fields(item, &["resistanceSource"])?;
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
            let value = number(item, "value", id)?;
            if matches!(kind, Kind::R | Kind::L | Kind::C) {
                ensure!(
                    value > 0. && (kind != Kind::R || value.recip().is_finite()),
                    "{id}: invalid passive value"
                );
            }
            if matches!(kind, Kind::C | Kind::L) {
                let initial = if kind == Kind::C {
                    "initialVoltage"
                } else {
                    "initialCurrent"
                };
                fields(item, &["value", initial])?;
                net.initial.insert(
                    id.into(),
                    if item.get(initial).is_none() {
                        0.
                    } else {
                        number(item, initial, id)?
                    },
                );
            } else {
                fields(item, &["value"])?;
            }
            net.linear.push(Element::new(kind, id, p, n, value));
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
            if matches!(kind, DeviceKind::Igbt | DeviceKind::Switch) {
                fields(item, &["model", "drive", "thresholdVoltage"])?;
                if item.get("thresholdVoltage").is_some() {
                    ensure!(
                        number(item, "thresholdVoltage", id)? > 0.,
                        "{id}：门极阈值须为有限正数。"
                    );
                }
            } else {
                fields(item, &["model", "drive"])?;
            }
            let drive = text(item, "drive")?;
            ensure!(
                flat.is_some() || gates.contains(drive),
                "{id}: expected scalar dimensionless signal input: {drive}"
            );
            d.drive = drive.into();
        } else {
            fields(item, &["model"])?;
        }
        if kind == DeviceKind::Igbt || (flat.is_some() && item.get("model").is_none()) {
            // 旧卡引用仍须验签，但理想 IGBT 不采用 MOS 的漏电、导通电阻或体二极管。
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
