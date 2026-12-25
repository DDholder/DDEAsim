//! 工程参数、内部未知量预算与可重放的功率通道目录。
use super::{Flat, error};
use anyhow::Result;
use serde_json::{Value, json};

pub(super) fn validate(item: &Value, pointer: &str) -> Result<()> {
    let id = &item["id"];
    let fail = |key: &str, reason: &str| {
        error(
            "circuit.parameter",
            &format!("{pointer}/{key}"),
            format!("{id} {reason}"),
        )
    };
    let fields: &[(&str, &str)] = match item["type"].as_str() {
        Some("L") => &[("dcr", "绕组直流电阻")],
        Some("C") => &[
            ("esr", "等效串联电阻"),
            ("esl", "等效串联电感"),
            ("leakageResistance", "漏电阻"),
        ],
        Some("Voltage") => &[("internalResistance", "电源内阻")],
        Some("IGBT") => &[
            ("saturationVoltage", "饱和压降"),
            ("onResistance", "导通电阻"),
        ],
        _ => &[],
    };
    if let Some(level) = item.get("modelLevel")
        && (fields.is_empty() || !matches!(level.as_str(), Some("ideal" | "engineering")))
    {
        return Err(fail(
            "modelLevel",
            "模型级别无效，请选择理想模型或工程模型。",
        ));
    }
    if let Some(role) = item.get("powerRole")
        && (!matches!(item["type"].as_str(), Some("R" | "VariableResistor"))
            || !matches!(role.as_str(), Some("load" | "loss")))
    {
        return Err(fail("powerRole", "电阻的功率用途应为负载或损耗。"));
    }
    for &(key, label) in fields {
        let Some(v) = item.get(key) else { continue };
        let positive = key == "leakageResistance";
        if !v.as_f64().is_some_and(|x| {
            x.is_finite() && (x > 0. && x.recip().is_finite() || !positive && x == 0.)
        }) {
            let range = if positive {
                "有限正数，开路时请留空"
            } else {
                "有限非负数"
            };
            return Err(fail(key, &format!("{label}须为{range}。")));
        }
    }
    Ok(())
}

pub(super) fn additional_rows(item: &Value) -> usize {
    if item["modelLevel"] != "engineering" {
        return 0;
    }
    let enabled = |k: &str| usize::from(item[k].as_f64().is_some_and(|x| x > 0.));
    // 串联元件各引入一个节点，ESL 另有一个支路电流未知量。
    match item["type"].as_str() {
        Some("Voltage") => enabled("internalResistance"),
        Some("L") => enabled("dcr"),
        Some("C") => enabled("esr") + 2 * enabled("esl"),
        Some("IGBT") => 2 * enabled("saturationVoltage") * enabled("onResistance"),
        _ => 0,
    }
}

pub(super) fn has_series_element(item: &Value) -> bool {
    matches!(item["type"].as_str(), Some("Voltage" | "C")) && additional_rows(item) > 0
}

pub(super) fn append_channels(exp: &Value, flat: &Flat, channels: &mut Vec<Value>) -> Result<()> {
    if exp.get("powerAnalysis").is_some_and(|v| !v.is_boolean()) {
        return Err(error(
            "circuit.parameter",
            "/experiment/powerAnalysis",
            "功率统计开关须为布尔值。",
        ));
    }
    if exp["powerAnalysis"] != true
        && !flat
            .parts
            .values()
            .any(|c| c["modelLevel"] == "engineering" || c.get("powerRole").is_some())
    {
        return Ok(());
    }
    for (id, c) in &flat.parts {
        if flat.ammeters.contains(id) {
            continue;
        }
        let mut add = |role: &str, label: &str| {
            for (prefix, kind, unit, quantity) in
                [("P", "power", "W", "功率"), ("E", "energy", "J", "能量")]
            {
                channels.push(json!({
                    "id": format!("{prefix}{}",json!([role,id])), "kind":kind,
                    "name":format!("{id} {label}{quantity}"),"unit":unit,"side":"right",
                    "component":id,"role":role
                }));
            }
        };
        match c["type"].as_str() {
            Some("Voltage") => {
                add("input", "输入");
                if c["modelLevel"] == "engineering" {
                    add("loss", "内阻损耗");
                }
            }
            Some("Current" | "VCVS" | "VCCS" | "CCVS" | "CCCS" | "StateSpace") => {
                add("input", "输入")
            }
            Some("R" | "VariableResistor") if c["powerRole"] != "loss" => add("load", "负载"),
            Some("Mutual") => (),
            _ => add("loss", "损耗"),
        }
    }
    Ok(())
}
