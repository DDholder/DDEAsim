//! 第二版电路的时域小信号注入。每个频点从相同的冻结工程分别建立
//! 无扰动、全幅和半幅工作区，使用 L1 的连续源、换流与控制时钟。
use super::{Kind, Structure, Workspace, preflight};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    f64::consts::TAU,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    source_id: String,
    output_id: String,
    frequencies_hz: Vec<f64>,
    amplitude: f64,
    bias: Option<f64>,
    warmup_cycles: Option<usize>,
    measure_cycles: Option<usize>,
    samples_per_cycle: Option<usize>,
    linearity_tolerance: Option<f64>,
    settling_tolerance: Option<f64>,
}

struct Sweep<'a> {
    snapshot: &'a Value,
    root: &'a Path,
    cancelled: &'a AtomicBool,
    plan: Value,
    request: Request,
    output: usize,
    bias: f64,
    warmup: usize,
    measure: usize,
    samples: usize,
    linearity: f64,
    settling: f64,
}

struct Window {
    hz: f64,
    samples: usize,
    step: f64,
}

fn check(cancelled: &AtomicBool) -> Result<()> {
    ensure!(!cancelled.load(Ordering::Relaxed), "小信号分析已取消。");
    Ok(())
}

/// 对已冻结的 circuit-l1 工程运行一组频率，峰值使用注入源的物理单位。
pub fn run(snapshot: &Value, root: &Path, spec: &Value) -> Result<Value> {
    run_cancellable(snapshot, root, spec, &AtomicBool::new(false))
}

/// 桌面和命令行共用的只读分析入口。取消时不发布部分频响。
pub fn run_cancellable(
    snapshot: &Value,
    root: &Path,
    spec: &Value,
    cancelled: &AtomicBool,
) -> Result<Value> {
    check(cancelled)?;
    let r: Request = serde_json::from_value(spec.clone())
        .map_err(|_| anyhow::anyhow!("小信号设置字段缺失、类型错误或含未知字段。"))?;
    let warmup = r.warmup_cycles.unwrap_or(4);
    let measure = r.measure_cycles.unwrap_or(3);
    let samples = r.samples_per_cycle.unwrap_or(64);
    let linearity = r.linearity_tolerance.unwrap_or(0.02);
    let settling = r.settling_tolerance.unwrap_or(0.02);
    ensure!(
        (1..=128).contains(&warmup)
            && (2..=128).contains(&measure)
            && (16..=4096).contains(&samples),
        "预热须为 1 至 128 周期，测量须为 2 至 128 周期，每周期须为 16 至 4096 个采样点。"
    );
    ensure!(
        [linearity, settling].iter().all(|&x| x > 0. && x <= 0.2),
        "线性度与稳态相对容差须为正且不超过 0.2。"
    );
    ensure!(
        (1..=64).contains(&r.frequencies_hz.len())
            && r.frequencies_hz
                .iter()
                .all(|&f| f > 0. && (TAU * f).is_finite())
            && r.frequencies_hz.windows(2).all(|p| p[0] < p[1]),
        "请指定 1 至 64 个严格递增的正频率，单位为 Hz。"
    );
    let exp = &snapshot["model"]["experiment"];
    ensure!(
        exp["wiringVersion"] == 2 && exp["workload"]["kind"] == "circuit-l1",
        "小信号注入需要第二版接线的通用 L1 电路。"
    );
    let plan = preflight(snapshot, root)?;
    let id = r.source_id.as_str();
    let component = plan["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .context("找不到指定的注入源。")?;
    let origin = &plan["sources"][id];
    let model = &snapshot["model"];
    let doc = if origin["path"] == "" {
        model
    } else {
        &model["templates"][origin["source"].as_str().unwrap_or("")]
    };
    let original = origin["pointer"].as_str().and_then(|p| doc.pointer(p));
    ensure!(
        original.is_some_and(|c| matches!(c["type"].as_str(), Some("Voltage" | "Current")))
            && component.get("pwmDrive").is_none()
            && component.get("signalControl").is_none()
            && !exp["sources"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|s| s["component"] == id),
        "注入源须是未绑定 PWM、控制信号或阶跃的独立电压源或电流源。"
    );
    let input_unit = if component["type"] == "Voltage" {
        "V"
    } else {
        "A"
    };
    let bias = r
        .bias
        .or_else(|| component["value"].as_f64())
        .context("缺少注入源工作点。")?;
    let a = r.amplitude;
    ensure!(
        a > 0. && a * 0.5 > 128. * f64::EPSILON * bias.abs() && (bias.abs() + a).is_finite(),
        "注入峰值须为正数，半幅应能在工作点附近分辨，且不能溢出。"
    );
    let output = plan["channels"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| {
            c["id"] == r.output_id && matches!(c["kind"].as_str(), Some("voltage" | "current"))
        })
        .context("请选择当前记录计划中存在的电压或电流通道。")?;
    let sweep = Sweep {
        snapshot,
        root,
        cancelled,
        plan,
        request: r,
        output,
        bias,
        warmup,
        measure,
        samples,
        linearity,
        settling,
    };
    let windows = sweep.windows()?;
    let mut points = Vec::with_capacity(windows.len());
    let mut remaining = STEP_BUDGET;
    for window in &windows {
        points.push(sweep.point(window, &mut remaining)?);
    }
    check(cancelled)?;
    Ok(json!({
        "format":"ddea.small-signal/1", "method":"L1_injection",
        "modelDigest":sweep.plan["modelDigest"], "planDigest":sweep.plan["planDigest"],
        "sourceId":sweep.request.source_id, "outputId":sweep.request.output_id,
        "inputUnit":input_unit, "outputUnit":sweep.plan["channels"][output]["unit"],
        "bias":bias, "amplitude":a, "warmupCycles":warmup,"measureCycles":measure,
        "samplesPerCycle":samples, "linearityTolerance":linearity,"settlingTolerance":settling,
        "points":points
    }))
}

const STEP_BUDGET: usize = 10_000_000;

fn bounded_control(block: &Value) -> bool {
    matches!(block["type"].as_str(), Some("Limit" | "PI" | "PID"))
        && (block.get("min").is_some() || block.get("max").is_some())
}

impl Sweep<'_> {
    fn windows(&self) -> Result<Vec<Window>> {
        let max_step = self.plan["maxStep"].as_f64().unwrap();
        let carrier = self.plan["drives"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|d| d["frequency"].as_f64())
            .fold(0., f64::max);
        let control_period = self.plan["samplePeriod"].as_f64().unwrap();
        let limit_rate = self.plan["controls"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| bounded_control(c))
            .map(|c| c["period"].as_f64().unwrap_or(control_period).recip())
            .fold(0., f64::max);
        // 覆盖载波及每次限幅控制输出，缩短低频、细步长任务检查取消的间隔。
        let min_rate = (16. * carrier).max(limit_rate).max(max_step.recip() / 128.);
        let rows = self.plan["budget"]["rows"].as_f64().unwrap_or(1.);
        let cycles = (self.warmup + self.measure) as f64;
        let mut frames = 0.;
        let mut steps = 0.;
        self.request
            .frequencies_hz
            .iter()
            .map(|&hz| {
                // TR-BDF2 在两次观测之间仍按原项目步长或更小步长推进。
                let n = (min_rate / hz).ceil().max(self.samples as f64);
                let dt = 1. / (hz * n);
                let step = max_step.min(1. / (hz * n.max(128.)));
                frames += 3. * n * cycles;
                steps += 3. * n * cycles * (dt / step).ceil();
                ensure!(
                    n <= 65_536.
                        && step.is_normal()
                        && dt.is_normal()
                        && (cycles / hz).is_normal()
                        && frames <= 3e6
                        && steps <= STEP_BUDGET as f64
                        && steps * rows * rows <= 1e11,
                    "{hz} Hz 的窗口或累计计算量超限，请减少频点、周期或提高起始频率。"
                );
                Ok(Window {
                    hz,
                    samples: n as usize,
                    step,
                })
            })
            .collect()
    }

    fn trial(&self, w: &Window, amplitude: f64, remaining: &mut usize) -> Result<Trace> {
        check(self.cancelled)?;
        let hz = w.hz;
        let n = w.samples;
        let count = n * (self.warmup + self.measure);
        let mut plan = self.plan.clone();
        plan["endTime"] = json!((self.warmup + self.measure) as f64 / hz);
        plan["maxStep"] = json!(w.step);
        // 先绑定原控制采样周期，再更换记录网格。避免记录点数改变离散控制器。
        let mut structure = Structure::from_plan(self.snapshot, plan)?;
        ensure!(
            !structure.joint.as_ref().is_some_and(super::Joint::hardware),
            "硬件计数器联合控制尚不能使用等相位采样，请选择内置控制电路。"
        );
        structure.plan["samples"] = json!(count + 1);
        structure.plan["samplePeriod"] = json!(1. / (hz * n as f64));
        structure.channels = vec![structure.channels[self.output].clone()];
        let bias = self.bias;
        let workspace =
            Workspace::prepare_network(self.snapshot, self.root, structure, None, |net| {
                let elem = net
                    .linear
                    .iter_mut()
                    .find(|e| {
                        e.id == self.request.source_id
                            && matches!(e.kind, Kind::Voltage | Kind::Current)
                    })
                    .context("注入源没有对应的独立电气支路。")?;
                ensure!(elem.signal.is_none(), "注入源已连接其他连续信号。");
                elem.value = bias;
                elem.signal = Some(Arc::new(move |t| bias + amplitude * (TAU * hz * t).sin()));
                Ok(())
            })?;
        let (mut run, _) = workspace.initialize(false)?.accept_initial()?;
        let limits: Vec<_> = self.plan["controls"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| bounded_control(c))
            .map(|c| {
                (
                    c["id"].as_str().unwrap(),
                    c["min"].as_f64().unwrap_or(-f64::MAX),
                    c["max"].as_f64().unwrap_or(f64::MAX),
                )
            })
            .collect();
        let mut trace = Trace::default();
        trace.values.reserve(n * self.measure);
        // 测量为左闭右开窗口，终点与下一周期起点不重复计入。
        let mut previous = Vec::new();
        for i in 0..count {
            check(self.cancelled)?;
            let frame = run.step()?;
            ensure!(
                run.stats().frames <= *remaining,
                "小信号分析实际积分步数超限。"
            );
            if i < self.warmup * n {
                continue;
            }
            trace
                .values
                .push(frame["values"][0].as_f64().context("观测量无效。")?);
            trace.limited |= run
                .modulation
                .commands
                .values()
                .any(|&v| !(0.0..=1.0).contains(&v))
                || limits.iter().any(|&(id, min, max)| {
                    run.controls
                        .outputs
                        .get(id)
                        .is_some_and(|&v| v <= min || v >= max)
                });
            for event in frame["events"].as_array().unwrap() {
                if event["eventTime"]
                    .as_f64()
                    .is_some_and(|t| t < self.warmup as f64 / hz)
                {
                    continue;
                }
                let source = event["source"].as_str().unwrap_or("");
                if event["kind"] == "root" || source.starts_with("gate.") {
                    *trace.edges.entry(source.to_owned()).or_default() += 1;
                }
            }
            // 比较各器件经历的模式和变更次数，不要求两次试验的换流时刻完全相同。
            let modes = &run.plant.settled().modes;
            if previous.is_empty() && !modes.is_empty() {
                previous.clone_from(modes);
                trace.modes = modes.iter().map(|&m| (m, 0)).collect();
            } else {
                for ((before, &after), (_, switches)) in
                    previous.iter_mut().zip(modes).zip(&mut trace.modes)
                {
                    if *before != after {
                        *before = after;
                        *switches += 1;
                    }
                }
            }
        }
        trace.steps = run.stats().frames;
        *remaining -= trace.steps;
        Ok(trace)
    }

    fn point(&self, w: &Window, remaining: &mut usize) -> Result<Value> {
        let amplitude = self.request.amplitude;
        let zero = self.trial(w, 0., remaining)?;
        let full = self.trial(w, amplitude, remaining)?;
        let half = self.trial(w, amplitude * 0.5, remaining)?;
        let n = w.samples;
        let basis: Vec<_> = (0..n)
            .map(|i| (TAU * i as f64 / n as f64).sin_cos())
            .collect();
        let a = response(&basis, &zero, &full, amplitude);
        let b = response(&basis, &zero, &half, amplitude * 0.5);
        let mismatch = a.h.distance(b.h) / a.h.magnitude().max(b.h.magnitude());
        let settling = a.settling.max(b.settling);
        let limited = zero.limited || full.limited || half.limited;
        let changed = [&full, &half]
            .iter()
            .any(|s| s.modes != zero.modes || s.edges != zero.edges);
        let mut diagnostics = Vec::new();
        if limited {
            diagnostics.push("控制器或 PWM 触及限幅，请调整工作点或减小注入峰值。");
        }
        if changed {
            diagnostics.push("注入改变了器件导通模式或换流次数，请检查工作点与开关边界。");
        }
        if !a.resolved || !b.resolved {
            diagnostics.push("基波响应过小或数值不可分辨，无法确定幅相。");
        } else {
            if !mismatch.is_finite() || mismatch > self.linearity {
                diagnostics.push("全幅与半幅的复数增益偏差超限，未通过线性区检验。");
            }
            if !settling.is_finite() || settling > self.settling {
                diagnostics.push("相邻周期的响应尚未稳定，请延长预热或检查载波与测量周期。");
            }
        }
        let valid = diagnostics.is_empty();
        Ok(json!({
            "frequencyHz":w.hz, "valid":valid, "diagnostics":diagnostics,
            "re":valid.then_some(a.h.re), "im":valid.then_some(a.h.im),
            "gainDb":valid.then(||20.*a.h.magnitude().log10()),
            "phaseDeg":valid.then(||a.h.im.atan2(a.h.re).to_degrees()),
            "fullAmplitude":{"re":a.h.re,"im":a.h.im}, "halfAmplitude":{"re":b.h.re,"im":b.h.im},
            "relativeMismatch":mismatch, "settlingError":settling,
            "limited":limited, "modeChanged":changed, "samplesPerCycle":n, "maxStep":w.step,
            "steps":zero.steps+full.steps+half.steps
        }))
    }
}

#[derive(Default)]
struct Trace {
    values: Vec<f64>,
    limited: bool,
    edges: BTreeMap<String, usize>,
    modes: Vec<(ddea_kernel::Mode, usize)>,
    steps: usize,
}

#[derive(Clone, Copy, Default)]
struct Phasor {
    re: f64,
    im: f64,
}
impl Phasor {
    fn magnitude(self) -> f64 {
        self.re.hypot(self.im)
    }
    fn distance(self, other: Self) -> f64 {
        (self.re - other.re).hypot(self.im - other.im)
    }
}

struct Response {
    h: Phasor,
    settling: f64,
    resolved: bool,
}

// 逐时刻减去无扰动轨迹以抑制启动瞬态及固有载波。以 sin 为输入相位零点，
// y = A · [Re(H) sin(ωt) + Im(H) cos(ωt)]。相邻周期同时核对直流漂移和基波。
fn response(basis: &[(f64, f64)], zero: &Trace, driven: &Trace, amplitude: f64) -> Response {
    let n = basis.len();
    let mut h = Phasor::default();
    let mut previous: Option<(Phasor, f64, f64)> = None;
    let mut drift: f64 = 0.;
    let mut floor: f64 = 0.;
    let mut baseline_drift: f64 = 0.;
    for (input, base) in driven
        .values
        .chunks_exact(n)
        .zip(zero.values.chunks_exact(n))
    {
        let mut cycle = Phasor::default();
        let mut mean = 0.;
        let mut dc = 0.;
        for ((&v, &z), &(sin, cos)) in input.iter().zip(base).zip(basis) {
            let delta = (v - z) / n as f64;
            cycle.re += 2. * delta * sin;
            cycle.im += 2. * delta * cos;
            mean += delta;
            dc += z / n as f64;
            floor = floor.max(v.abs()).max(z.abs());
        }
        if let Some((prior, avg, baseline)) = previous {
            drift = drift.max(cycle.distance(prior)).max((mean - avg).abs());
            baseline_drift = baseline_drift.max((dc - baseline).abs());
        }
        previous = Some((cycle, mean, dc));
        h.re += cycle.re;
        h.im += cycle.im;
    }
    let scale = n as f64 / driven.values.len() as f64;
    h.re *= scale;
    h.im *= scale;
    let signal = h.magnitude();
    let settling = (drift / signal).max(baseline_drift / floor);
    h.re /= amplitude;
    h.im /= amplitude;
    Response {
        h,
        settling,
        resolved: signal > 128. * f64::EPSILON * floor && h.magnitude().is_normal(),
    }
}
