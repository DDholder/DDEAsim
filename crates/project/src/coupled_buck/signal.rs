//! 耦合 Buck 的 PWM 与可变负载共用数值源。按工作台信号公式采样，不解释表达式或接线。
use super::invalid;
use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;
use std::f64::consts::TAU;

const PATH: &str = "/experiment/dutySource";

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
pub struct DutySource(Signal);

impl DutySource {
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
        Ok(Some(Self(signal)))
    }

    /// 时间取自 PWM 周期起点的绝对刻度。只对占空比做限幅，负载直接使用原值。
    pub fn sample(&self, time: f64) -> Result<f64> {
        Ok(self.0.sample(time, PATH)?.clamp(0., 1.))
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
