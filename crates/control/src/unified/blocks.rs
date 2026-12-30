use super::Inputs;
use super::models::{self, Plant};
use crate::continuous::StateSpace;
use crate::discrete;
use crate::tuning::{DutyDesign, DutyPlan};
use crate::{DiscretePi, PiConfig, Result};
use ddea_project::ControlSource;
use serde_json::{Value, json};

#[derive(Clone, Copy, Default)]
pub(super) struct Memory {
    pub output: f64,
    pub stored: f64,
    integral: f64,
    filter: f64,
}

pub(super) enum Operator {
    Source(ControlSource),
    Linear { bias: f64, weights: Inputs },
    Plant(Box<Plant>),
    Limit(f64, f64),
    Delay,
    Controller(Controller),
    Scope,
    Unsupported(String),
}

pub(super) struct Controller {
    config: PiConfig,
    initial: Memory,
    derivative: Option<(f64, f64)>,
    c3: Option<Box<DutyPlan>>,
}

pub(super) fn number(p: &Value, key: &str, default: f64) -> Result<f64> {
    p.get(key)
        .map_or(Some(default), Value::as_f64)
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("参数 {key} 必须是有限数值。"))
}

fn alias(p: &Value, primary: &str, backup: &str, default: f64) -> Result<f64> {
    number(
        p,
        if p.get(primary).is_some() {
            primary
        } else {
            backup
        },
        default,
    )
}

fn weight(p: &Value, key: &str, i: usize) -> Result<f64> {
    p["weights"]
        .get(key)
        .or_else(|| p["signs"].get(i))
        .map_or(Some(1.), Value::as_f64)
        .filter(|x| x.is_finite())
        .ok_or_else(|| format!("求和输入 {key} 的权重必须是有限数值。"))
}

impl Operator {
    pub fn compile(
        id: &str,
        kind: &str,
        p: &Value,
        period: f64,
        states: &mut Vec<f64>,
    ) -> Result<(Self, Memory)> {
        let mut initial = Memory::default();
        let op = match kind {
            "StateSpace" | "TransferFn" | "TransferFunction" | "BuckAveragePlant" => {
                let (model, output) = Plant::compile(kind, p, period, states)?;
                initial.output = output;
                return Ok((Self::Plant(Box::new(model)), initial));
            }
            "Gain" => Self::Linear {
                bias: number(p, "bias", 0.)?,
                weights: [("in".to_owned(), number(p, "gain", 1.)?)].into(),
            },
            "Sum" => {
                const MAX_SUM_INPUTS: usize = 256;
                let parse_port = |key: &str| {
                    key.strip_prefix("in")
                        .filter(|s| !s.starts_with('0'))
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|n| (1..=MAX_SUM_INPUTS).contains(n))
                };
                if p.get("weights").is_some_and(|v| {
                    v.as_object().is_none_or(|w| {
                        w.iter()
                            .any(|(key, value)| parse_port(key).is_none() || !value.is_number())
                    })
                }) || p.get("signs").is_some_and(|v| {
                    v.as_array()
                        .is_none_or(|s| s.len() > MAX_SUM_INPUTS || !s.iter().all(Value::is_number))
                }) {
                    return Err(
                        "求和权重须按 in1 至 in256 端口指定，符号须为不超过 256 项的数值数组。"
                            .into(),
                    );
                }
                let mut count = 4usize;
                if let Some(signs) = p.get("signs").and_then(Value::as_array) {
                    count = count.max(signs.len());
                }
                if let Some(w) = p.get("weights").and_then(Value::as_object) {
                    for key in w.keys() {
                        if let Some(n) = parse_port(key) {
                            count = count.max(n);
                        }
                    }
                }
                let mut weights = Inputs::new();
                for i in 0..count {
                    let key = format!("in{}", i + 1);
                    let coefficient = weight(p, &key, i)?;
                    weights.insert(key, coefficient);
                }
                Self::Linear {
                    bias: number(p, "bias", 0.)?,
                    weights,
                }
            }
            "Saturation" | "Limit" => {
                let min = alias(p, "lowerLimit", "min", -1.)?;
                let max = alias(p, "upperLimit", "max", 1.)?;
                if min > max {
                    return Err("限幅下限不能大于上限。".into());
                }
                Self::Limit(min, max)
            }
            "UnitDelay" | "Hold" | "ZOH" => {
                initial.output = alias(p, "initialValue", "initial", 0.)?;
                initial.stored = initial.output;
                let op = if kind == "UnitDelay" {
                    Self::Delay
                } else {
                    // 采样时刻更新，两个任务时刻之间保持上次发布值。
                    Self::Linear {
                        bias: 0.,
                        weights: [("in".to_owned(), 1.)].into(),
                    }
                };
                return Ok((op, initial));
            }
            "PI" | "PID" => {
                if kind == "PI"
                    && ["kd", "filterRadS", "nFilter", "initialFilter"]
                        .iter()
                        .any(|k| p.get(*k).is_some())
                {
                    return Err("PI 不能使用微分参数，请改用滤波 PID。".into());
                }
                let config = PiConfig {
                    kp: number(p, "kp", 0.01)?,
                    ki: number(p, "ki", 10.)?,
                    bias: number(p, "bias", 0.5)?,
                    lower: alias(p, "min", "lowerLimit", 0.05)?,
                    upper: alias(p, "max", "upperLimit", 0.95)?,
                };
                initial.integral = alias(p, "initialIntegral", "initial", 0.)?;
                DiscretePi::new(config, initial.integral)
                    .map_err(|_| "控制器的积分初值须为有限数值，且下限须小于上限。")?;
                let base = config.bias + initial.integral;
                if !base.is_finite() {
                    return Err("控制器初值溢出。".into());
                }
                initial.output = base.clamp(config.lower, config.upper);
                let derivative = if kind == "PID" {
                    let omega = alias(p, "filterRadS", "nFilter", 0.)?;
                    if omega <= 0. {
                        return Err("PID 须声明正的微分滤波角频率 filterRadS 或 nFilter。".into());
                    }
                    initial.filter = number(p, "initialFilter", 0.)?;
                    Some((number(p, "kd", 0.)?, omega))
                } else {
                    None
                };
                let mut controller = Controller {
                    config,
                    initial,
                    derivative,
                    c3: None,
                };
                match p.get("realization") {
                    None if p.get("method").is_none() => {}
                    Some(v) if v == "c3" => {
                        if number(p, "initial", 0.)? != 0.
                            || initial.integral != 0.
                            || initial.filter != 0.
                            || p.get("initialState").is_some()
                        {
                            return Err("C3 只支持零初态，请将初始积分和滤波状态设为零。".into());
                        }
                        let plan=controller.design().compile(period,models::method(p,period)?)
                            .map_err(|_|"C3 参数无效，请确认 0 ≤ 下限 ≤ 偏置 ≤ 上限 ≤ 1 且下限小于上限，并检查离散化系数。")?;
                        controller.c3 = Some(Box::new(plan));
                    }
                    _ => {
                        return Err(
                            "控制器只有显式声明 realization 为 c3 才可指定离散化方法。".into()
                        );
                    }
                }
                return Ok((Self::Controller(controller), initial));
            }
            "Scope" => Self::Scope,
            "Constant" | "Step" | "Ramp" | "SineWave" | "TriangleWave" | "Sawtooth"
            | "PulseGenerator" | "Clock" => {
                let defaults: &[(&str, f64)] = match kind {
                    "Constant" => &[("value", 1.)],
                    "Step" => &[("stepTime", 0.2), ("initialValue", 0.), ("finalValue", 1.)],
                    "Ramp" => &[("startTime", 0.), ("initialValue", 0.), ("slope", 1.)],
                    "PulseGenerator" => &[
                        ("period", 0.5),
                        ("pulseWidth", 50.),
                        ("amplitude", 1.),
                        ("phaseDelay", 0.),
                    ],
                    "Clock" => &[],
                    _ => &[
                        ("frequency", 2.),
                        ("amplitude", 1.),
                        ("phase", 0.),
                        ("bias", 0.),
                    ],
                };
                let mut raw = json!({"type":kind,"id":id});
                for &(key, default) in defaults {
                    raw[key] = json!(number(p, key, default)?);
                }
                Self::Source(ControlSource::parse(&raw, id).map_err(|e| e.to_string())?)
            }
            _ => return Ok((Self::Unsupported(kind.into()), initial)),
        };
        initial.output = number(p, "initial", 0.)?;
        Ok((op, initial))
    }

    pub fn output_port(&self) -> &'static str {
        if let Self::Plant(model) = self {
            model.ports().1
        } else {
            "out"
        }
    }

    pub fn coefficient(&self, port: &str) -> Option<f64> {
        match self {
            Self::Linear { weights, .. } => weights.get(port).copied(),
            Self::Plant(model) => Some(model.system.d),
            _ => None,
        }
    }

    /// C3 的纯积分等零直通实现仅在提交状态时需要本拍误差。
    /// 复位和使能仍是直通输入，Tustin 冻结时的半步修正也可能形成直通。
    pub fn deferred_error(&self) -> bool {
        matches!(self, Self::Controller(c) if c.c3.as_ref().is_some_and(|plan| {
            let model=plan.sampled();
            model.system.d==0. && (model.method==discrete::Method::Zoh || model.system.b[0]==0.)
        }))
    }

    pub fn fixed_period(&self) -> bool {
        matches!(self, Self::Plant(_)) || matches!(self, Self::Controller(c) if c.c3.is_some())
    }

    pub fn extra_states(&self) -> usize {
        match self {
            Self::Delay => 1,
            Self::Controller(c) => 1 + usize::from(c.derivative.is_some()),
            _ => 0,
        }
    }

    pub fn step(
        &self,
        mut memory: Memory,
        inputs: &Inputs,
        time: f64,
        period: f64,
        states: &[f64],
    ) -> Result<(Memory, Value)> {
        memory.output = match self {
            Self::Source(generator) => generator.sample(time).map_err(|e| e.to_string())?,
            Self::Plant(model) => model.bias(states) + model.system.d * inputs[model.ports().0],
            Self::Linear { bias, weights } => inputs
                .iter()
                .fold(*bias, |sum, (key, sample)| sum + weights[key] * sample),
            Self::Limit(min, max) => inputs["in"].clamp(*min, *max),
            Self::Delay => memory.stored,
            Self::Controller(controller) => return controller.step(memory, inputs, period),
            Self::Unsupported(_) | Self::Scope => return Err("该控制块没有独立数值输出。".into()),
        };
        if !memory.output.is_finite() {
            return Err("输出不是有限数值。".into());
        }
        Ok((memory, json!({})))
    }
}

impl Controller {
    fn design(&self) -> DutyDesign {
        let c = self.config;
        DutyDesign {
            kp: c.kp,
            ki: c.ki,
            derivative: self.derivative,
            bias: c.bias,
            lower: c.lower,
            upper: c.upper,
        }
    }

    pub fn linear_models(&self, period: f64) -> Result<(Option<StateSpace>, StateSpace)> {
        if let Some(plan) = &self.c3 {
            return Ok((
                Some(plan.continuous().clone()),
                plan.sampled().system.clone(),
            ));
        }
        let c = self.config;
        let invalid = "control.parameter 控制器线性化系数溢出。";
        let continuous = match self.derivative {
            Some((kd, w)) => discrete::filtered_pid(c.kp, c.ki, kd, w),
            None => discrete::pi(c.kp, c.ki),
        }
        .map_err(|_| invalid)?;
        // U2 先积分后输出，本拍积分增量也进入直通项。微分支路取旧滤波态。
        let mut sampled = continuous.clone();
        sampled.a[0][0] = 1.;
        sampled.b[0] = period * c.ki;
        sampled.d += sampled.b[0];
        if let Some((_, omega)) = self.derivative {
            sampled.a[1][1] = (-omega * period).exp();
            sampled.b[1] = -(-omega * period).exp_m1();
        }
        sampled.validate().map_err(|_| invalid)?;
        Ok((Some(continuous), sampled))
    }

    fn step(&self, mut memory: Memory, inputs: &Inputs, period: f64) -> Result<(Memory, Value)> {
        let error = inputs["in"];
        let enabled = inputs.get("enable").is_none_or(|x| *x != 0.);
        let reset = inputs.get("reset").is_some_and(|x| *x != 0.);
        let mut derivative = 0.;
        let (trial, unclamped, frozen) = if reset || !enabled {
            if reset {
                memory = self.initial;
            }
            let u = if reset {
                self.config.bias + memory.integral
            } else {
                memory.output
            };
            (u, u, false)
        } else if let Some(plan) = &self.c3 {
            let sampled = plan.sampled();
            let system = &sampled.system;
            let old = [memory.integral, memory.filter];
            let stage = system
                .stage(0., &old[..system.a.len()], error)
                .map_err(|_| "C3 控制器状态更新溢出。")?;
            let trial = self.config.bias + stage.y;
            let (unclamped, frozen) = self.design().anti_windup(sampled, error, trial)?;
            if !frozen {
                memory.integral = stage.dx[0];
            }
            if self.derivative.is_some() {
                derivative = -system.c[1] * (error - memory.filter);
                if !derivative.is_finite() {
                    return Err("C3 微分滤波结果溢出。".into());
                }
                memory.filter = stage.dx[1];
            }
            memory.output = unclamped.clamp(self.config.lower, self.config.upper);
            (trial, unclamped, frozen)
        } else {
            if let Some((kd, omega)) = self.derivative {
                // 微分支路为 kd·ω·(e−z)，滤波状态在输入保持时精确推进。
                let diff = error - memory.filter;
                derivative = kd * omega * diff;
                memory.filter -= (-omega * period).exp_m1() * diff;
                if !memory.filter.is_finite() || !derivative.is_finite() {
                    return Err("微分滤波结果溢出。".into());
                }
            }
            let config = PiConfig {
                bias: self.config.bias + derivative,
                ..self.config
            };
            let mut pi = DiscretePi::new(config, memory.integral).map_err(|_| "微分偏置溢出。")?;
            let trial =
                config.bias + config.kp * error + memory.integral + config.ki * period * error;
            let step = pi
                .step(error, 0., period)
                .map_err(|_| "控制器试算或提交结果溢出。")?;
            memory.integral = step.integral;
            memory.output = step.duty;
            (trial, step.unclamped, step.frozen)
        };
        let mut state = json!({"error":error,"trial":trial,"integral":memory.integral,
            "unclamped":unclamped,"frozen":frozen,"reset":reset,"enabled":enabled});
        if self.derivative.is_some() {
            state["filter"] = json!(memory.filter);
            state["derivative"] = json!(derivative);
        }
        Ok((memory, state))
    }
}
