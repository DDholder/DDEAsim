//! 静态检查离散任务上的对象声明与状态尺寸。数值离散化由执行层完成。
use super::*;
use serde_json::Map;

type Parameters = Map<String, Value>;

struct Fault {
    code: &'static str,
    key: &'static str,
    message: &'static str,
}

fn parameter(key: &'static str, message: &'static str) -> Fault {
    Fault {
        code: "control.parameter",
        key,
        message,
    }
}

fn vector(v: &Value, size: usize) -> bool {
    v.as_array()
        .is_some_and(|a| a.len() == size && a.iter().all(Value::is_number))
}

fn limit(key: &'static str) -> Fault {
    Fault {
        code: "control.limit",
        key,
        message: "单个对象最多支持 32 个状态，降幂系数数组最多包含 33 项。",
    }
}

fn transfer(p: &Parameters) -> Result<usize, Fault> {
    let coefficients = |key: &'static str, alias: &'static str| {
        let values = match (p.get(key), p.get(alias)) {
            (Some(v), None) | (None, Some(v)) => v,
            _ => return Err(parameter(key, "分子和分母各需声明一次，请勿重复提供别名。")),
        };
        if values.as_array().is_some_and(|v| v.len() > 33) {
            return Err(limit(key));
        }
        values
            .as_array()
            .filter(|a| (1..=33).contains(&a.len()) && a.iter().all(Value::is_number))
            .ok_or_else(|| parameter(key, "请按降幂填写 1 至 33 个有限系数。"))
    };
    let num = coefficients("numerator", "num")?;
    let den = coefficients("denominator", "den")?;
    if den[0].as_f64() == Some(0.) {
        return Err(parameter("denominator", "分母最高次系数不能为零。"));
    }
    if num.iter().skip_while(|v| v.as_f64() == Some(0.)).count() > den.len() {
        return Err(parameter("numerator", "分子阶数不能高于分母阶数。"));
    }
    Ok(den.len() - 1)
}

fn space(p: &Parameters) -> Result<usize, Fault> {
    let rows = p
        .get("a")
        .and_then(Value::as_array)
        .ok_or_else(|| parameter("a", "请填写状态矩阵。"))?;
    let n = rows.len();
    if n > 32 {
        return Err(limit("a"));
    }
    if !rows.iter().all(|v| vector(v, n)) {
        return Err(parameter("a", "状态矩阵须为至多 32 阶的有限方阵。"));
    }
    for key in ["b", "c"] {
        if !p.get(key).is_some_and(|v| vector(v, n)) {
            return Err(parameter(
                key,
                "输入和输出向量须为与状态阶数相同的一维数值数组。",
            ));
        }
    }
    if !p.get("d").is_some_and(Value::is_number) {
        return Err(parameter("d", "直通系数须为有限标量。"));
    }
    Ok(n)
}

fn buck(p: &Parameters) -> Result<usize, Fault> {
    let invalid = |key| Fault {
        code: "control.ccm",
        key,
        message: "Buck 需要正的电源电压、电感、电容、负载电阻和开关频率，占空比在 (0,1) 内，工作点谷值电流须严格为正。",
    };
    let positive = |key| {
        p.get(key)
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.)
            .ok_or_else(|| invalid(key))
    };
    let vin = positive("vin")?;
    let l = positive("l")?;
    positive("c")?;
    let r = positive("rLoad")?;
    let frequency = positive("switchingHz")?;
    let duty = positive("duty")?;
    // 与 BuckCcm 的工作点判据一致，边界导通不计入 CCM。
    let current = duty * vin / r;
    let ripple = duty * vin * (1. - duty) / l / frequency;
    if duty >= 1.
        || !current.is_finite()
        || !ripple.is_finite()
        || ripple <= 0.
        || current - 0.5 * ripple <= 4. * f64::EPSILON * current.abs()
    {
        return Err(invalid("duty"));
    }
    if p.contains_key("initialState") || p.contains_key("initial") {
        return Err(parameter(
            "duty",
            "Buck 初态由指定工作点决定，请移除额外初值。",
        ));
    }
    Ok(2)
}

fn controller(kind: &str, p: &Parameters) -> Result<usize, Fault> {
    let n = if kind == "PID" { 2 } else { 1 };
    if !p.contains_key("realization") && !p.contains_key("method") {
        return Ok(n);
    }
    if p.get("realization").and_then(Value::as_str) != Some("c3") {
        return Err(parameter(
            "realization",
            "指定离散化方法时须明确选择 c3 控制器。",
        ));
    }
    if p.contains_key("initialState") {
        return Err(parameter("initialState", "C3 控制器不接受对象状态数组。"));
    }
    if kind == "PI"
        && ["kd", "initialFilter", "filterRadS", "nFilter"]
            .iter()
            .any(|k| p.contains_key(*k))
    {
        return Err(parameter(
            "realization",
            "PI 不允许包含微分支路，请使用滤波 PID。",
        ));
    }
    for key in ["initial", "initialIntegral", "initialFilter"] {
        if p.get(key).is_some_and(|v| v.as_f64() != Some(0.)) {
            return Err(parameter(key, "C3 控制器只支持零初态。"));
        }
    }
    for key in [
        "kp",
        "ki",
        "kd",
        "bias",
        "min",
        "max",
        "lowerLimit",
        "upperLimit",
        "filterRadS",
        "nFilter",
    ] {
        if p.get(key).is_some_and(|v| !v.is_number()) {
            return Err(parameter(key, "控制器参数须为有限数值。"));
        }
    }
    let get = |key, alias| p.get(key).or_else(|| p.get(alias)).and_then(Value::as_f64);
    let lo = get("min", "lowerLimit").unwrap_or(0.05);
    let hi = get("max", "upperLimit").unwrap_or(0.95);
    let bias = p.get("bias").and_then(Value::as_f64).unwrap_or(0.5);
    if !(0. <= lo && lo < hi && hi <= 1. && (lo..=hi).contains(&bias)) {
        return Err(parameter(
            "bias",
            "C3 偏置须在上下限内，且满足 0 ≤ 下限 < 上限 ≤ 1。",
        ));
    }
    if kind == "PID" && get("filterRadS", "nFilter").is_none_or(|w| w <= 0.) {
        return Err(parameter("filterRadS", "滤波 PID 须给出正的滤波角频率。"));
    }
    Ok(n)
}

fn method(kind: &str, p: &Parameters, period: f64) -> Result<(), Fault> {
    let plant = matches!(kind, "TransferFn" | "TransferFunction" | "StateSpace");
    match p.get("domain") {
        Some(v) if plant && v == "discrete" => {
            if p.contains_key("method") {
                return Err(parameter("method", "已离散对象不能再次指定离散化方法。"));
            }
            return Ok(());
        }
        Some(v) if v != "continuous" || !(plant || kind == "BuckAveragePlant") => {
            return Err(parameter("domain", "请指定适用的连续或离散模型域。"));
        }
        _ => {}
    }
    let Some(method) = p.get("method") else {
        return Ok(());
    };
    let Some(fields) = method.as_object() else {
        return Err(parameter("method", "请使用对象声明离散化方法。"));
    };
    match method["kind"].as_str() {
        Some("zoh") if fields.len() == 1 => Ok(()),
        Some("tustin")
            if kind != "BuckAveragePlant"
                && fields.len() == 1 + usize::from(fields.contains_key("prewarpRadS")) =>
        {
            if let Some(freq) = fields.get("prewarpRadS") {
                let ts = crate::control_ticks(period)
                    .map_err(|_| parameter("clockId", "预畸变需要可用整数皮秒表示的任务周期。"))?
                    as f64
                    / 1e12;
                if !freq
                    .as_f64()
                    .is_some_and(|w| w > 0. && w < std::f64::consts::PI / ts)
                {
                    return Err(Fault {
                        code: "control.prewarp",
                        key: "method/prewarpRadS",
                        message: "预畸变角频率须严格满足 0 < ω < π/Ts，单位为 rad/s。",
                    });
                }
            }
            Ok(())
        }
        _ => Err(parameter(
            "method",
            "请选择 ZOH 或 Tustin，预畸变仅适用于 Tustin，Buck 仅支持 ZOH。",
        )),
    }
}

impl Scope<'_> {
    pub(super) fn dynamics(
        &self,
        kind: &str,
        p: &Parameters,
        clock: &str,
        at: &str,
    ) -> Result<usize> {
        let check = || -> Result<usize, Fault> {
            let n = match kind {
                "TransferFn" | "TransferFunction" => transfer(p)?,
                "StateSpace" => space(p)?,
                "BuckAveragePlant" => buck(p)?,
                "PI" | "PID" => controller(kind, p)?,
                "UnitDelay" => return Ok(1),
                _ => return Ok(0),
            };
            if p.get("initialState").is_some_and(|v| !vector(v, n)) {
                return Err(parameter(
                    "initialState",
                    "初态须为与离散状态维度相同的一维有限数值数组。",
                ));
            }
            if p.get("initial").is_some_and(|v| !v.is_number()) {
                return Err(parameter("initial", "首次触发前的保持值须为有限数值。"));
            }
            method(kind, p, self.clocks[clock].0)?;
            Ok(n)
        };
        check().map_err(|f| self.error(f.code, &format!("{at}/{}", f.key), None, f.message))
    }
}
