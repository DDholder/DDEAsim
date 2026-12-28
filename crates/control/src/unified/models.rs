//! 动态对象的生成、离散化和执行共用同一套参数解释。
use super::blocks::{Operator, number};
use crate::{
    Result,
    continuous::{BuckCcm, BuckPoint, StateSpace},
    discrete::{self, Method},
};
use serde_json::Value;
use std::ops::Range;

const ORDER: usize = 32;
pub(super) const MAX_STATES: usize = 1024;

pub(super) struct Plant {
    continuous: Option<StateSpace>,
    pub system: StateSpace,
    pub states: Range<usize>,
    buck: Option<(BuckCcm, BuckPoint)>,
}

fn scalar(value: &Value, key: &str) -> Result<f64> {
    value
        .as_f64()
        .filter(|x| x.is_finite())
        .ok_or_else(|| format!("参数 {key} 必须为有限数值。"))
}

fn array<'a>(value: &'a Value, key: &str, max: usize) -> Result<&'a [Value]> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("参数 {key} 必须是数组。"))?;
    if items.len() > max {
        return Err(format!("control.limit 参数 {key} 的长度不能超过 {max}。"));
    }
    Ok(items)
}

fn vector(value: &Value, key: &str, max: usize) -> Result<Vec<f64>> {
    array(value, key, max)?
        .iter()
        .map(|v| scalar(v, key))
        .collect()
}

fn polynomial(p: &Value, key: &str, alias: &str) -> Result<Vec<f64>> {
    match (p.get(key), p.get(alias)) {
        (Some(v), None) | (None, Some(v)) => vector(v, key, ORDER + 1),
        _ => Err(format!("参数 {key} 和 {alias} 必须且只能提供一项。")),
    }
}

pub(super) fn method(p: &Value, period: f64) -> Result<Method> {
    let Some(m) = p.get("method") else {
        return Ok(Method::Zoh);
    };
    let invalid = || "离散化方法须为 zoh 或 tustin，仅 tustin 可声明预畸变角频率。".to_owned();
    let fields = m.as_object().ok_or_else(invalid)?;
    match m["kind"].as_str() {
        Some("zoh") if fields.len() == 1 => Ok(Method::Zoh),
        Some("tustin")
            if fields
                .keys()
                .all(|k| matches!(k.as_str(), "kind" | "prewarpRadS")) =>
        {
            let prewarp_rad_s = m
                .get("prewarpRadS")
                .map(|v| {
                    v.as_f64()
                        .filter(|w| *w > 0. && *w < std::f64::consts::PI / period)
                        .ok_or_else(|| {
                            "control.prewarp 预畸变角频率必须大于零并严格小于奈奎斯特角频率 π/Ts。"
                                .to_owned()
                        })
                })
                .transpose()?;
            Ok(Method::Tustin { prewarp_rad_s })
        }
        _ => Err(invalid()),
    }
}

fn state_space(kind: &str, p: &Value) -> Result<StateSpace> {
    if kind == "StateSpace" {
        let model = StateSpace {
            a: array(&p["a"], "a", ORDER)?
                .iter()
                .map(|row| vector(row, "a", ORDER))
                .collect::<Result<_>>()?,
            b: vector(&p["b"], "b", ORDER)?,
            c: vector(&p["c"], "c", ORDER)?,
            d: scalar(&p["d"], "d")?,
        };
        model
            .validate()
            .map_err(|_| "状态矩阵 a 须为方阵，且 b 和 c 的长度须等于矩阵阶数。")?;
        Ok(model)
    } else {
        let num = polynomial(p, "numerator", "num")?;
        let den = polynomial(p, "denominator", "den")?;
        StateSpace::from_transfer(&num, &den).map_err(|_| {
            "传递函数须为降幂排列的真有理或等阶多项式，分母首项须非零且归一化后系数须可表示。"
                .into()
        })
    }
}

fn buck(p: &Value) -> Result<(BuckCcm, BuckPoint)> {
    let model = BuckCcm {
        vin: scalar(&p["vin"], "vin")?,
        l: scalar(&p["l"], "l")?,
        c: scalar(&p["c"], "c")?,
        r: scalar(&p["rLoad"], "rLoad")?,
        switching_hz: scalar(&p["switchingHz"], "switchingHz")?,
    };
    let point=model.operating_point(scalar(&p["duty"],"duty")?)
        .map_err(|_|"control.ccm Buck 参数须为正值，占空比须在开区间 (0, 1) 内，且稳态电感电流谷值须严格大于零。")?;
    Ok((model, point))
}

impl Plant {
    pub fn compile(kind: &str, p: &Value, period: f64, x: &mut Vec<f64>) -> Result<(Self, f64)> {
        let discrete = match p.get("domain") {
            None => false,
            Some(v) if v == "continuous" => false,
            Some(v) if v == "discrete" => true,
            _ => return Err("对象定义域须为 continuous 或 discrete。".into()),
        };
        if discrete && p.get("method").is_some() {
            return Err("已离散对象不能重复指定离散化方法。".into());
        }
        let method = method(p, period)?;
        let (model, buck, initial, output) = if kind == "BuckAveragePlant" {
            if discrete
                || method != Method::Zoh
                || p.get("initial").is_some()
                || p.get("initialState").is_some()
            {
                return Err(
                    "Buck 平均对象须使用连续模型与 ZOH，初始状态和电压由 CCM 工作点确定。".into(),
                );
            }
            let (plant, point) = buck(p)?;
            let model = plant
                .small_signal(point.duty)
                .map_err(|_| "control.ccm Buck 小信号系数无效。")?;
            (
                model,
                Some((plant, point)),
                vec![point.current_a, point.voltage_v],
                point.voltage_v,
            )
        } else {
            let model = state_space(kind, p)?;
            let n = model.a.len();
            let initial = match p.get("initialState") {
                Some(value) => vector(value, "initialState", ORDER)?,
                None => vec![0.; n],
            };
            if initial.len() != n {
                return Err(format!("initialState 必须包含 {n} 个离散坐标初值。"));
            }
            (model, None, initial, number(p, "initial", 0.)?)
        };
        if x.len() + initial.len() > MAX_STATES {
            return Err(format!("control.limit 总状态数不能超过 {MAX_STATES}。"));
        }
        let (continuous, system) = if discrete {
            (None, model)
        } else {
            let sampled = discrete::discretize(&model, period, method)
                .map_err(|_| "对象离散化失败，请检查采样周期、系数范围与 Tustin 方程是否奇异。")?;
            (Some(model), sampled.system)
        };
        let states = x.len()..x.len() + initial.len();
        x.extend(initial);
        Ok((
            Self {
                continuous,
                system,
                states,
                buck,
            },
            output,
        ))
    }

    pub fn ports(&self) -> (&'static str, &'static str) {
        if self.buck.is_some() {
            ("duty", "vout")
        } else {
            ("in", "out")
        }
    }

    pub fn bias(&self, x: &[f64]) -> f64 {
        self.system
            .c
            .iter()
            .zip(&x[self.states.clone()])
            .map(|(a, b)| a * b)
            .sum()
    }

    pub fn advance(&self, time: f64, input: f64, x: &mut [f64]) -> Result<()> {
        let state = &mut x[self.states.clone()];
        let overflow = "control.nonfinite 离散对象的下一状态或输出溢出。";
        let next = if let Some((plant, point)) = self.buck {
            let invalid =
                "control.ccm Buck 已离开 CCM 适用域，请检查占空比、输出电压与电感电流谷值。";
            plant.stage(time, state, input).map_err(|_| invalid)?;
            // 状态记录采用绝对量，离散推进使用工作点增量，避免在平衡点累积舍入误差。
            let offset = [state[0] - point.current_a, state[1] - point.voltage_v];
            let mut next = self
                .system
                .stage(time, &offset, input - point.duty)
                .map_err(|_| overflow)?
                .dx;
            next[0] += point.current_a;
            next[1] += point.voltage_v;
            plant.stage(time, &next, input).map_err(|_| invalid)?;
            next
        } else {
            self.system
                .stage(time, state, input)
                .map_err(|_| overflow)?
                .dx
        };
        state.copy_from_slice(&next);
        Ok(())
    }
}

/// 返回连续小信号模型和与控制任务同一实现的离散模型。已离散对象没有连续原型。
pub fn linear_models(
    kind: &str,
    params: &Value,
    period: f64,
) -> Result<(Option<StateSpace>, StateSpace)> {
    if !params.is_object() {
        return Err("control.parameter 模型参数须为对象。".into());
    }
    // 与任务执行统一舍入到整数皮秒，避免频响与时域在预畸变边界采用不同周期。
    let period = ddea_project::control_ticks(period)
        .ok()
        .filter(|&tick| tick > 0)
        .ok_or("control.clock 任务周期必须能用正整数皮秒表示。")? as f64
        / 1e12;
    let (op, _) = Operator::compile("model", kind, params, period, &mut vec![])
        .map_err(|why| super::compile::parameter_error(kind, &why))?;
    match op {
        Operator::Plant(model) => Ok((model.continuous, model.system)),
        Operator::Controller(controller) => controller.linear_models(period),
        Operator::Linear { weights, .. } if weights.contains_key("in") => {
            let gain = StateSpace {
                a: vec![],
                b: vec![],
                c: vec![],
                d: weights["in"],
            };
            Ok((Some(gain.clone()), gain))
        }
        Operator::Delay => Ok((
            None,
            StateSpace {
                a: vec![vec![0.]],
                b: vec![1.],
                c: vec![1.],
                d: 0.,
            },
        )),
        _ => Err(format!(
            "control.unsupported {kind} 不属于单输入单输出线性对象。"
        )),
    }
}
