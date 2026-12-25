//! 从冻结网表推导输出节点、电感电流方向和负载时序，不改写参与摘要计算的模型。
use super::{BuckTiming, invalid, signal::Signal};
use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// L1 按各支路实际盖章；等效参数用于只接受单组 LC 的分析与短窗。
#[derive(Debug)]
pub struct BuckPlant {
    pub output: String,
    pub inductors: Vec<String>,
    pub bus_v: f64,
    /// 电源与开关之间存在串联电阻时，电源电压不再等于开关输入电压。
    pub has_input_resistance: bool,
    pub inductance_h: f64,
    pub capacitance_f: f64,
    pub initial_voltage: f64,
    pub initial_current: f64,
    /// 未显式配置电压的旧 Switch 保持四列记录。
    pub gate_drive: Option<BuckGateDrive>,
    pub loads: Vec<BuckLoad>,
    /// 以负载元件标识索引；离散事件与短窗的 BuckLoad 格式保持不变。
    pub dynamic_loads: BTreeMap<String, DynamicLoad>,
}

/// 理想浮地驱动，输出为相对发射极的电压；开通命令不代表反向电流也能流过。
#[derive(Clone, Copy, Debug)]
pub struct BuckGateDrive {
    pub high_v: f64,
    pub threshold_v: f64,
    pub igbt: bool,
}

impl BuckGateDrive {
    fn parse(exp: &Value, switch: &Value, index: usize) -> Result<Option<Self>> {
        let igbt = switch["type"] == "IGBT";
        if !igbt && exp.get("gateVoltage").is_none() && switch.get("thresholdVoltage").is_none() {
            return Ok(None);
        }
        let high_v = exp.get("gateVoltage").map_or(Ok(15.), |v| {
            v.as_f64()
                .filter(|x| x.is_finite() && *x >= 0.)
                .ok_or_else(|| {
                    invalid(
                        "/experiment/gateVoltage",
                        "驱动高电平电压须为非负有限数值。",
                    )
                })
        })?;
        let threshold_v = switch.get("thresholdVoltage").map_or(Ok(5.), |v| {
            v.as_f64()
                .filter(|x| x.is_finite() && *x > 0.)
                .ok_or_else(|| {
                    invalid(
                        &format!("/components/{index}/thresholdVoltage"),
                        "门极阈值电压须为有限正数。",
                    )
                })
        })?;
        Ok(Some(Self {
            high_v,
            threshold_v,
            igbt,
        }))
    }

    pub fn enabled(self, vge: f64) -> bool {
        vge > self.threshold_v
    }
}

#[derive(Debug, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuckLoad {
    pub id: String,
    pub initial: f64,
    /// 阶跃的时刻（100 ns 整数刻度）和右值；常量或左右值相同则为空。
    pub step: Option<(u64, f64)>,
}

impl BuckLoad {
    pub fn ohms_at(&self, tick: u64) -> f64 {
        match self.step {
            Some((at, right)) if tick >= at => right,
            _ => self.initial,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DynamicLoad {
    signal: Signal,
    path: String,
}

impl DynamicLoad {
    pub fn ohms_at(&self, tick: u64) -> Result<f64> {
        let value = self
            .signal
            .sample(tick as f64 * BuckTiming::TICK_SECONDS, &self.path)?;
        if value <= 0. || !value.recip().is_finite() {
            return Err(invalid(
                &self.path,
                &format!("第 {tick} 个 100 ns 刻度的可变电阻阻值无效，须为有限正数且倒数有限。"),
            ));
        }
        Ok(value)
    }
}

#[derive(Clone)]
struct Resistance {
    initial: f64,
    step: Option<(u64, f64)>,
    dynamic: Option<DynamicLoad>,
}

fn positive(value: f64, path: &str) -> Result<f64> {
    if value > 0. && value.is_finite() && value.recip().is_finite() {
        Ok(value)
    } else {
        Err(invalid(path, "须为有限正数，且倒数须为有限值。"))
    }
}

fn number(value: &Value, path: &str) -> Result<f64> {
    value
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| invalid(path, "须为有限数值。"))
}

fn text<'a>(value: &'a Value, path: &str) -> Result<&'a str> {
    value
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| invalid(path, "须为非空标识。"))
}

fn change(time: f64, right: f64, path: &str) -> Result<(u64, f64)> {
    // 阶跃允许晚于本次停止时间，缩短仿真窗口不能改变信号定义。
    let tick = BuckTiming::ticks(time / BuckTiming::TICK_SECONDS, 0, (1 << 53) - 1)
        .filter(|_| time >= 0.)
        .ok_or_else(|| invalid(path, "阶跃时间须为非负的 100 ns 整数倍。"))?;
    Ok((tick, positive(right, path)?))
}

fn signals<'a>(exp: &'a Value, parts: &[Value]) -> Result<BTreeMap<&'a str, Resistance>> {
    let mut sources = BTreeMap::new();
    let Some(raw) = exp.get("signals") else {
        return Ok(sources);
    };
    let items = raw
        .as_array()
        .ok_or_else(|| invalid("/experiment/signals", "信号源须为数组。"))?;
    if !items.is_empty() && exp.get("step").is_some() {
        return Err(invalid(
            "/experiment/step",
            "旧负载阶跃与显式信号源不能混用。",
        ));
    }
    for (index, item) in items.iter().enumerate() {
        let path = format!("/experiment/signals/{index}");
        let id = text(&item["id"], &format!("{path}/id"))?;
        // 常量与阶跃仍走原始离散路径；动态源的初值直接用于编译网络。
        let (initial, step, dynamic) = match Signal::parse(item, &path)? {
            Signal::Constant { value, .. } => (value, None, None),
            Signal::Step {
                step_time,
                initial_value,
                final_value,
                ..
            } => (
                initial_value,
                Some(change(step_time, final_value, &path)?),
                None,
            ),
            signal => {
                let load = DynamicLoad {
                    signal,
                    path: path.clone(),
                };
                (load.ohms_at(0)?, None, Some(load))
            }
        };
        let initial = positive(initial, &path)?;
        if parts.iter().any(|c| c["id"] == id)
            || sources
                .insert(
                    id,
                    Resistance {
                        initial,
                        step,
                        dynamic,
                    },
                )
                .is_some()
        {
            return Err(invalid(
                &format!("{path}/id"),
                "信号源标识须非空，且不能与元件或其他信号源重名。",
            ));
        }
    }
    Ok(sources)
}

/// 从电源正端沿普通电阻走到开关正端，每步只允许一条未经过的支路。
/// 不合并或改写网表；其余电阻仍须逐个通过输出负载校验。
fn input_resistors<'a>(
    parts: &'a [Value],
    mut from: &'a str,
    to: &str,
    node: &str,
    output: &str,
) -> Result<BTreeSet<usize>> {
    let mut series = BTreeSet::new();
    while from != to {
        let mut edges = parts.iter().enumerate().filter(|(i, part)| {
            part["type"] == "R" && !series.contains(i) && (part["p"] == from || part["n"] == from)
        });
        let Some((index, part)) = edges.next().filter(|_| edges.next().is_none()) else {
            return Err(invalid(
                "/components",
                "电源正端与开关正端须直连或通过无分支的普通电阻串联。",
            ));
        };
        let path = format!("/components/{index}");
        let other = if part["p"] == from { "n" } else { "p" };
        let next = text(&part[other], &path)?;
        if [from, node, output, "0"].contains(&next) {
            return Err(invalid(
                &path,
                "输入串联电阻不得短接或接到开关输出、输出负载或地。",
            ));
        }
        series.insert(index);
        from = next;
    }
    Ok(series)
}

fn loads(
    exp: &Value,
    parts: &[Value],
    output: &str,
    input_series: &BTreeSet<usize>,
) -> Result<(Vec<BuckLoad>, BTreeMap<String, DynamicLoad>)> {
    let sources = signals(exp, parts)?;
    let mut used = BTreeSet::new();
    let mut legacy = exp.get("step");
    let mut loads = Vec::new();
    let mut dynamic_loads = BTreeMap::new();
    for (index, item) in parts.iter().enumerate() {
        let variable = item["type"] == "VariableResistor";
        if !variable && item["type"] != "R" {
            continue;
        }
        let path = format!("/components/{index}");
        let id = text(&item["id"], &path)?;
        if matches!(
            id,
            "gate" | "pwm.load" | "adc.latch" | "adc.ready" | "isr.write"
        ) {
            return Err(invalid(&path, "负载标识不能与内部事件名冲突。"));
        }
        let series = input_series.contains(&index);
        let load =
            item["p"] == output && item["n"] == "0" || item["n"] == output && item["p"] == "0";
        if !series && !load {
            return Err(invalid(&path, "负载须跨接在输出节点与地之间。"));
        }
        let Resistance {
            initial,
            step,
            dynamic,
        } = if variable {
            if item.get("value").is_some() {
                return Err(invalid(&path, "可变电阻只能由信号源指定阻值。"));
            }
            let source = text(
                &item["resistanceSource"],
                &format!("{path}/resistanceSource"),
            )?;
            used.insert(source);
            sources.get(source).cloned().ok_or_else(|| {
                invalid(
                    &format!("{path}/resistanceSource"),
                    "找不到可变电阻引用的信号源。",
                )
            })?
        } else {
            if item.get("resistanceSource").is_some() {
                return Err(invalid(&path, "普通电阻不接受信号源。"));
            }
            let initial = positive(number(&item["value"], &path)?, &path)?;
            if series {
                continue;
            }
            let step = if let Some(old) = legacy.filter(|s| s["component"] == id) {
                legacy = None;
                let path = "/experiment/step";
                Some(change(
                    number(&old["time"], path)?,
                    number(&old["value"], path)?,
                    path,
                )?)
            } else {
                None
            };
            Resistance {
                initial,
                step,
                dynamic: None,
            }
        };
        if let Some(load) = dynamic {
            dynamic_loads.insert(id.into(), load);
        }
        loads.push(BuckLoad {
            id: id.into(),
            initial,
            step: step.filter(|&(_, right)| initial != right),
        });
    }
    if legacy.is_some() {
        return Err(invalid(
            "/experiment/step/component",
            "旧阶跃须指向实际存在的普通负载电阻。",
        ));
    }
    if used.len() != sources.len() {
        return Err(invalid(
            "/experiment/signals",
            "存在未绑定可变电阻的信号源。",
        ));
    }
    if loads.is_empty() {
        return Err(invalid("/components", "Buck 至少需要一个输出负载。"));
    }
    Ok((loads, dynamic_loads))
}

impl BuckPlant {
    /// 只解析电路和负载；调用方仍须单独验证快照、资源锁、接口及控制器授权。
    pub fn from_model(model: &Value) -> Result<Self> {
        BuckTiming::from_model(model)?;
        let exp = &model["experiment"];
        if model["kind"] != "circuit" || exp["workload"]["kind"] != "buck-g1" {
            return Err(invalid("/experiment/workload", "须为 Buck 电路实验。"));
        }
        let topology = || {
            invalid(
                "/components",
                "须为单电源、单开关、续流二极管和 LC 输出的 Buck 电路，请检查端子与极性。",
            )
        };
        // 限制稠密矩阵规模；并联支路保留独立的初态、元件标识和负载事件。
        let parts = model["components"]
            .as_array()
            .filter(|p| p.len() <= 64)
            .ok_or_else(|| invalid("/components", "Buck 电路须提供不超过 64 个元件的数组。"))?;
        let unique = |kind: &str| {
            let mut items = parts.iter().filter(|c| c["type"] == kind);
            items
                .next()
                .filter(|_| items.next().is_none())
                .ok_or_else(topology)
        };
        let bus = unique("Voltage")?;
        let mut switches = parts
            .iter()
            .enumerate()
            .filter(|(_, c)| matches!(c["type"].as_str(), Some("Switch" | "IGBT")));
        let (switch_index, switch) = switches
            .next()
            .filter(|_| switches.next().is_none())
            .ok_or_else(topology)?;
        let gate_drive = BuckGateDrive::parse(exp, switch, switch_index)?;
        let diode = unique("Diode")?;
        let coil = parts
            .iter()
            .find(|c| c["type"] == "L")
            .ok_or_else(topology)?;
        let input = text(&bus["p"], "/components")?;
        let switch_input = text(&switch["p"], "/components")?;
        let node = text(&switch["n"], "/components")?;
        let output = text(&coil["n"], "/components")?;
        // 资源越界属于授权失败，不能与功率回路的端子或极性错误共用诊断。
        if model["resources"].as_array().map(Vec::len) != Some(1) {
            return Err(invalid("/resources", "Buck 电路只允许一张受验证的模型卡。"));
        }
        let card = text(&model["resources"][0]["relativePath"], "/resources")?;
        if diode["model"] != card
            || ((switch["type"] != "IGBT" || switch.get("model").is_some())
                && switch["model"] != card)
        {
            return Err(invalid(
                "/resources",
                "器件引用的模型与已声明的模型卡不符。",
            ));
        }
        if BTreeSet::from([input, node, output, "0"]).len() != 4
            || bus["n"] != "0"
            || switch["drive"] != "duty"
            || diode["p"] != "0"
            || diode["n"] != node
        {
            return Err(topology());
        }
        let bus_v = positive(number(&bus["value"], "/components")?, "/components")?;
        let mut inductors = Vec::new();
        let mut inductance_h = 0_f64;
        let mut capacitance_f = 0.;
        let mut initial_current = 0.;
        let mut initial_voltage = None;
        let mut ids = BTreeSet::new();
        for (index, item) in parts.iter().enumerate() {
            let path = format!("/components/{index}");
            let id = text(&item["id"], &path)?;
            if !ids.insert(id) {
                return Err(invalid(&path, "元件标识重复。"));
            }
            let value = || positive(number(&item["value"], &path)?, &path);
            let initial = |key: &str| item.get(key).map_or(Ok(0.), |v| number(v, &path));
            match item["type"].as_str() {
                Some("Voltage" | "Switch" | "IGBT" | "Diode" | "R" | "VariableResistor") => (),
                Some("L") if item["p"] == node && item["n"] == output => {
                    let l = value()?;
                    inductance_h = if inductors.is_empty() {
                        l
                    } else {
                        (inductance_h.recip() + l.recip()).recip()
                    };
                    initial_current += initial("initialCurrent")?;
                    inductors.push(id.into());
                }
                Some("C") if item["p"] == output && item["n"] == "0" => {
                    capacitance_f += value()?;
                    let voltage = initial("initialVoltage")?;
                    if initial_voltage
                        .replace(voltage)
                        .is_some_and(|old| old != voltage)
                    {
                        return Err(invalid(&path, "并联电容的初始电压须一致。"));
                    }
                }
                _ => return Err(topology()),
            }
        }
        if !initial_current.is_finite() {
            return Err(invalid("/components", "电感初始总电流超出范围。"));
        }
        let series = input_resistors(parts, input, switch_input, node, output)?;
        let (loads, dynamic_loads) = loads(exp, parts, output, &series)?;
        Ok(Self {
            output: output.into(),
            inductors,
            bus_v,
            has_input_resistance: !series.is_empty(),
            inductance_h: positive(inductance_h, "/components")?,
            capacitance_f: positive(capacitance_f, "/components")?,
            initial_voltage: initial_voltage.ok_or_else(topology)?,
            initial_current,
            gate_drive,
            loads,
            dynamic_loads,
        })
    }
}
