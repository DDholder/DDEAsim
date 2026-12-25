//! 导入旧工程的同步采样 PI。电气网络仍按普通支路展平，新增控制可直接使用控制图。
use crate::{DutySource, InstancePlan, instance_plan};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

pub struct SampledPi {
    pub drive: String,
    pub feedback: Option<(String, String)>,
    pub period: u64,
    pub target: f64,
    pub kp: f64,
    pub ki: f64,
    pub bias: f64,
    pub lower: f64,
    pub upper: f64,
    pub initial: f64,
    pub fixed_duty: Option<f64>,
    pub source: Option<DutySource>,
    pub(crate) slot: usize,
}

/// 仅对明确声明同步 PI 的旧文件解释跨工程信号。不以项目名、探针名或功率级形状选取控制器。
pub fn sampled_pi(snapshot: &Value) -> Result<Option<SampledPi>> {
    let model = &snapshot["model"];
    let exp = &model["experiment"];
    if exp["workload"]["mode"] != "pi" {
        ensure!(
            exp.get("fixedDuty").is_none()
                && exp.get("dutySource").is_none()
                && exp.get("feedback").is_none(),
            "请将占空比或测量输入绑定到对应的控制块和 PWM。"
        );
        return Ok(None);
    }
    let plan = instance_plan(snapshot)?;
    bind(model, &plan).map(Some)
}

fn bind(model: &Value, plan: &InstancePlan) -> Result<SampledPi> {
    let exp = &model["experiment"];
    let mut controllers = plan
        .instances
        .iter()
        .skip(1)
        .filter(|i| model["templates"][&i.source]["kind"] == "control");
    let ctrl = controllers.next().context("同步 PI 缺少控制实例。")?;
    ensure!(
        controllers.next().is_none() && ctrl.effective.fidelity == "L1",
        "同步 PI 仅接受一个 L1 控制实例，多路控制请在控制图中声明。"
    );
    let doc = &model["templates"][&ctrl.source];
    let parts = doc["components"].as_array().context("控制实例没有元件。")?;
    ensure!(
        parts.len() == 1 && parts[0]["type"] == "PI",
        "同步控制实例须为单个 PI 模块。"
    );
    let root = &plan.instances[0];
    let wire = |from: usize, to: usize| {
        plan.connections
            .iter()
            .find(|w| w.owner == 0 && w.from.instance == from && w.to.instance == to)
    };
    let command = wire(ctrl.slot, 0).context("控制输出没有连接到 PWM 输入。")?;
    let measurement = wire(0, ctrl.slot).context("测量值没有连接到控制输入。")?;
    ensure!(
        plan.connections.len() == 2,
        "同步 PI 存在未绑定的附加信号线。"
    );
    let drive = &root.ports[command.to.port];
    let sensor = &root.ports[measurement.from.port];
    let port = |id: &str, unit: &str, direction: &str| {
        model["ports"].as_array().into_iter().flatten().any(|p| {
            p["portId"] == id
                && p["kind"] == "signal"
                && p["unit"] == unit
                && p["dtype"] == "double"
                && p["width"].as_f64() == Some(1.)
                && p["direction"] == direction
        })
    };
    ensure!(
        port(drive, "1", "input") && port(sensor, "V", "output"),
        "反馈须为电压，PWM 输入须为无量纲标量。"
    );
    let pi = &parts[0];
    let parameters = &ctrl.effective.parameters;
    ensure!(
        parameters.keys().all(|k| matches!(
            k.as_str(),
            "kp" | "ki" | "bias" | "target" | "initialIntegral" | "min" | "max"
        )),
        "控制实例含有未使用的参数。"
    );
    let param = |key: &str| {
        parameters
            .get(key)
            .copied()
            .or_else(|| pi[key].as_f64())
            .filter(|x| x.is_finite())
            .with_context(|| format!("PI 参数 {key} 必须是有限数值。"))
    };
    let lower = param("min")?;
    let upper = param("max")?;
    ensure!(
        lower >= 0. && lower < upper && upper <= 1.,
        "PI 占空比上下限须在 0 至 1 内，且下限小于上限。"
    );
    let fixed_duty = exp
        .get("fixedDuty")
        .map(|d| {
            d.as_f64()
                .filter(|x| (0.0..=1.).contains(x))
                .context("固定占空比须为 0 至 1 的数值。")
        })
        .transpose()?;
    let source = DutySource::compile(model)?;
    let feedback = if let Some(pair) = exp.get("feedback") {
        Some((
            pair["p"].as_str().context("电压表正端未接线。")?.into(),
            pair["n"].as_str().context("电压表负端未接线。")?.into(),
        ))
    } else if source.is_some() || fixed_duty.is_some() {
        None
    } else {
        // 仅兼容未保存测点的旧示例。新接线必须通过显式端子对绑定。
        ensure!(
            sensor == "vout" && drive == "duty",
            "请连接电压表并指定反馈端子对。"
        );
        Some(("out".into(), "0".into()))
    };
    // 只约束受 ADC 和 ISR 时基约束的载波。积分、记录与停止时间保持独立。
    let ticks = 10_000_000.
        / exp["switchFrequency"]
            .as_f64()
            .context("同步 PWM 缺少开关频率。")?;
    ensure!(
        (20.0..=1000.).contains(&ticks.round()) && (ticks.round() - ticks).abs() <= 1e-8,
        "同步 PWM 频率须在 10 至 500 kHz 之间，且周期须为 100 ns 的整数倍。"
    );
    Ok(SampledPi {
        slot: ctrl.slot,
        drive: drive.clone(),
        feedback,
        fixed_duty,
        source,
        period: ticks.round() as u64,
        target: param("target")?,
        initial: param("initialIntegral")?,
        kp: param("kp")?,
        ki: param("ki")?,
        bias: param("bias")?,
        lower,
        upper,
    })
}
