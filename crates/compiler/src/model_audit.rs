//! 从已验签并实际装配的网络读取有效参数。表格只解释 L1 方程，不给器件精度评级。
use ddea_kernel::{Device, DeviceKind, Network};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn parameter(name: &str, value: f64, unit: &str, source: &str) -> Value {
    json!({"name":name, "value":value, "unit":unit, "source":source})
}

fn engineering(part: &Value, key: &str, name: &str, value: f64, unit: &str) -> Value {
    let source = if part["temperatureCurve"][0].get(key).is_some() {
        "固定温度表（覆盖同名常量）"
    } else if part["modelLevel"] == "engineering" && part.get(key).is_some() {
        "元件工程参数"
    } else {
        "理想化缺省值"
    };
    parameter(name, value, unit, source)
}

fn semiconductor(part: &Value, d: &Device, params: &mut Vec<Value>, limits: &mut Vec<String>) {
    use DeviceKind::*;
    let card = part["model"].as_str();
    let mut push = |field, name, value, unit, section| {
        let value = if let Some(id) = card.filter(|_| d.kind != Igbt) {
            let note = if d.kind == Diode && field == "offConductance" && value == 0. {
                "（此项缺省时取零）"
            } else {
                ""
            };
            parameter(name, value, unit, &format!("模型卡 {id} · {section}{note}"))
        } else {
            engineering(part, field, name, value, unit)
        };
        params.push(value);
    };
    let diode = d.kind == Diode;
    let section = if diode { "diode" } else { "switch" };
    push("onResistance", "导通电阻", d.on_resistance, "Ω", section);
    if d.kind != Igbt {
        push(
            "offConductance",
            "截止电导",
            d.off_conductance,
            "S",
            section,
        );
    }
    match d.kind {
        Igbt => {
            push(
                "saturationVoltage",
                "饱和压降截距",
                d.forward_voltage,
                "V",
                "",
            );
            if let Some(id) = card {
                limits.push(format!(
                    "模型卡 {id} 仅核验引用，IGBT 不采用卡中的开关和二极管参数。"
                ));
            }
            limits.push("反向阻断，未计截止漏电、拖尾电流和内部续流支路。".into());
        }
        Diode | Mosfet => {
            push(
                "forwardVoltage",
                if diode {
                    "正向压降"
                } else {
                    "体二极管正向压降"
                },
                d.forward_voltage,
                "V",
                "diode",
            );
            if !diode {
                push(
                    "bodyResistance",
                    "体二极管导通电阻",
                    d.body_resistance,
                    "Ω",
                    "diode",
                );
            }
            limits.push("二极管采用分段线性模型，未计反向恢复和结电容。".into());
        }
        Switch => {}
    }
    if d.on_resistance == 0. && (matches!(d.kind, Mosfet | Switch) || d.forward_voltage == 0.) {
        limits.push("主通道按理想导通处理，不产生导通损耗。".into());
    }
    if d.kind == Mosfet && d.forward_voltage == 0. && d.body_resistance == 0. {
        limits.push("体二极管按理想导通处理。".into());
    }
    if part.get("gate").is_some() {
        params.push(parameter(
            "门极阈值",
            super::electrical::gate_threshold(part),
            "V",
            if part.get("thresholdVoltage").is_some() {
                "元件参数"
            } else {
                "缺省阈值"
            },
        ));
        if part["gate"] == part["n"] {
            limits.push("门极与参考端同网，门极差分电压恒为零。".into());
        }
    }
    if !diode {
        limits.push("未计内部栅电荷、米勒平台和开关过渡损耗。".into());
    }
}

pub(super) fn report(plan: &Value, net: &Network) -> Value {
    let devices: BTreeMap<_, _> = net.devices.iter().map(|d| (d.id.as_str(), d)).collect();
    let branches: BTreeMap<_, _> = net.linear.iter().map(|e| (e.id.as_str(), e)).collect();
    let entries: Vec<_> = plan["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| {
            let id = part["id"].as_str().unwrap();
            let ty = part["type"].as_str().unwrap();
            let mut params = Vec::new();
            let mut limits = Vec::new();
            if let Some(t) = part["temperatureC"].as_f64() {
                params.push(parameter("工作温度", t, "℃", "元件指定"));
                limits.push("固定工作温度，未计算自热反馈。".into());
            }
            if let Some(d) = devices.get(id) {
                semiconductor(part, d, &mut params, &mut limits);
            } else {
                let (name, unit) = match ty {
                    "Voltage" => ("电压", "V"),
                    "Current" => ("电流", "A"),
                    "VariableResistor" | "R" => ("电阻", "Ω"),
                    "C" => ("电容", "F"),
                    "L" => ("电感", "H"),
                    "Mutual" => ("互感", "H"),
                    "VCCS" => ("跨导", "S"),
                    "CCVS" => ("跨阻", "Ω"),
                    _ => ("增益", ""),
                };
                if let Some(branch) = branches.get(id).filter(|_| ty != "StateSpace") {
                    if part.get("pwmDrive").is_some() {
                        params.push(parameter(
                            "高电平",
                            part["value"].as_f64().unwrap(),
                            "V",
                            "PWM 输出",
                        ));
                        params.push(parameter(
                            "低电平",
                            part["lowVoltage"].as_f64().unwrap_or(0.),
                            "V",
                            "PWM 输出",
                        ));
                    } else if branch.signal.is_some() || part.get("signalControl").is_some() {
                        limits.push("实际激励随控制或信号源变化。".into());
                    } else {
                        params.push(parameter(name, branch.value, unit, "预检工作点"));
                    }
                }
                if ty == "StateSpace" {
                    for key in ["a", "b", "c", "d", "initial"] {
                        if let Some(x) = part[key].as_f64() {
                            params.push(parameter(
                                if key == "initial" { "初值" } else { key },
                                x,
                                "",
                                "状态方程",
                            ));
                        }
                    }
                }
                let series: &[(&str, &str, &str)] = match ty {
                    "L" => {
                        limits.push("线性电感，未计磁饱和、磁滞和铁损。".into());
                        &[("dcr", "绕组直流电阻", "Ω")]
                    }
                    "Voltage" => &[("internalResistance", "电源内阻", "Ω")],
                    "C" => &[("esr", "等效串联电阻", "Ω"), ("esl", "等效串联电感", "H")],
                    _ => &[],
                };
                for &(key, label, unit) in series {
                    let x = branches
                        .get(format!("/{key}/{id}").as_str())
                        .map_or(0., |e| e.value);
                    params.push(engineering(part, key, label, x, unit));
                    if x == 0. && unit == "Ω" {
                        limits.push(format!("{label}为零，未计相应损耗。"));
                    }
                }
                if ty == "C" {
                    if let Some(e) = branches.get(format!("/leakage/{id}").as_str()) {
                        params.push(engineering(
                            part,
                            "leakageResistance",
                            "漏电阻",
                            e.value,
                            "Ω",
                        ));
                    } else {
                        limits.push("漏电支路开路。".into());
                    }
                }
            }
            if part["modelLevel"] != "engineering"
                && [
                    "esr",
                    "esl",
                    "leakageResistance",
                    "dcr",
                    "internalResistance",
                    "saturationVoltage",
                    "onResistance",
                ]
                .iter()
                .any(|&k| part.get(k).is_some())
            {
                limits.push("未启用工程模型，元件上的工程参数不参加求解。".into());
            }
            json!({"id":id,"type":ty,"parameters":params,"limitations":limits})
        })
        .collect();
    json!({"devices":entries,"limitations":["损耗取决于导通状态、激励和测量窗口。记录间隔过大时，显示的波形可能漏掉开关边沿或峰值。"]})
}
