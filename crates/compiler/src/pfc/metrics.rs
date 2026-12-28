use super::*;
use std::f64::consts::TAU;

const DELTA_A: f64 = 0.005;
const DELTA_V: f64 = 0.02;
const MEAN_ERROR_V: f64 = 0.5;

#[derive(Default)]
pub(super) struct Line {
    count: u64,
    first: u64,
    blocked: bool,
    start: State,
    end: State,
    bus_sum: f64,
}

impl Line {
    pub(super) fn observe(&mut self, row: &Row) {
        let sample = row.frame.sample;
        if self.count == 0 {
            self.first = sample.tick;
            self.start = State {
                current_a: row.boundary,
                bus_v: sample.vdc_v,
            };
        }
        self.blocked |= row.frame.gates.blocked;
        self.count += 1;
        self.end = row.power.end;
        self.bus_sum += sample.vdc_v;
    }

    pub(super) fn stable(&self) -> bool {
        self.count == CYCLES_PER_LINE
            && !self.blocked
            && (self.end.current_a - self.start.current_a).abs() <= DELTA_A
            && (self.end.bus_v - self.start.bus_v).abs() <= DELTA_V
            && (self.bus_sum / self.count as f64 - PfcConfig::default().target_v).abs()
                <= MEAN_ERROR_V
    }

    pub(super) fn export(&self) -> Value {
        json!({
            "first_tick": self.first, "delta_a": self.end.current_a - self.start.current_a,
            "delta_v": self.end.bus_v - self.start.bus_v, "mean_bus_v": self.bus_sum / self.count as f64,
            "stable": self.stable()
        })
    }
}

#[derive(Default)]
pub(super) struct Window {
    line: Line,
    history: Vec<Value>,
    current: Vec<f64>,
    bus_sum: f64,
    locked: u64,
    blocked: u64,
    crossings: u64,
    limited_v: u64,
    limited_i: u64,
    total: CycleResult,
}

impl Window {
    pub(super) fn observe(&mut self, row: &Row) {
        self.line.observe(row);
        if self.line.count == CYCLES_PER_LINE {
            self.history.push(self.line.export());
            self.line = Line::default();
        }
        let f = &row.frame;
        let p = row.power;
        self.bus_sum += f.sample.vdc_v;
        self.current.push(p.mean_current_a);
        self.locked += u64::from(f.pll.locked);
        self.blocked += u64::from(f.gates.blocked);
        self.crossings += u64::from(f.gates.zero_crossing);
        self.limited_v += u64::from(f.control.voltage_limited);
        self.limited_i += u64::from(f.control.current_limited);
        let t = &mut self.total;
        t.peak_abs_current_a = t.peak_abs_current_a.max(p.peak_abs_current_a);
        t.input_j += p.input_j;
        t.output_j += p.output_j;
        t.loss_j += p.loss_j;
        t.stored_delta_j += p.stored_delta_j;
        t.commutations += p.commutations;
        t.zero_crossings += p.zero_crossings;
        t.accepted += p.accepted;
        t.rejected += p.rejected;
        t.roots += p.roots;
        t.requests += p.requests;
        t.factorizations += p.factorizations;
    }

    pub(super) fn summary(
        self,
        input: &Value,
        config: &Config,
        warmup: Vec<Value>,
    ) -> Result<Value> {
        let first_tick = warmup.len() as u64 * CYCLES_PER_LINE;
        let (thd, reason) = if config.fault.is_some() {
            (Value::Null, Some("故障窗口不报告稳态 THD"))
        } else if config.start == "cold" {
            (Value::Null, Some("冷启动窗口不报告稳态 THD"))
        } else {
            ensure!(
                self.history.iter().all(|line| line["stable"] == true),
                "PFC 记录窗口未连续保持十个稳定工频周期，无法报告 THD"
            );
            (spectrum(&self.current)?, None)
        };
        let t = self.total;
        let imbalance = t.input_j - t.output_j - t.loss_j - t.stored_delta_j;
        ensure!(
            imbalance.is_finite() && self.bus_sum.is_finite(),
            "PFC 能量或母线电压累计溢出"
        );
        let solver = json!({
            "method": "segmented_gauss_legendre4", "max_step_ns": DrivenPlant::MAX_STEP_NS,
            "commutations": t.commutations, "zero_crossings": t.zero_crossings,
            "accepted": t.accepted, "rejected": t.rejected, "roots": t.roots,
            "requests": t.requests, "factorizations": t.factorizations
        });
        let stability = json!({
            "consecutive_lines": STABLE_LINES, "max_delta_a": DELTA_A, "max_delta_v": DELTA_V,
            "max_mean_error_v": MEAN_ERROR_V, "warmup": warmup, "window": self.history
        });
        Ok(json!({
            "ok": true, "scope": "closed-loop-pfc", "design": input,
            "first_tick": first_tick, "periods": PERIODS, "duration_ns": PERIODS * DrivenPlant::PERIOD_NS,
            "warmup_ns": first_tick * DrivenPlant::PERIOD_NS, "line_hz": LINE_HZ, "line_rms_v": 230.,
            "pll": PllConfig::default(), "loops": config.loops(), "pwm": TotemConfig::default(),
            "locked_periods": self.locked, "blocked_periods": self.blocked, "zero_crossings": self.crossings,
            "mean_bus_v": self.bus_sum / PERIODS as f64, "peak_abs_current_a": t.peak_abs_current_a,
            "voltage_limited_periods": self.limited_v, "current_limited_periods": self.limited_i,
            "energy": {"input_j": t.input_j, "output_j": t.output_j, "loss_j": t.loss_j,
                "stored_delta_j": t.stored_delta_j, "imbalance_j": imbalance},
            "solver": solver, "stability": stability, "thd": thd, "thd_reason": reason
        }))
    }
}

// 仅对十个工频周期内的电荷积分均值做 DFT，避免采样方式改变 THD 统计口径。
fn spectrum(cells: &[f64]) -> Result<Value> {
    ensure!(
        cells.len() == PERIODS as usize,
        "PFC 缺少完整的谐波分析窗口"
    );
    let dc = cells.iter().sum::<f64>() / PERIODS as f64;
    let peak = |harmonic: u32| {
        let omega = TAU * f64::from(harmonic) / CYCLES_PER_LINE as f64;
        let (mut re, mut im) = (0., 0.);
        for (index, value) in cells.iter().enumerate() {
            let (s, c) = (omega * index as f64).sin_cos();
            re += (value - dc) * c;
            im -= (value - dc) * s;
        }
        re.hypot(im) * 2. / PERIODS as f64
    };
    let fundamental = peak(1);
    ensure!(
        fundamental.is_finite() && fundamental > 1e-12,
        "PFC 电流基波无效，无法报告 THD"
    );
    let harmonics: Vec<_> = (2..=40).map(peak).collect();
    let ratio = harmonics.iter().map(|x| x * x).sum::<f64>().sqrt() / fundamental;
    ensure!(ratio.is_finite(), "PFC 谐波比值不是有限数");
    Ok(json!({
        "fundamental_hz": LINE_HZ, "cycle_count": PERIODS / CYCLES_PER_LINE,
        "min_harmonic": 2, "max_harmonic": 40, "resample_rate_hz": SWITCH_HZ,
        "resample_count": PERIODS, "antialias_strategy": "cell_average_boxcar",
        "signal": "mean_current_a", "dc_a": dc, "fundamental_peak_a": fundamental,
        "harmonic_peaks_a": harmonics, "ratio": ratio
    }))
}
