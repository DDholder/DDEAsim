//! 工程参数、内部未知量预算与可重放的功率通道目录。
use super::{Flat, error};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;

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

/// 记录清单与反馈分离。命令行未指定清单时保留基础通道，不自动安排整机统计。
pub(super) fn select_channels(
    exp: &Value,
    flat: &Flat,
    channels: &mut Vec<Value>,
) -> Result<Vec<Value>> {
    let Some(plan) = exp.get("measurementPlan") else {
        return Ok(Vec::new());
    };
    ensure!(
        plan["version"] == 1 && plan["analysis"].is_boolean(),
        "测量计划版本或整机分析开关无效。"
    );
    let targets = plan["channels"]
        .as_array()
        .context("测量计划缺少通道列表。")?;
    ensure!(targets.len() <= 512, "测量通道数量超出预算。");
    let mut requested = targets
        .iter()
        .map(|v| v.as_str().context("测量通道标识无效。"))
        .collect::<Result<BTreeSet<_>>>()?;
    let sensors = exp["controls"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|c| c["inputs"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect::<BTreeSet<_>>();
    let mut feedback = Vec::new();
    channels.retain(|c| {
        let id = c["id"].as_str().unwrap();
        if requested.remove(id) {
            return true;
        }
        if sensors.contains(id) {
            feedback.push(c.clone());
        }
        false
    });
    let derived = sensors
        .iter()
        .copied()
        .filter(|key| (key.starts_with("W[") || key.starts_with("J[")) && !requested.contains(key));
    let domains = flat.domains()?;
    for key in requested.iter().copied().chain(derived) {
        let channel = branch_meter(flat, &domains, key)?;
        let destination = if requested.contains(key) {
            &mut *channels
        } else {
            &mut feedback
        };
        destination.push(channel);
    }
    let mut groups = BTreeSet::new();
    for group in super::items(plan, "groups")? {
        let name = super::wired::path_name(&group["id"], "/experiment/measurementPlan/groups")?;
        ensure!(
            groups.insert(name) && groups.len() <= 64,
            "整机分析标识重复或数量过多。"
        );
        for role in ["input", "load", "loss"] {
            if role == "loss" && group.get(role).is_none() {
                continue;
            }
            let signal = group[role]
                .as_str()
                .context("整机分析缺少输入功率或负载功率。")?;
            for (prefix, kind, unit) in [("P", "power", "W"), ("E", "energy", "J")] {
                let mut channel = if signal.starts_with("W[") {
                    branch_meter(flat, &domains, &format!("{unit}{}", &signal[1..]))?
                } else {
                    let key = signal.strip_prefix('Y').context("整机分析需要功率信号。")?;
                    let [power]: [String; 1] =
                        serde_json::from_str(key).context("功率输入标识无效。")?;
                    let block = if unit == "J" {
                        let (path, local) = power.rsplit_once('/').unwrap_or(("", &power));
                        super::qualify(path, &format!("__energy_{local}"))
                    } else {
                        power
                    };
                    ensure!(
                        super::items(exp, "controls")?
                            .iter()
                            .any(|c| c["id"] == block && c["unit"] == unit),
                        "整机分析 {name} 缺少 {block} 的 {unit} 信号。"
                    );
                    json!({"kind":kind,"unit":unit,"side":"right","role":"signal","block":block})
                };
                channel["id"] = json!(format!("{prefix}{}", json!([role, name])));
                channel["name"] = json!(format!(
                    "{name} {}（{unit}）",
                    match role {
                        "input" => "输入",
                        "load" => "负载",
                        _ => "损耗",
                    }
                ));
                channel["source"] = json!(signal);
                channels.push(channel);
            }
        }
    }
    if plan["analysis"] == true {
        append_analysis(flat, channels);
    }
    Ok(feedback)
}

fn branch_meter(
    flat: &Flat,
    domains: &std::collections::BTreeMap<String, String>,
    key: &str,
) -> Result<Value> {
    let (kind, unit, label) = if key.starts_with("W[") {
        ("power", "W", "瞬时功率")
    } else if key.starts_with("J[") {
        ("energy", "J", "累计能量")
    } else {
        anyhow::bail!("测量通道 {key} 不存在。");
    };
    let spec: Value = serde_json::from_str(&key[1..]).context("支路功率测量标识无效。")?;
    let args = spec.as_array().context("支路功率测量参数无效。")?;
    ensure!(
        matches!(args.len(), 2 | 4)
            && matches!(spec[1].as_i64(), Some(-1 | 1))
            && key == format!("{unit}{spec}"),
        "测量方向或通道标识无效。"
    );
    let id = spec[0].as_str().context("请指定测量电流来源。")?;
    let c = flat
        .parts
        .get(id)
        .with_context(|| format!("被测元件 {id} 不存在。"))?;
    ensure!(
        c["type"] != "Mutual" && (args.len() == 4 || !flat.ammeters.contains(id)),
        "请选择有功率端子的被测元件。"
    );
    let (p, n) = if args.len() == 4 {
        (&spec[2], &spec[3])
    } else {
        (&c["p"], &c["n"])
    };
    let (p, n) = (
        p.as_str().context("功率表正端无效。")?,
        n.as_str().context("功率表负端无效。")?,
    );
    ensure!(
        domains.contains_key(p) && domains.get(p) == domains.get(n),
        "功率表电压端子 {p}、{n} 无效或跨参考域。"
    );
    let sign = &spec[1];
    Ok(
        json!({"id":key,"kind":kind,"unit":unit,"side":"right","role":"terminal",
        "name":format!("{id} {label}（{}）",if sign == 1 {"吸收为正"} else {"输出为正"}),
        "component":id,"p":p,"n":n,"sign":sign,"meter":json!([id,p,n]).to_string()}),
    )
}

fn append_analysis(flat: &Flat, channels: &mut Vec<Value>) {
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
}
