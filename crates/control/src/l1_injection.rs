//! 从真实控制拍与反馈采样提取 L1 正弦响应。窗口积分与双幅筛选均复用注入分析器。
use crate::{
    Result,
    injection::{self, InvalidReason, Sample, Stimulus, SweepConfig, SweepPoint, Trial},
    measurement::{self, Curve, FrequencyUnit, GainUnit, PhaseUnit, Quantity, Source},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::f64::consts::TAU;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Spec {
    format: String,
    project: String,
    instance: Vec<String>,
    command: String,
    feedback: String,
    enable: String,
    inductor: String,
    operating_point: String,
    unit: String,
    direction: String,
    quantity: Quantity,
    frequencies_hz: Vec<f64>,
    amplitude: f64,
    period_ps: u64,
    warmup_ticks: u64,
    stable_cycles: usize,
    max_settle_cycles: usize,
    measure_cycles: usize,
    settle_rtol: f64,
    linearity_rtol: f64,
    min_input: f64,
}

fn label(s: &str) -> bool {
    !s.is_empty() && s == s.trim() && !s.chars().any(char::is_control)
}

fn segment(s: &str) -> bool {
    label(s)
        && s.len() <= 255
        && !s.ends_with('.')
        && !s.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
}

impl Spec {
    fn parse(input: &Value) -> Result<Self> {
        if !input["frequenciesHz"]
            .as_array()
            .is_some_and(|a| (1..=256).contains(&a.len()))
        {
            return Err("L1 扫频需要 1 至 256 个频点。".into());
        }
        let spec = Self::deserialize(input)
            .map_err(|_| "L1 注入配置缺少必填项、字段类型错误或包含未知字段。")?;
        if spec.format != "ddea.l1-injection/1"
            || spec.direction != "add"
            || spec.unit != "1"
            || spec.quantity == Quantity::NegatedLoopGain
        {
            return Err("L1 仅支持 ddea.l1-injection/1 的无量纲占空比正向叠加，测量量必须为 plant、closed_loop 或 loop_gain。".into());
        }
        if !spec.project.ends_with(".ddec") || !spec.project.split('/').all(segment) {
            return Err("电路工程必须是以 .ddec 结尾的相对路径，目录间使用 / 分隔。".into());
        }
        let ports = [&spec.command, &spec.feedback, &spec.enable];
        if !label(&spec.operating_point)
            || spec.instance.is_empty()
            || !spec.instance.iter().all(|s| segment(s))
            || !segment(&spec.inductor)
            || !ports.iter().all(|s| segment(s))
            || spec.command == spec.enable
            || spec.command == spec.feedback
            || spec.feedback == spec.enable
        {
            return Err("请填写工作点、实例路径、电感及互不相同的命令、反馈和使能端口。".into());
        }
        if spec.period_ps != 10_000_000 || spec.warmup_ticks == 0 || spec.warmup_ticks >= 25_000 {
            return Err("L1 控制周期应为 10 µs，预热拍数应为正且小于 25000。".into());
        }
        if !(spec.amplitude <= 1.
            && spec.amplitude * 0.5 > 0.
            && spec.min_input > 0.
            && spec.min_input.is_finite()
            && [spec.settle_rtol, spec.linearity_rtol]
                .iter()
                .all(|&t| t > 0. && t < 1.))
        {
            return Err("请检查占空比幅度、最小输入基波及稳态和双幅复测相对容差。".into());
        }
        if spec.stable_cycles == 0
            || spec.max_settle_cycles <= spec.stable_cycles
            || spec.measure_cycles == 0
            || spec.max_settle_cycles > 25_000
            || spec.measure_cycles > 25_000
        {
            return Err("稳态判据至少需要一次匹配，稳定等待和测量周期数须在预算内。".into());
        }
        let cycles = (spec.max_settle_cycles + spec.measure_cycles) as u64;
        let mut total = spec.warmup_ticks;
        let mut previous = 0.;
        for &hz in &spec.frequencies_hz {
            let n = 100_000. / hz;
            if hz <= previous || !(8.0..=25_000.0).contains(&n) || (n.round() - n).abs() > 1e-12 * n
            {
                return Err(
                    "频率应按 Hz 严格递增，单个周期须包含整数个控制拍且不少于 8 拍。".into(),
                );
            }
            let samples = n.round() as u64 * cycles;
            total += 2 * (samples + 1);
            if spec.warmup_ticks + samples > 25_000 || total > 2_000_000 {
                return Err("注入轨迹超出 0.25 s 运行窗口或双幅总计 200 万拍预算。".into());
            }
            previous = hz;
        }
        Ok(spec)
    }

    fn config(&self) -> SweepConfig {
        SweepConfig {
            quantity: match self.quantity {
                Quantity::Plant => injection::Quantity::Plant,
                Quantity::ClosedLoop => injection::Quantity::ClosedLoop,
                Quantity::LoopGain | Quantity::NegatedLoopGain => {
                    injection::Quantity::NegativeFeedbackReturn
                }
            },
            amplitude: self.amplitude,
            stable_cycles: self.stable_cycles,
            max_settle_cycles: self.max_settle_cycles,
            measure_cycles: self.measure_cycles,
            settle_rtol: self.settle_rtol,
            linearity_rtol: self.linearity_rtol,
            min_input: self.min_input,
        }
    }

    fn render(&self, input: &Value, run_id: &str, trials: &[SweepPoint]) -> Result<Value> {
        let path = self.instance.join("/");
        let x = if self.quantity == Quantity::ClosedLoop {
            "delta"
        } else {
            "X"
        };
        // 注入分析器已按 −C/X 得到 L，导入层不得再次补负号。
        let response = if self.quantity == Quantity::LoopGain {
            format!("{path}/{}:C", self.command)
        } else {
            format!("{path}/{}:Y", self.feedback)
        };
        let curve = Curve {
            source: Source::Software,
            source_id: run_id.to_owned(),
            operating_point: self.operating_point.clone(),
            injection: format!("{path}/{}:{x}", self.command),
            response,
            quantity: self.quantity,
            frequency_unit: FrequencyUnit::Hz,
            gain_unit: GainUnit::Db,
            phase_unit: PhaseUnit::Deg,
            points: self
                .frequencies_hz
                .iter()
                .zip(trials)
                .map(|(&frequency, p)| measurement::Sample {
                    frequency,
                    gain: p.response.map(|z| z.gain_db()),
                    phase: p.response.map(|z| z.phase_deg()),
                    gap: p
                        .response
                        .is_none()
                        .then(|| p.reasons.iter().map(reason).collect::<Vec<_>>().join("、")),
                })
                .collect(),
        };
        let mut injected = curve
            .analyze()
            .map_err(|_| "L1 注入测量的单位、频率或响应无效。")?;
        if injected.bands.is_empty() {
            injected.margins = None;
        }
        Ok(
            json!({"config":input, "trials":trials, "injected":injected, "hardware_status":"pending"}),
        )
    }
}

fn reason(r: &InvalidReason) -> &'static str {
    match r {
        InvalidReason::InvalidSamples => "测量样本无效",
        InvalidReason::Unsettled => "未达到稳态",
        InvalidReason::InsufficientInput => "输入基波过小",
        InvalidReason::ZeroOutput => "输出基波为零",
        InvalidReason::Limited => "发生限幅",
        InvalidReason::LostLock => "同步器失锁",
        InvalidReason::ModeChanged => "工作模式变化",
        InvalidReason::AmplitudeMismatch => "两档输入幅度不一致",
        InvalidReason::Nonlinear => "两档响应不一致",
    }
}

/// 在打开工程、启动内核及分配逐拍记录前检查完整配置与时间预算。
pub fn validate(spec: &Value) -> Result<()> {
    Spec::parse(spec).map(|_| ())
}

/// 回调在每个频点、幅值的第零周期恢复同一工作点，之后连续推进。
/// 返回比测 X、C；对象测 X、Y；命令扰动闭环测 Δ、Y。
pub fn analyze(
    spec: &Value,
    run_id: &str,
    cycle: &mut dyn FnMut(Stimulus) -> Result<Vec<Sample>>,
) -> Result<Value> {
    let parsed = Spec::parse(spec)?;
    if !label(run_id) {
        return Err("L1 注入需要非空运行标识。".into());
    }
    let grid: Vec<_> = parsed.frequencies_hz.iter().map(|f| f * TAU).collect();
    let trials = injection::sweep(&grid, parsed.config(), cycle)?;
    parsed.render(spec, run_id, &trials)
}

/// 单位增益一阶对象。用非均匀时间步长推进微分方程，独立于解析频响。
pub fn reference() -> Result<Value> {
    let config = SweepConfig {
        settle_rtol: 1e-7,
        ..SweepConfig::default()
    };
    let mut y = 0.;
    let trials = injection::sweep(&[1000.], config, |s| {
        if s.cycle == 0 {
            y = 0.;
        }
        let mut previous = 0.;
        Ok((0..=512)
            .map(|n| {
                let t = s.period_s() * (n as f64 + 0.25 * (n % 2) as f64) / 512.;
                let h = (t - previous) / 0.001;
                let middle = s.value(previous.midpoint(t));
                let a = s.value(previous) - y;
                let b = middle - (y + 0.5 * h * a);
                let c = middle - (y + 0.5 * h * b);
                let d = s.value(t) - (y + h * c);
                y += h * (a + 2. * b + 2. * c + d) / 6.;
                previous = t;
                Sample {
                    t_s: t,
                    input: s.value(t),
                    output: y,
                    ..Sample::default()
                }
            })
            .collect())
    })?;
    let h = trials[0]
        .response
        .ok_or("单位增益一阶对象的注入参考未通过双幅核验。")?;
    Ok(json!({"gainDb":h.gain_db(), "phaseDeg":h.phase_deg(), "trials":trials}))
}

fn trial_valid(trial: &Trial, amplitude: f64, config: SweepConfig) -> bool {
    let budget = config.max_settle_cycles + config.measure_cycles;
    if trial.amplitude != amplitude || !(1..=budget).contains(&trial.cycles) {
        return false;
    }
    let mut reasons = Vec::new();
    for &flag in &trial.reasons {
        if matches!(
            flag,
            InvalidReason::Limited | InvalidReason::LostLock | InvalidReason::ModeChanged
        ) && !reasons.contains(&flag)
        {
            reasons.push(flag);
        }
    }
    if let Some(window) = trial.window {
        if window.cycles != config.measure_cycles
            || window.start_cycle <= config.stable_cycles
            || window.start_cycle.checked_add(window.cycles) != Some(trial.cycles)
        {
            return false;
        }
        let response = injection::ratio(window.input, window.output, config);
        if let Err(error) = response {
            reasons.push(error);
        }
        if window.response != response.ok() {
            return false;
        }
    } else if trial.reasons.contains(&InvalidReason::InvalidSamples) {
        reasons.push(InvalidReason::InvalidSamples);
    } else if trial.cycles == budget {
        reasons.push(InvalidReason::Unsettled);
    } else {
        return false;
    }
    reasons == trial.reasons
}

/// 对已保存的两档窗口基波进行离线复算。窗口与原始逐拍记录的绑定由记录层核验。
pub fn reanalyze(spec: &Value, run_id: &str, trials: &Value) -> Result<Value> {
    let parsed = Spec::parse(spec)?;
    let config = parsed.config();
    let raw = trials.as_array().ok_or("L1 注入缺少两档测量记录。")?;
    if !label(run_id) || raw.len() != parsed.frequencies_hz.len() {
        return Err("L1 注入运行标识或测量记录数量不符。".into());
    }
    let mut checked = Vec::with_capacity(raw.len());
    for (&hz, v) in parsed.frequencies_hz.iter().zip(raw) {
        let p = SweepPoint::deserialize(v).map_err(|_| format!("{hz} Hz 的注入记录格式无效。"))?;
        if p.omega_rad_s != TAU * hz
            || p.quantity != config.quantity
            || !trial_valid(&p.full, config.amplitude, config)
            || !trial_valid(&p.half, 0.5 * config.amplitude, config)
        {
            return Err(format!("{hz} Hz 的注入频率、测点、幅度或测量窗口不符。"));
        }
        let recomputed = injection::combine(p.omega_rad_s, config, p.full, p.half);
        if &json!(recomputed) != v {
            return Err(format!("{hz} Hz 的双幅复测结果与窗口不符。"));
        }
        checked.push(recomputed);
    }
    parsed.render(spec, run_id, &checked)
}
