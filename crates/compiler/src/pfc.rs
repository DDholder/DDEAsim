//! PFC 闭环。一次事务包含 PLL、双环、保护、四路实际门极和整拍电气积分。
mod metrics;

use anyhow::{Context, Result, anyhow, ensure};
use ddea_control::{
    pfc::PfcConfig,
    pfc_replay::{Frame, Measurement, PfcDrive},
    synchronization::PllConfig,
    totem::TotemConfig,
};
use ddea_kernel::pfc_plant::{
    CYCLES_PER_LINE, CycleResult, DrivenPlant, GateSegment, LINE_HZ, Plant, SWITCH_HZ, State,
    cycle_time,
};
use metrics::{Line, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const PERIODS: u64 = 10_000;
const STABLE_LINES: usize = 3;
const MAX_WARMUP_LINES: usize = 80;

#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Current {
    #[default]
    Boundary,
    PreviousMean,
    PreviousTimed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Config {
    start: String,
    #[serde(rename = "load_ohm")]
    load_ohm: f64,
    fault: Option<[u64; 2]>,
    #[serde(default)]
    current_source: Current,
    sample_at_ns: Option<u64>,
    voltage_kp: Option<f64>,
    voltage_ki: Option<f64>,
}

impl Config {
    fn parse(input: &Value) -> Result<Self> {
        for (name, value) in input.as_object().context("PFC 配置必须为对象")? {
            ensure!(
                matches!(
                    name.as_str(),
                    "start"
                        | "load_ohm"
                        | "fault"
                        | "currentSource"
                        | "sampleAtNs"
                        | "voltageKp"
                        | "voltageKi"
                ),
                "PFC 配置包含未知字段 {name}"
            );
            ensure!(!value.is_null(), "PFC 配置字段 {name} 不能为空");
        }
        let config: Self = serde_json::from_value(input.clone())
            .map_err(|_| anyhow!("PFC 配置缺少 start、load_ohm，或字段类型、采样方式错误"))?;
        ensure!(
            matches!(config.start.as_str(), "warm" | "cold"),
            "PFC 启动方式必须为 warm 或 cold"
        );
        ensure!(
            config.load_ohm.is_finite() && config.load_ohm > 0.,
            "PFC 负载电阻必须为有限正数"
        );
        if let Some([a, b]) = config.fault {
            ensure!(
                a < b && b <= PERIODS,
                "PFC 故障必须是窗口内非空左闭右开区间"
            );
        }
        ensure!(
            (config.current_source == Current::PreviousTimed) == config.sample_at_ns.is_some()
                && config
                    .sample_at_ns
                    .is_none_or(|ns| (1..DrivenPlant::PERIOD_NS).contains(&ns)),
            "仅 previousTimed 必须声明 sampleAtNs，取值为 1 到 19999 的整数"
        );
        ensure!(
            [config.voltage_kp, config.voltage_ki]
                .into_iter()
                .flatten()
                .all(|k| k.is_finite() && k >= 0.),
            "PFC 电压环增益必须是非负有限数"
        );
        Ok(config)
    }

    fn loops(&self) -> PfcConfig {
        let defaults = PfcConfig::default();
        PfcConfig {
            initial_peak_a: 6.1899837546,
            voltage_kp: self.voltage_kp.unwrap_or(defaults.voltage_kp),
            voltage_ki: self.voltage_ki.unwrap_or(defaults.voltage_ki),
            ..defaults
        }
    }
}

#[derive(Clone)]
struct Snapshot {
    source: Plant,
    power: DrivenPlant,
    drive: PfcDrive,
    feedback: f64,
}

struct Row {
    frame: Frame,
    power: CycleResult,
    boundary: f64,
    timed: Option<f64>,
}

impl Row {
    fn export(&self) -> Value {
        let f = &self.frame;
        let p = self.power;
        json!({
            "sample": f.sample, "pll": f.pll, "control": f.control, "gates": f.gates,
            "end": {"current_a": p.end.current_a, "bus_v": p.end.bus_v},
            "mean_current_a": p.mean_current_a, "peak_abs_current_a": p.peak_abs_current_a,
            "boundary_current_a": self.boundary, "timed_current_a": self.timed,
            "input_j": p.input_j, "output_j": p.output_j, "loss_j": p.loss_j,
            "stored_delta_j": p.stored_delta_j, "commutations": p.commutations,
            "zero_crossings": p.zero_crossings, "accepted": p.accepted, "rejected": p.rejected,
            "roots": p.roots, "requests": p.requests, "factorizations": p.factorizations
        })
    }
}

impl Snapshot {
    fn new(config: &Config) -> Result<Self> {
        let source = Plant {
            load_ohm: config.load_ohm,
        };
        let loops = config.loops();
        let pwm = TotemConfig::default();
        ensure!(
            pwm.period_ns == DrivenPlant::PERIOD_NS
                && loops.line_hz == LINE_HZ
                && loops.sample_hz == SWITCH_HZ,
            "PFC 的采样、工频和载波时钟不一致"
        );
        Ok(Self {
            source,
            power: DrivenPlant::new(source, State::default())?,
            drive: PfcDrive::new(PllConfig::default(), loops, pwm)
                .map_err(|_| anyhow!("PFC 双环或调制配置无效"))?,
            feedback: 0.,
        })
    }

    fn trial(&self, config: &Config, fault: bool) -> Result<(Self, Row)> {
        self.measured_trial(config, fault, None)
    }

    fn measured_trial(
        &self,
        config: &Config,
        fault: bool,
        times: Option<&mut Timing>,
    ) -> Result<(Self, Row)> {
        let start = times.as_ref().map(|_| Instant::now());
        let tick = self.power.cycle();
        let state = self.power.state();
        // 工频过零以整数相位给定正负零，抗抖死区和换向逻辑均使用同一极性。
        let vac_v = match tick % CYCLES_PER_LINE {
            0 => 0.,
            phase if phase == CYCLES_PER_LINE / 2 => -0.,
            phase => self.source.line_v(cycle_time(phase)),
        };
        let mut next = self.clone();
        let frame = next
            .drive
            .step(Measurement {
                tick,
                vac_v,
                vdc_v: state.bus_v,
                current_a: self.feedback,
                fault,
            })
            .map_err(|_| anyhow!("PFC 第 {tick} 拍采样、双环或调制失败"))?;
        let gates: Vec<_> = frame
            .gates
            .segments
            .iter()
            .map(|g| GateSegment {
                start_ns: g.start_ns,
                end_ns: g.end_ns,
                fast_high: g.fast_high,
                fast_low: g.fast_low,
                line_high: g.line_high,
                line_low: g.line_low,
            })
            .collect();
        let boundary = times.as_ref().map(|_| Instant::now());
        let (power, timed) = next
            .power
            .step_gauss(&gates, config.sample_at_ns)
            .with_context(|| format!("PFC 第 {tick} 拍功率级推进失败"))?;
        if let (Some(stats), Some(a), Some(b)) = (times, start, boundary) {
            stats.integration += b.elapsed();
            stats.control += b - a;
        }
        next.feedback = match config.current_source {
            Current::Boundary => power.end.current_a,
            Current::PreviousMean => power.mean_current_a,
            Current::PreviousTimed => timed.context("PFC 未取得本拍定时采样值")?,
        };
        Ok((
            next,
            Row {
                frame,
                power,
                boundary: state.current_a,
                timed,
            },
        ))
    }
}

fn check(cancel: &dyn Fn() -> bool) -> Result<()> {
    ensure!(!cancel(), "PFC 联合运行已取消");
    Ok(())
}

/// 逐拍发布 10 个完整工频周期的数据。预热也由真实门极推进，单独返回预热判据。
pub fn run(
    input: &Value,
    cancel: &dyn Fn() -> bool,
    emit: &mut dyn FnMut(&Value) -> Result<()>,
) -> Result<Value> {
    execute(input, cancel, Some(emit), None)
}

#[derive(Default)]
struct Timing {
    control: Duration,
    integration: Duration,
    preparation: Duration,
    first: Duration,
    export: Duration,
    persist: Duration,
    window: Duration,
    metrics: Duration,
}

type Output<'a> = &'a mut dyn FnMut(&Value) -> Result<()>;

/// 复用相同的预热、判断、功率级和窗口计量。未提供输出时省略逐拍 JSON 与落盘。
/// 时间单列在返回值第二项，不写入确定性重放证据。
pub fn profile(
    input: &Value,
    cancel: &dyn Fn() -> bool,
    emit: Option<Output<'_>>,
) -> Result<(Value, Value)> {
    let mut timing = Timing::default();
    let record = emit.is_some();
    let summary = execute(input, cancel, emit, Some(&mut timing))?;
    let ms = |t: Duration| t.as_secs_f64() * 1000.;
    Ok((
        summary,
        json!({
            "recording":record,"preparationMs":ms(timing.preparation),"windowMs":ms(timing.window),
            "firstStepMs":ms(timing.first),"controlMs":ms(timing.control),
            "integrationAndRootsMs":ms(timing.integration),"rowExportMs":ms(timing.export),
            "recordMs":ms(timing.persist),"metricsMs":ms(timing.metrics)
        }),
    ))
}

fn execute(
    input: &Value,
    cancel: &dyn Fn() -> bool,
    mut emit: Option<Output<'_>>,
    mut timing: Option<&mut Timing>,
) -> Result<Value> {
    let prepare = Instant::now();
    check(cancel)?;
    let config = Config::parse(input)?;
    let mut sim = Snapshot::new(&config)?;
    let mut warmup = Vec::new();
    let mut last = None;
    if config.start == "warm" {
        let mut stable = 0;
        while stable < STABLE_LINES {
            ensure!(
                warmup.len() < MAX_WARMUP_LINES,
                "PFC 预热 {MAX_WARMUP_LINES} 个工频周期仍未连续稳定 {STABLE_LINES} 个周期，无法报告 THD"
            );
            let mut line = Line::default();
            for _ in 0..CYCLES_PER_LINE {
                check(cancel)?;
                let (next, row) = sim.trial(&config, false)?;
                line.observe(&row);
                last = Some(row);
                sim = next;
            }
            stable = if line.stable() { stable + 1 } else { 0 };
            warmup.push(line.export());
        }
    }
    let start = Instant::now();
    if let Some(times) = &mut timing {
        times.preparation = start - prepare;
    }
    let mut window = Window::default();
    for index in 0..PERIODS {
        check(cancel)?;
        let fault = config.fault.is_some_and(|[a, b]| (a..b).contains(&index));
        let (next, row) = sim.measured_trial(&config, fault, timing.as_deref_mut())?;
        window.observe(&row);
        if index == 0
            && let Some(times) = &mut timing
        {
            times.first = start.elapsed();
        }
        if let Some(output) = emit.as_mut() {
            if let Some(times) = &mut timing {
                let before = Instant::now();
                let value = row.export();
                let ready = Instant::now();
                output(&value)?;
                times.persist += ready.elapsed();
                times.export += ready - before;
            } else {
                output(&row.export())?;
            }
        }
        sim = next;
    }
    let measured = Instant::now();
    check(cancel)?;
    // 同时保留窗口首拍的物理边界、积分器前态与上一拍实际锁存电流。
    // 预热末拍只用于核对续算，不计入窗口的能量、限幅或谐波。
    let mut summary = window.summary(input, &config, warmup)?;
    summary["warmup_last"] = last.map_or(Value::Null, |row| row.export());
    if let Some(times) = timing {
        times.window = measured - start;
        times.metrics = measured.elapsed();
    }
    check(cancel)?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uc26_checkpoint_and_discard_do_not_advance_feedback_or_dead_time() -> Result<()> {
        let config = Config::parse(&json!({"start":"cold", "load_ohm":160,
            "currentSource":"previousTimed", "sampleAtNs":15321}))?;
        let mut sim = Snapshot::new(&config)?;
        for _ in 0..4497 {
            sim = sim.trial(&config, false)?.0;
        }
        let mut resumed = sim.clone();
        for k in 4497..4510 {
            let fault = k < 4503;
            let (next, expected) = sim.trial(&config, fault)?;
            if matches!(k, 4500 | 4503) {
                let (_, discarded) = resumed.trial(&config, fault)?;
                assert_eq!(discarded.export(), expected.export());
            }
            let (accepted, actual) = resumed.trial(&config, fault)?;
            assert_eq!(actual.export(), expected.export());
            assert_eq!(accepted.power, next.power);
            assert_eq!(accepted.feedback.to_bits(), next.feedback.to_bits());
            if k == 4503 {
                assert!(actual.frame.gates.fault_cleared);
                let first = actual.frame.gates.segments[0];
                assert_eq!(first.end_ns - first.start_ns, 200);
                assert!(!(first.fast_high || first.fast_low || first.line_high || first.line_low));
            }
            sim = next;
            resumed = accepted;
        }
        Ok(())
    }
}
