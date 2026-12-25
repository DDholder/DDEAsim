//! Frozen circuit adapter. Never reopen model files after digest verification.
use crate::{Device, DeviceKind, Element, Kind, Network};
use anyhow::{Result, anyhow, bail, ensure};
use ddea_project::{BuckLoad, BuckPlant};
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
    compile_network(snapshot, root, &[])
}

/// 从同一份冻结输入生成初始网络与后续调阻计划。模型卡仍对原始快照验签，
/// 不把可变电阻改写成普通电阻后再尝试授权或重新计算摘要。
pub fn buck_network_from_snapshot(snapshot: &Value, root: &Path) -> Result<(Network, BuckPlant)> {
    let plant = BuckPlant::from_model(&snapshot["model"])?;
    let network = compile_network(snapshot, root, &plant.loads)?;
    Ok((network, plant))
}

fn compile_network(snapshot: &Value, root: &Path, loads: &[BuckLoad]) -> Result<Network> {
    let bytes = ddea_project::read_verified_models(snapshot, root)?;
    let doc = &snapshot["model"];
    ensure!(
        doc["kind"] == "circuit",
        "Expected a circuit project with components"
    );
    let parts = doc["components"]
        .as_array()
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
        if ty == "VariableResistor" {
            fields(item, &["resistanceSource"])?;
            let load = loads
                .iter()
                .find(|load| load.id == id)
                .ok_or_else(|| anyhow!("{id}：可变电阻须绑定已编译的 Buck 信号源。"))?;
            net.linear
                .push(Element::new(Kind::R, id, p, n, load.initial));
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
                gates.contains(drive),
                "{id}: expected scalar dimensionless signal input: {drive}"
            );
            d.drive = drive.into();
        } else {
            fields(item, &["model"])?;
        }
        if kind == DeviceKind::Igbt {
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
