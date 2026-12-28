//! PWM 与可变电阻共用的内置数值源。按工作台信号公式采样，不解释表达式或接线。
use crate::Diagnostics;
use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::TAU;

const PATH: &str = "/experiment/dutySource";

fn invalid(pointer: &str, message: &str) -> anyhow::Error {
    Diagnostics::one("trust.denied", pointer, message).into()
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Periodic {
    id: String,
    amplitude: f64,
    frequency: f64,
    phase: f64,
    bias: f64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", deny_unknown_fields, rename_all_fields = "camelCase")]
pub(super) enum Signal {
    Constant {
        id: String,
        value: f64,
    },
    Step {
        id: String,
        step_time: f64,
        initial_value: f64,
        final_value: f64,
    },
    Ramp {
        id: String,
        start_time: f64,
        initial_value: f64,
        slope: f64,
    },
    SineWave(Periodic),
    TriangleWave(Periodic),
    Sawtooth(Periodic),
    PulseGenerator {
        id: String,
        amplitude: f64,
        period: f64,
        pulse_width: f64,
        phase_delay: f64,
    },
    Clock {
        id: String,
    },
}

#[derive(Debug)]
pub struct DutySource(Signal, String);

/// 离散控制任务在自己的触发时刻采样原始信号，不施加占空比或电阻约束。
#[derive(Debug)]
pub struct ControlSource(Signal, String);

impl ControlSource {
    pub fn parse(raw: &Value, path: &str) -> Result<Self> {
        let DutySource(signal, path) = DutySource::parse(raw, path)?;
        Ok(Self(signal, path))
    }

    pub fn sample(&self, time: f64) -> Result<f64> {
        self.0.sample(time, &self.1)
    }

    /// 连续信号直接接入能量表时，按源函数从零时刻积分，避免记录或控制时钟改变能量。
    pub fn integral(&self, time: f64) -> Result<f64> {
        let value = match &self.0 {
            Signal::Clock { .. } => 0.5 * time * time,
            Signal::Ramp {
                start_time,
                initial_value,
                slope,
                ..
            } => initial_value * time + 0.5 * slope * (time - start_time).max(0.).powi(2),
            Signal::SineWave(p) => {
                let half = 0.5 * TAU * p.frequency * time;
                // 采用和差化积，避免短时间段两个接近的余弦值相减。
                let sinc = if half == 0. { 1. } else { half.sin() / half };
                time * (p.bias + p.amplitude * (p.phase + half).sin() * sinc)
            }
            Signal::TriangleWave(p) => {
                // 完整周期的交流分量积分为零，只需计算两个端点的周期内原函数。
                let primitive = |cycles: f64| {
                    let phase = cycles - cycles.floor();
                    let local = if phase <= 0.5 { phase } else { phase - 1. };
                    local * (2. * local.abs() - 1.)
                };
                let start = p.phase / TAU;
                p.bias * time
                    + p.amplitude * (primitive(start + p.frequency * time) - primitive(start))
                        / p.frequency
            }
            _ => return Err(invalid(&self.1, "此信号应按离散保持区间积分。")),
        };
        if value.is_finite() {
            Ok(value)
        } else {
            Err(invalid(&self.1, "连续信号积分溢出。"))
        }
    }
}

/// 电阻取值与拓扑无关，阶跃按秒精确排入事件队列，其余波形由求值器采样。
#[derive(Clone)]
pub struct ResistanceInput(Signal, String);

impl ResistanceInput {
    pub fn sample(&self, time: f64) -> Result<f64> {
        let ohms = self.0.sample(time, &self.1)?;
        if ohms <= 0. || !ohms.recip().is_finite() {
            return Err(invalid(&self.1, "可变电阻须为有限正数，且倒数有限。"));
        }
        Ok(ohms)
    }

    pub fn continuous(&self) -> bool {
        !matches!(self.0, Signal::Constant { .. } | Signal::Step { .. })
    }

    pub fn step(&self) -> Option<(f64, f64)> {
        match self.0 {
            Signal::Step {
                step_time,
                initial_value,
                final_value,
                ..
            } if step_time > 0. && initial_value != final_value => Some((step_time, final_value)),
            _ => None,
        }
    }
}

pub fn circuit_loads(exp: &Value, parts: &[Value]) -> Result<BTreeMap<String, ResistanceInput>> {
    let mut sources = BTreeMap::new();
    let mut used = BTreeSet::new();
    let mut bindings = BTreeMap::new();
    let raw: &[Value] = match exp.get("signals") {
        None => &[],
        Some(Value::Array(rows)) => rows,
        _ => return Err(invalid("/experiment/signals", "信号源须为数组。")),
    };
    for (i, item) in raw.iter().enumerate() {
        let path = format!("/experiment/signals/{i}");
        let id = item["id"].as_str().unwrap_or("");
        if id.trim().is_empty() || sources.contains_key(id) || parts.iter().any(|c| c["id"] == id) {
            return Err(invalid(
                &path,
                "信号源标识须非空且不能与元件或其他信号源重名。",
            ));
        }
        let source = ResistanceInput(Signal::parse(item, &path)?, path);
        source.sample(0.)?;
        if let Some((t, _)) = source.step() {
            source.sample(t)?;
        }
        sources.insert(id, source);
    }
    for (i, part) in parts
        .iter()
        .enumerate()
        .filter(|(_, c)| c["type"] == "VariableResistor")
    {
        if part.get("signalControl").is_some() {
            if part.get("resistanceSource").is_some() {
                return Err(invalid(
                    "/components/signalControl",
                    "可变电阻只能有一个阻值输入。",
                ));
            }
            continue;
        }
        let id = part["resistanceSource"].as_str().unwrap_or("");
        let source = sources.get(id).ok_or_else(|| {
            invalid(
                &format!("/components/{i}/resistanceSource"),
                "找不到可变电阻引用的信号源。",
            )
        })?;
        used.insert(id);
        bindings.insert(part["id"].as_str().unwrap_or("").into(), source.clone());
    }
    if used.len() != sources.len() {
        return Err(invalid(
            "/experiment/signals",
            "存在未绑定可变电阻的信号源。",
        ));
    }
    Ok(bindings)
}

impl DutySource {
    pub fn parse(raw: &Value, path: &str) -> Result<Self> {
        let signal = Signal::parse(raw, path)?;
        if raw["id"].as_str().is_none_or(|s| s.trim().is_empty()) {
            return Err(invalid(path, "信号源标识不能为空。"));
        }
        Ok(Self(signal, path.to_owned()))
    }

    pub(super) fn compile(model: &Value) -> Result<Option<Self>> {
        let exp = &model["experiment"];
        let Some(raw) = exp.get("dutySource") else {
            return Ok(None);
        };
        if exp.get("fixedDuty").is_some() {
            return Err(invalid(PATH, "占空比信号源和固定占空比不能同时指定。"));
        }
        let signal = Signal::parse(raw, PATH)?;
        let id = &raw["id"];
        if id.as_str().is_none_or(|s| s.trim().is_empty())
            || model["components"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|part| part["id"] == *id)
        {
            return Err(invalid(
                "/experiment/dutySource/id",
                "信号源标识须非空且不能与电路元件重名。",
            ));
        }
        // 一个源可以同时接入电阻与 PWM，但两个冻结定义必须一致。
        for load in exp["signals"].as_array().into_iter().flatten() {
            if load["id"] == *id && Signal::deserialize(load).as_ref().ok() != Some(&signal) {
                return Err(invalid(PATH, "同名的电阻和占空比信号源定义不一致。"));
            }
        }
        Ok(Some(Self(signal, PATH.into())))
    }

    /// 时间取自 PWM 周期起点的绝对刻度。只对占空比做限幅，负载直接使用原值。
    pub fn sample(&self, time: f64) -> Result<f64> {
        Ok(self.0.sample(time, &self.1)?.clamp(0., 1.))
    }
}

impl Signal {
    pub(super) fn parse(raw: &Value, path: &str) -> Result<Self> {
        let signal = Signal::deserialize(raw).map_err(|_| {
            invalid(
                path,
                "须为受支持的单个数值信号源，参数须为数值，且不能缺少或多出字段。",
            )
        })?;
        match &signal {
            Signal::Step { step_time, .. } if *step_time < 0. => {
                return Err(invalid(path, "阶跃时间不能为负。"));
            }
            Signal::Ramp { start_time, .. } if *start_time < 0. => {
                return Err(invalid(path, "斜坡起始时间不能为负。"));
            }
            Signal::SineWave(p) | Signal::TriangleWave(p) | Signal::Sawtooth(p)
                if p.frequency <= 0. =>
            {
                return Err(invalid(path, "信号频率须大于 0 Hz。"));
            }
            Signal::PulseGenerator {
                period,
                pulse_width,
                phase_delay,
                ..
            } if *period <= 0. || !(0.0..=100.0).contains(pulse_width) || *phase_delay < 0. => {
                return Err(invalid(
                    path,
                    "脉冲周期须大于 0 s，脉宽须在 0% 至 100% 之间，延迟不能为负。",
                ));
            }
            _ => {}
        }
        Ok(signal)
    }

    pub(super) fn sample(&self, time: f64, path: &str) -> Result<f64> {
        let reached = |start| time >= start || snap(time / start, time / start) == 1.;
        let phase = |p: &Periodic| {
            let cycles = time * p.frequency + p.phase / TAU;
            let cycles = snap(cycles, cycles.abs());
            cycles - cycles.floor()
        };
        let output = match self {
            Signal::Clock { .. } => time,
            Signal::Constant { value, .. } => *value,
            Signal::Step {
                step_time,
                initial_value,
                final_value,
                ..
            } => {
                if reached(*step_time) {
                    *final_value
                } else {
                    *initial_value
                }
            }
            Signal::Ramp {
                start_time,
                initial_value,
                slope,
                ..
            } => initial_value + slope * (time - start_time).max(0.),
            Signal::SineWave(p) => p.bias + p.amplitude * (TAU * phase(p)).sin(),
            Signal::TriangleWave(p) => p.bias + p.amplitude * (1. - 4. * (phase(p) - 0.5).abs()),
            Signal::Sawtooth(p) => p.bias + p.amplitude * (2. * phase(p) - 1.),
            Signal::PulseGenerator {
                amplitude,
                period,
                pulse_width,
                phase_delay,
                ..
            } => {
                if *pulse_width == 0. || !reached(*phase_delay) {
                    0.
                } else if *pulse_width == 100. {
                    *amplitude
                } else {
                    let cycles = (time - phase_delay) / period;
                    let scale = time / period;
                    if !scale.is_finite() {
                        return Err(invalid(path, "周期过小，无法计算脉冲。"));
                    }
                    if snap(cycles - pulse_width / 100., scale).floor()
                        < snap(cycles, scale).floor()
                    {
                        *amplitude
                    } else {
                        0.
                    }
                }
            }
        };
        if !output.is_finite() {
            return Err(invalid(path, "信号源的输出不是有限数值。"));
        }
        Ok(output)
    }
}

// 与工作台相同：脉冲边沿的舍入误差由绝对时间而非延迟后的周期数决定。
fn snap(x: f64, scale: f64) -> f64 {
    let nearest = x.round();
    if (x - nearest).abs() <= 4. * f64::EPSILON * scale.max(1.) {
        nearest
    } else {
        x
    }
}
