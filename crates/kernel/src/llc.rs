//! Switched half bridge driving Lr–Cr and an ideal transformer with parallel Lm.
//! The secondary termination is an AC resistance, not a rectifier or a DC load.
//! SI units. Positive tank current leaves the switch node. See `docs/N3.md`.
mod bridge;
use crate::{BridgeGate, ChargeCurve, PfmEdge, SolverStats, pfm_edges, positive};
use anyhow::{Result, ensure};
use bridge::Tank;
use std::f64::consts::TAU;

#[derive(Clone, Copy, Debug)]
pub struct ZvsLimits {
    pub max_vds: f64,
    pub min_current: f64,
    pub charge_tolerance: f64,
    pub min_clamp: f64,
    pub time_tolerance: f64,
}

#[derive(Clone, Debug)]
pub struct LlcModel {
    pub bus: f64,
    /// Series inductance, including leakage referred to the primary.
    pub lr: f64,
    pub cr: f64,
    pub lm: f64,
    /// Primary / secondary turns.
    pub turns: f64,
    pub load: f64,
    pub ron: f64,
    pub stray: f64,
    pub high: ChargeCurve,
    pub low: ChargeCurve,
    /// Temperature at which the supplied curves and Ron apply. No extrapolation.
    pub temperature_c: f64,
    pub limits: Option<ZvsLimits>,
}

impl LlcModel {
    /// Synthetic V08 fixture, not calibrated device data.
    pub fn synthetic() -> Self {
        let curve = ChargeCurve::new(&[(0., 0.), (20., 40e-9), (100., 80e-9)]).unwrap();
        Self {
            bus: 100.,
            lr: 25e-6,
            cr: 100e-9,
            lm: 150e-6,
            turns: 2.,
            load: 10.,
            ron: 1.,
            stray: 0.25e-9,
            high: curve.clone(),
            low: curve,
            temperature_c: 25.,
            limits: Some(ZvsLimits {
                max_vds: 0.5,
                min_current: 0.01,
                charge_tolerance: 2e-9,
                min_clamp: 5e-9,
                time_tolerance: 5e-9,
            }),
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            [
                self.bus, self.lr, self.cr, self.lm, self.turns, self.load, self.ron
            ]
            .into_iter()
            .all(positive)
                && self.stray.is_finite()
                && self.stray >= 0.
                && self.temperature_c.is_finite()
                && self.temperature_c > -273.15,
            "LLC: invalid tank, drive or temperature"
        );
        for curve in [&self.low, &self.high] {
            curve.charge(0.)?;
            curve.charge(self.bus)?;
        }
        if let Some(l) = self.limits {
            ensure!(
                [
                    l.max_vds,
                    l.min_current,
                    l.charge_tolerance,
                    l.min_clamp,
                    l.time_tolerance
                ]
                .into_iter()
                .all(|v| v.is_finite() && v >= 0.)
                    && l.max_vds < self.bus,
                "LLC: invalid ZVS thresholds"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zvs {
    Established,
    Critical,
    Failed,
    Unverified,
}

/// All samples refer to the left limit at the *actual* turn-on edge. Charge
/// and current are signed positive towards the rail of the incoming device.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurnOn {
    pub time: f64,
    pub gate: BridgeGate,
    pub vds: f64,
    pub current: f64,
    pub q_high: f64,
    pub q_low: f64,
    pub q_stray: f64,
    pub available: f64,
    /// Continuous time on the target rail immediately before turn-on.
    pub clamp: f64,
    /// Clamp time less the model card's required hold time.
    pub margin: Option<f64>,
    pub verdict: Zvs,
}
impl TurnOn {
    pub fn required(&self) -> f64 {
        self.q_high + self.q_low + self.q_stray
    }

    fn measure(
        m: &LlcModel,
        gate: BridgeGate,
        start: f64,
        tank: &Tank,
        window: Window,
    ) -> Result<Self> {
        let high = gate == BridgeGate::High;
        let target = if high { m.bus } else { 0. };
        let sign = if high { -1. } else { 1. };
        let mut sample = Self {
            time: tank.time(),
            gate,
            vds: (target - tank.sw()).abs(),
            current: sign * tank.ir(),
            q_high: (m.high.charge(m.bus - start)? - m.high.charge(m.bus - target)?).abs(),
            q_low: (m.low.charge(start)? - m.low.charge(target)?).abs(),
            q_stray: m.stray * (target - start).abs(),
            available: sign * window.integral,
            clamp: window.clamp,
            margin: m.limits.map(|l| window.clamp - l.min_clamp),
            verdict: Zvs::Unverified,
        };
        ensure!(
            sample.available.is_finite() && sample.required().is_finite(),
            "LLC: nonfinite charge budget"
        );
        if let (Some(l), Some(margin)) = (m.limits, sample.margin) {
            let dq = sample.available - sample.required();
            sample.verdict = if sample.current <= 0.
                || sample.vds > l.max_vds
                || dq < -l.charge_tolerance
                || margin < -l.time_tolerance
            {
                Zvs::Failed
            } else if sample.current <= l.min_current
                || dq <= l.charge_tolerance
                || margin <= l.time_tolerance
                || sample.clamp == 0.
            {
                Zvs::Critical
            } else {
                Zvs::Established
            };
        }
        Ok(sample)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LlcCycle {
    pub high: TurnOn,
    pub low: TurnOn,
    /// Magnitude and phase of Vprimary(1) / Vswitch(1) in this cycle.
    pub gain: f64,
    pub phase_deg: f64,
}
#[derive(Debug)]
pub struct LlcRun {
    pub cycles: Vec<LlcCycle>,
    pub accepted_steps: usize,
    pub segment_changes: usize,
    pub solver: SolverStats,
}

/// Physical storage and probe values after an accepted step. `gate` and
/// `clamp` describe the interval just completed, before any same-time change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LlcSample {
    pub time: f64,
    pub gate: BridgeGate,
    pub clamp: Option<BridgeGate>,
    pub switch_voltage: f64,
    pub primary_voltage: f64,
    pub capacitor_voltage: f64,
    pub resonant_current: f64,
    pub magnetizing_current: f64,
}

#[derive(Default)]
struct Window {
    integral: f64,
    clamp: f64,
}

#[derive(Default)]
struct Fundamental {
    sw: [f64; 2],
    primary: [f64; 2],
}
impl Fundamental {
    fn sample(&mut self, angle: f64, weight: f64, sw: f64, primary: f64) {
        let (s, c) = angle.sin_cos();
        for (i, basis) in [c, -s].into_iter().enumerate() {
            self.sw[i] += weight * basis * sw;
            self.primary[i] += weight * basis * primary;
        }
    }
    fn ratio(&self) -> Result<(f64, f64)> {
        let [a, b] = self.primary;
        let [c, d] = self.sw;
        let gain = a.hypot(b) / c.hypot(d);
        let phase = (b * c - a * d).atan2(a * c + b * d).to_degrees();
        ensure!(
            positive(gain) && phase.is_finite(),
            "LLC: undefined fundamental ratio"
        );
        Ok((gain, phase))
    }
}

/// Run from zero stored energy, one (Hz, dead time in seconds) entry per
/// cycle. Keep every turn-on, including startup; callers select a settled window.
pub fn run_llc(
    model: &LlcModel,
    periods: &[(f64, f64)],
    max_step: f64,
    cache_capacity: usize,
) -> Result<LlcRun> {
    run_llc_with_samples(model, periods, max_step, cache_capacity, |_| {})
}

/// Like [`run_llc`], streaming accepted endpoints only, without retaining
/// the waveform. If integration fails the consumer has just the accepted prefix.
pub fn run_llc_with_samples(
    model: &LlcModel,
    periods: &[(f64, f64)],
    max_step: f64,
    cache_capacity: usize,
    emit: impl FnMut(LlcSample),
) -> Result<LlcRun> {
    ensure!(
        positive(max_step) && !periods.is_empty() && periods.iter().all(|p| positive(p.1)),
        "LLC: expected positive step, dead times and a nonempty frequency table"
    );
    let edges = pfm_edges(periods)?;
    run_llc_edges(model, &edges, max_step, cache_capacity, 1, emit)
}

/// Integrate the physical gate transitions of an external timer, without
/// regenerating edges from a frequency command. Each cycle must cover exactly
/// Off, High, Off, Low from its load to the next load. Suppressed pulses and
/// fault gaps are not valid ZVS measurement windows. Versions may repeat.
/// `dead_subdivisions` also bounds the step by the duration of each actual
/// commutation window divided by this count, independently of the on-time.
pub fn run_llc_edges(
    model: &LlcModel,
    edges: &[PfmEdge],
    max_step: f64,
    cache_capacity: usize,
    dead_subdivisions: usize,
    mut emit: impl FnMut(LlcSample),
) -> Result<LlcRun> {
    model.validate()?;
    ensure!(
        positive(max_step)
            && dead_subdivisions > 0
            && !edges.is_empty()
            && edges.len().is_multiple_of(4),
        "LLC: expected positive step and complete gate cycles"
    );
    let mut boundary = 0.;
    for (i, e) in edges.chunks_exact(4).enumerate() {
        ensure!(
            valid_cycle(e, boundary),
            "LLC 第 {i} 个周期的门极顺序或死区区间无效。"
        );
        boundary = e[0].cycle_end;
    }
    let mut tank = Tank::new(model, cache_capacity)?;
    let mut cycles = Vec::with_capacity(edges.len() / 4);
    for e in edges.chunks_exact(4) {
        cycles.push(integrate_cycle(
            model,
            &mut tank,
            e,
            max_step,
            dead_subdivisions,
            &mut emit,
        )?);
    }
    Ok(LlcRun {
        cycles,
        accepted_steps: tank.steps,
        segment_changes: tank.changes,
        solver: tank.solver.stats(),
    })
}

fn valid_cycle(e: &[PfmEdge], boundary: f64) -> bool {
    use BridgeGate::{High, Low, Off};
    e.len() == 4
        && e[0].time == boundary
        && e[0].cycle_end.is_finite()
        && e[3].time < e[0].cycle_end
        && e.windows(2).all(|w| w[0].time < w[1].time)
        && e.iter().zip([Off, High, Off, Low]).all(|(edge, gate)| {
            edge.gate == gate
                && edge.cycle_end == e[0].cycle_end
                && edge.version == e[0].version
                && edge.dead_time_start
                    == match gate {
                        Off => None,
                        High => Some(e[0].time),
                        Low => Some(e[2].time),
                    }
        })
}

/// 在线控制逐周期提供实际门极。谐振腔、磁化电流、Qoss 区间和求解器跨周期保留。
pub struct LlcStepper<'a> {
    model: &'a LlcModel,
    tank: Tank<'a>,
    max_step: f64,
    dead_subdivisions: usize,
    failed: bool,
}

impl<'a> LlcStepper<'a> {
    pub fn new(
        model: &'a LlcModel,
        max_step: f64,
        cache_capacity: usize,
        dead_subdivisions: usize,
    ) -> Result<Self> {
        model.validate()?;
        ensure!(
            positive(max_step) && dead_subdivisions > 0,
            "LLC 积分步长和死区细分数须为正。"
        );
        Ok(Self {
            model,
            tank: Tank::new(model, cache_capacity)?,
            max_step,
            dead_subdivisions,
            failed: false,
        })
    }
    pub fn accepted_steps(&self) -> usize {
        self.tank.steps
    }

    /// 非完整周期在试算前拒绝。积分失败后不允许继续发布残缺的周期。
    pub fn cycle(
        &mut self,
        edges: &[PfmEdge; 4],
        mut emit: impl FnMut(LlcSample),
    ) -> Result<LlcCycle> {
        ensure!(!self.failed, "LLC 求解已终止。");
        ensure!(
            valid_cycle(edges, self.tank.time()),
            "LLC 门极顺序、周期起点、版本或死区区间无效。"
        );
        self.failed = true;
        let cycle = integrate_cycle(
            self.model,
            &mut self.tank,
            edges,
            self.max_step,
            self.dead_subdivisions,
            &mut emit,
        )?;
        self.failed = false;
        Ok(cycle)
    }
}

fn integrate_cycle(
    model: &LlcModel,
    tank: &mut Tank<'_>,
    e: &[PfmEdge],
    max_step: f64,
    dead_subdivisions: usize,
    emit: &mut impl FnMut(LlcSample),
) -> Result<LlcCycle> {
    let start = e[0].time;
    let end = e[0].cycle_end;
    let hz = (end - start).recip();
    let mut fundamental = Fundamental::default();
    let mut half = |j: usize, stop: f64| -> Result<TurnOn> {
        let gate = e[j + 1].gate;
        let initial = tank.sw();
        let mut window = Window::default();
        let mut sample = |time: f64, weight: f64, sw: f64, vp: f64| {
            fundamental.sample(TAU * hz * (time - start), weight, sw, vp);
        };
        tank.advance(
            e[j].gate,
            e[j + 1].time,
            max_step.min((e[j + 1].time - e[j].time) / dead_subdivisions as f64),
            emit,
            |t, w, v, p, current, rail| {
                sample(t, w, v, p);
                window.integral += w * current;
                if rail == Some(gate) {
                    window.clamp += w;
                } else {
                    window.clamp = 0.;
                }
            },
        )?;
        let turn = TurnOn::measure(model, gate, initial, tank, window)?;
        tank.advance(gate, stop, max_step, emit, |t, w, v, p, _, _| {
            sample(t, w, v, p)
        })?;
        Ok(turn)
    };
    let high = half(0, e[2].time)?;
    let low = half(2, end)?;
    let (gain, phase_deg) = fundamental.ratio()?;
    Ok(LlcCycle {
        high,
        low,
        gain,
        phase_deg,
    })
}
