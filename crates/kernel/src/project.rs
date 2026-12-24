//! Frozen circuit adapter. Never reopen model files after digest verification.
use crate::{Device, DeviceKind, Element, Kind, Network};
use anyhow::{Result, anyhow, bail, ensure};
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
            "Mosfet" => DeviceKind::Mosfet,
            "Diode" => DeviceKind::Diode,
            _ => bail!("{id}: unsupported component type {ty}"),
        };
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
        let mut d = Device::new(kind, id, p, n, "");
        if kind != DeviceKind::Diode {
            fields(item, &["model", "drive"])?;
            let drive = text(item, "drive")?;
            ensure!(
                gates.contains(drive),
                "{id}: expected scalar dimensionless signal input: {drive}"
            );
            d.drive = drive.into();
            d.on_resistance = parameter("switch", "onResistance")?;
            d.off_conductance = parameter("switch", "offConductance")?;
        } else {
            fields(item, &["model"])?;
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
