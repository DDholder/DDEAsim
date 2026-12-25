//! V10：四路实际门极驱动的单相图腾柱 PFC 闭环联算。
mod engine;
#[cfg(test)]
mod tests;

use anyhow::{Result, anyhow, ensure};
use ddea_control::{pfc::PfcConfig, synchronization::PllConfig, totem::TotemConfig};
use ddea_kernel::pfc_plant::{CYCLES_PER_LINE, DrivenPlant, LINE_HZ, SWITCH_HZ};
use engine::{Row, simulate};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{f64::consts::TAU, path::Path};

const PERIODS: u64 = 10_000;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Start {
    Cold,
    Warm,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Design {
    format: String,
    start: Start,
    load_ohm: f64,
    fault: Option<[u64; 2]>,
}

impl Design {
    fn validate(&self) -> Result<()> {
        ensure!(self.format == "ddea.g3-pfc/1", "需要 ddea.g3-pfc/1 配置");
        ensure!(
            self.load_ohm.is_finite() && self.load_ohm > 0.,
            "负载电阻必须是有限正数"
        );
        if let Some([a, b]) = self.fault {
            ensure!(
                a < b && b <= PERIODS,
                "故障区间必须是记录窗口内非空的左闭右开区间"
            );
        }
        Ok(())
    }
}

fn control_config() -> PfcConfig {
    // 标称 1 kW 功率平衡的小根，仅用作电压 PI 固定偏置，不是反馈电流。
    PfcConfig {
        initial_peak_a: 6.1899837546,
        ..Default::default()
    }
}

/// 输入为各载波周期的电流积分除以周期，不取门极边界的谷值采样做 THD。
fn thd(cells: &[f64]) -> Result<Value> {
    ensure!(
        cells.len() == PERIODS as usize && cells.iter().all(|i| i.is_finite()),
        "THD 需要十个完整工频周期的有限电流均值"
    );
    let dc = cells.iter().sum::<f64>() / PERIODS as f64;
    let amplitude = |h: u32| {
        let delta = TAU * f64::from(h) / CYCLES_PER_LINE as f64;
        let mut re = 0.;
        let mut im = 0.;
        for (k, &current) in cells.iter().enumerate() {
            let (s, c) = (delta * k as f64).sin_cos();
            re += (current - dc) * c;
            im -= (current - dc) * s;
        }
        2. * re.hypot(im) / PERIODS as f64
    };
    let fundamental = amplitude(1);
    ensure!(
        fundamental.is_finite() && fundamental > 1e-12,
        "电流基波过小，无法计算 THD"
    );
    let harmonics: Vec<_> = (2..=40).map(amplitude).collect();
    let ratio = harmonics.iter().map(|x| x * x).sum::<f64>().sqrt() / fundamental;
    ensure!(ratio.is_finite(), "电流 THD 不是有限值");
    Ok(json!({
        "fundamental_hz": LINE_HZ, "cycle_count": PERIODS / CYCLES_PER_LINE,
        "min_harmonic": 2, "max_harmonic": 40, "resample_rate_hz": SWITCH_HZ,
        "resample_count": PERIODS, "antialias_strategy": "cell_average_boxcar",
        "signal": "mean_current_a", "dc_a": dc, "fundamental_peak_a": fundamental,
        "harmonic_peaks_a": harmonics, "ratio": ratio
    }))
}

fn export(row: Row) -> Value {
    let f = row.drive;
    let p = row.power;
    json!({
        "sample": f.sample, "pll": f.pll, "control": f.control, "gates": f.gates,
        "end": {"current_a": p.end.current_a, "bus_v": p.end.bus_v},
        "mean_current_a": p.mean_current_a, "peak_abs_current_a": p.peak_abs_current_a,
        "input_j": p.input_j, "output_j": p.output_j, "loss_j": p.loss_j,
        "stored_delta_j": p.stored_delta_j, "commutations": p.commutations,
        "zero_crossings": p.zero_crossings, "accepted": p.accepted, "rejected": p.rejected,
        "roots": p.roots, "requests": p.requests, "factorizations": p.factorizations
    })
}

pub(super) fn run(path: &Path) -> Result<Value> {
    let bytes = std::fs::read(path).map_err(|_| anyhow!("无法读取 PFC 配置"))?;
    let design: Design = serde_json::from_slice(&bytes).map_err(|e| {
        anyhow!(
            "PFC 配置格式错误（第 {} 行，第 {} 列）",
            e.line(),
            e.column()
        )
    })?;
    design.validate()?;
    let loops = control_config();
    let pwm = TotemConfig::default();
    ensure!(
        pwm.period_ns == DrivenPlant::PERIOD_NS
            && loops.line_hz == LINE_HZ
            && loops.sample_hz == SWITCH_HZ,
        "PFC 控制与功率级的时钟不一致"
    );
    let (trace, stability, replay) = simulate(&design, loops)?;
    let spectrum = if design.start == Start::Warm && design.fault.is_none() {
        ensure!(
            stability.window.iter().all(|line| line.stable),
            "PFC 记录窗口未保持十个稳定工频周期"
        );
        thd(&trace
            .iter()
            .map(|r| r.power.mean_current_a)
            .collect::<Vec<_>>())?
    } else {
        Value::Null
    };
    let input = trace.iter().map(|r| r.power.input_j).sum::<f64>();
    let output = trace.iter().map(|r| r.power.output_j).sum::<f64>();
    let loss = trace.iter().map(|r| r.power.loss_j).sum::<f64>();
    let stored = trace.iter().map(|r| r.power.stored_delta_j).sum::<f64>();
    let mut report = json!({
        "ok": true, "scope": "closed-loop-pfc", "design": design,
        "first_tick": trace[0].drive.sample.tick, "periods": PERIODS,
        "duration_ns": PERIODS * pwm.period_ns, "line_hz": LINE_HZ, "line_rms_v": 230.,
        "pll": PllConfig::default(), "loops": loops, "pwm": pwm,
        "locked_periods": trace.iter().filter(|r| r.drive.pll.locked).count(),
        "blocked_periods": trace.iter().filter(|r| r.drive.gates.blocked).count(),
        "zero_crossings": trace.iter().filter(|r| r.drive.gates.zero_crossing).count(),
        "energy": {
            "input_j": input, "output_j": output, "loss_j": loss, "stored_delta_j": stored,
            "imbalance_j": input - output - loss - stored
        },
        "solver": {
            "method": "segmented_rk4", "max_step_ns": DrivenPlant::MAX_STEP_NS,
            "commutations": trace.iter().map(|r| r.power.commutations).sum::<u64>(),
            "zero_crossings": trace.iter().map(|r| r.power.zero_crossings).sum::<u64>(),
            "accepted": trace.iter().map(|r| r.power.accepted).sum::<u64>(),
            "rejected": trace.iter().map(|r| r.power.rejected).sum::<u64>(),
            "roots": trace.iter().map(|r| r.power.roots).sum::<u64>(),
            "requests": trace.iter().map(|r| r.power.requests).sum::<u64>(),
            "factorizations": trace.iter().map(|r| r.power.factorizations).sum::<u64>()
        },
        "stability": stability, "replay": replay, "thd": spectrum
    });
    report["trace"] = Value::Array(trace.into_iter().map(export).collect());
    Ok(report)
}
