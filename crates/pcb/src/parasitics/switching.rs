//! 双脉冲独立电路。端子电位、沟道电流及器件端口电流分开记录。
//! 两管使用连续导通通道、分段体二极管和三只跨端电容，采用梯形积分和牛顿迭代。
//! 所有默认值都是演示的等效参数，不能替代实物模型或硬件测试。
use super::{MergePlan, ParasiticResult, Result, eka_merge_plan, frozen, merge, poll, problem};
use crate::Diagnostic;
use serde::{Deserialize, Serialize};
use std::{fmt::Write, sync::atomic::AtomicBool};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Device {
    pub name: String,
    pub source: String,
    pub threshold_v: f64,
    pub saturation_v: f64,
    pub on_ohm: f64,
    pub gate_ohm: f64,
    pub drain_h: f64,
    pub source_h: f64,
    pub lead_ohm: f64,
    pub cgs_f: f64,
    pub cgd_f: f64,
    pub cds_f: f64,
    pub diode_v: f64,
    pub diode_ohm: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DptStudy {
    pub schema_version: u32,
    pub temperature_c: f64,
    pub bus_v: f64,
    pub gate_v: f64,
    pub gate_reference: String,
    pub load_h: f64,
    pub load_ohm: f64,
    pub shunt_ohm: f64,
    pub high_side: Device,
    pub low_side: Device,
    pub delay_s: f64,
    pub first_s: f64,
    pub gap_s: f64,
    pub second_s: f64,
    pub tail_s: f64,
    pub rise_s: f64,
    pub fall_s: f64,
    pub step_s: f64,
    pub before_s: f64,
    pub after_s: f64,
    pub manual_loop_h: f64,
    pub manual_loop_ohm: f64,
    pub manual_pad_f: f64,
    #[serde(default)]
    pub measurement: Option<MeasuredShot>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DptSample {
    pub time_s: f64,
    pub vds_v: f64,
    pub vgs_v: f64,
    pub ids_a: f64,
    pub vsw_v: f64,
    pub load_a: f64,
    pub gate_v: f64,
    pub high_vgs_v: f64,
    #[serde(default)]
    pub high_gate_v: f64,
    pub channel_a: f64,
    pub source_v: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DptMetrics {
    pub vds_peak_v: f64,
    pub vgs_disturbance_v: f64,
    pub ringing_hz: Option<f64>,
    pub eon_j: f64,
    pub eoff_j: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DptCase {
    pub variant: String,
    pub metrics: DptMetrics,
    pub level_metrics: Vec<DptMetrics>,
    pub step_s: f64,
    pub max_relative_change: f64,
    pub converged: bool,
    pub waveform: Vec<DptSample>,
    pub spice: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DptReport {
    pub schema_version: u32,
    #[serde(default)]
    pub fixture_digest: String,
    #[serde(default)]
    pub gate_edges_s: [f64; 4],
    pub input_digest: String,
    pub board_sha256: String,
    pub model_digest: String,
    pub cases: Vec<DptCase>,
    pub turn_on_window_s: [f64; 2],
    pub turn_off_window_s: [f64; 2],
    pub required_bandwidth_hz: f64,
    pub merge_plan: MergePlan,
    pub diagnostics: Vec<Diagnostic>,
    pub hardware_status: String,
    pub comparisons: Vec<Comparison>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MeasuredShot {
    /// 试验前按器件、Rg、封装、驱动、时序、温度、回路和积分窗冻结的试验配置。
    #[serde(default)]
    pub fixture_digest: String,
    /// 与 Vds、Vgs、Ids 同一时间基准上的两次上升沿与两次下降沿起点。
    #[serde(default)]
    pub gate_edges_s: [f64; 4],
    pub board_sha256: String,
    pub board_serial: String,
    pub setup: String,
    pub temperature_c: f64,
    pub bus_v: f64,
    pub load_h: f64,
    pub bandwidth_hz: f64,
    pub gate_reference: String,
    pub deskew_s: [f64; 3],
    pub time_s: Vec<f64>,
    pub vds_v: Vec<f64>,
    pub vgs_v: Vec<f64>,
    #[serde(default)]
    pub ids_a: Option<Vec<f64>>,
    pub limits: DptMetrics,
    pub uncertainty: DptMetrics,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub quantity: String,
    pub measured: Option<f64>,
    pub predicted: Option<f64>,
    pub absolute_error: Option<f64>,
    pub limit: Option<f64>,
    pub uncertainty: Option<f64>,
    pub status: String,
}

pub fn eka_dpt() -> DptStudy {
    let high_side = Device {
        name: "Q101".into(),
        source: "演示用等效模型，未作同板参数辨识".into(),
        threshold_v: 2.6,
        saturation_v: 1.2,
        on_ohm: 0.008,
        gate_ohm: 5.,
        drain_h: 1.5e-9,
        source_h: 1e-9,
        lead_ohm: 0.001,
        cgs_f: 1.8e-9,
        cgd_f: 0.15e-9,
        cds_f: 1.1e-9,
        diode_v: 0.7,
        diode_ohm: 0.025,
    };
    let low_side = Device {
        name: "Q102".into(),
        on_ohm: 0.005,
        cgs_f: 2.5e-9,
        cds_f: 1.4e-9,
        cgd_f: 0.22e-9,
        ..high_side.clone()
    };
    DptStudy {
        schema_version: 1,
        temperature_c: 20.,
        bus_v: 24.,
        gate_v: 10.,
        gate_reference: "localSource".into(),
        load_h: 5e-6,
        load_ohm: 0.01,
        shunt_ohm: 0.01,
        high_side,
        low_side,
        delay_s: 100e-9,
        first_s: 2e-6,
        gap_s: 400e-9,
        second_s: 400e-9,
        tail_s: 300e-9,
        rise_s: 20e-9,
        fall_s: 20e-9,
        step_s: 0.1e-9,
        before_s: 40e-9,
        after_s: 250e-9,
        manual_loop_h: 20e-9,
        manual_loop_ohm: 5e-3,
        manual_pad_f: 8e-12,
        measurement: None,
    }
}

fn positive(x: f64) -> bool {
    x > 0. && x.is_finite()
}

impl DptStudy {
    pub fn fixture_digest(&self) -> Result<String> {
        // 分组冻结所有物理假设。求解步长不属于仪器工况。
        frozen(&(
            (
                self.schema_version,
                self.temperature_c,
                self.bus_v,
                self.gate_v,
                &self.gate_reference,
            ),
            (
                self.load_h,
                self.load_ohm,
                self.shunt_ohm,
                &self.high_side,
                &self.low_side,
            ),
            (
                self.edges(),
                self.rise_s,
                self.fall_s,
                self.before_s,
                self.after_s,
            ),
            (self.manual_loop_h, self.manual_loop_ohm, self.manual_pad_f),
        ))
    }
    pub fn edges(&self) -> [f64; 4] {
        let t = self.delay_s;
        [
            t,
            t + self.first_s,
            t + self.first_s + self.gap_s,
            t + self.first_s + self.gap_s + self.second_s,
        ]
    }
    fn end(&self) -> f64 {
        self.edges()[3] + self.tail_s
    }
    fn gate(&self, time: f64) -> f64 {
        let [a, b, c, d] = self.edges();
        let pulse = |rise: f64, fall: f64| {
            ((time - rise) / self.rise_s).clamp(0., 1.)
                - ((time - fall) / self.fall_s).clamp(0., 1.)
        };
        self.gate_v * (pulse(a, b) + pulse(c, d))
    }
    fn window(&self, on: bool) -> [f64; 2] {
        let t = self.edges()[if on { 2 } else { 1 }];
        [t - self.before_s, t + self.after_s]
    }
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1
            || !self.temperature_c.is_finite()
            || self.temperature_c <= -273.15
            || !matches!(self.gate_reference.as_str(), "localSource" | "ground")
            || ![
                self.bus_v,
                self.gate_v,
                self.load_h,
                self.load_ohm,
                self.shunt_ohm,
                self.delay_s,
                self.first_s,
                self.gap_s,
                self.second_s,
                self.tail_s,
                self.rise_s,
                self.fall_s,
                self.step_s,
                self.before_s,
                self.after_s,
                self.manual_loop_h,
                self.manual_loop_ohm,
                self.manual_pad_f,
            ]
            .into_iter()
            .all(positive)
        {
            return Err(problem(
                "doublePulse",
                "双脉冲参数、温度、版本或驱动参考无效",
            ));
        }
        if self.end() / self.step_s > 100000.
            || self.step_s * 5. > self.rise_s.min(self.fall_s)
            || self.before_s + self.after_s >= self.gap_s
            || self.after_s <= self.rise_s.max(self.fall_s)
            || self.before_s + self.rise_s >= self.first_s
            || self.after_s >= self.second_s
            || self.tail_s <= self.fall_s
        {
            return Err(problem(
                "stepS",
                "窗口相交、边沿未覆盖、步长未解析边沿或超过每组 40 万步预算",
            ));
        }
        for d in [&self.high_side, &self.low_side] {
            if d.name.trim().is_empty()
                || d.source.trim().is_empty()
                || d.threshold_v >= self.gate_v
                || d.threshold_v >= 10.
                || ![
                    d.threshold_v,
                    d.saturation_v,
                    d.on_ohm,
                    d.gate_ohm,
                    d.drain_h,
                    d.source_h,
                    d.lead_ohm,
                    d.cgs_f,
                    d.cgd_f,
                    d.cds_f,
                    d.diode_v,
                    d.diode_ohm,
                ]
                .into_iter()
                .all(positive)
            {
                return Err(problem(
                    "device",
                    "器件模型缺失、门槛电压超出驱动范围或模型参数无效",
                ));
            }
        }
        Ok(())
    }
}

// 0 为地，1 为母线。2～7 是板上接触端，8～13 为器件内部节点。
// 14～17 是四个板段的电流，正向一律从其入口流入。
// 18 为开环重放的输出端母线，用于 Buck 电感支路。
const SIZE: usize = 19;
type State = [f64; SIZE];
type System = [State; SIZE];
type Pair = [usize; 2];
const PORTS: [Pair; 4] = [[1, 2], [3, 4], [5, 6], [7, 0]];
const DIE: [[usize; 3]; 2] = [[8, 9, 10], [11, 12, 13]];

fn v(x: &State, [a, b]: Pair) -> f64 {
    x[a] - x[b]
}
fn add(x: &mut State, [a, b]: Pair, k: f64) {
    x[a] += k;
    x[b] -= k;
}
fn stamp(a: &mut System, [p, n]: Pair, x: Pair, g: f64) {
    add(&mut a[p], x, g);
    add(&mut a[n], x, -g);
}

fn inverse(mut a: System) -> Result<System> {
    let mut b = [[0.; SIZE]; SIZE];
    for (i, row) in b.iter_mut().enumerate() {
        row[i] = 1.;
    }
    for k in 0..SIZE {
        let mut i = k;
        for j in k + 1..SIZE {
            if a[j][k].abs() > a[i][k].abs() {
                i = j;
            }
        }
        a.swap(k, i);
        b.swap(k, i);
        let d = a[k][k];
        if !d.is_finite() || d.abs() < 1e-16 {
            return Err(problem("doublePulse", "双脉冲电路奇异，请检查器件和回流"));
        }
        for j in 0..SIZE {
            a[k][j] /= d;
            b[k][j] /= d;
        }
        for i in 0..SIZE {
            if i == k {
                continue;
            }
            let w = a[i][k];
            for j in 0..SIZE {
                a[i][j] -= w * a[k][j];
                b[i][j] -= w * b[k][j];
            }
        }
    }
    if !b.iter().flatten().all(|x| x.is_finite()) {
        return Err(problem("device", "双脉冲方程条件不良"));
    }
    Ok(b)
}

// 梯形双线性变换的一阶伴随模型。历史仅在牛顿收敛后提交。
struct Memory {
    output: Pair,
    input: Pair,
    gain: f64,
    decay: f64,
    feed: f64,
    history: f64,
    current: f64,
}
impl Memory {
    fn initialize(&mut self, x: &State, current: f64) {
        self.current = current;
        self.history = self.decay * current + self.feed * v(x, self.input);
    }
    fn accept(&mut self, x: &State) {
        let voltage = v(x, self.input);
        self.current = self.gain * voltage + self.history;
        self.history = self.decay * self.current + self.feed * voltage;
    }
}
struct Builder {
    a: System,
    states: Vec<Memory>,
    initial: State,
    alpha: f64,
}
impl Builder {
    fn static_branch(&mut self, n: Pair, g: f64) {
        stamp(&mut self.a, n, n, g);
    }
    fn dynamic(&mut self, output: Pair, input: Pair, gain: f64, decay: f64, feed: f64) -> usize {
        stamp(&mut self.a, output, input, gain);
        self.states.push(Memory {
            output,
            input,
            gain,
            decay,
            feed,
            history: -gain * v(&self.initial, input),
            current: 0.,
        });
        self.states.len() - 1
    }
    fn derivative(&mut self, out: Pair, input: Pair, k: f64) {
        let gain = k * self.alpha;
        self.dynamic(out, input, gain, -1., -gain);
    }
    fn pole(&mut self, out: Pair, input: Pair, k: f64, p: f64) {
        let q = self.alpha / (self.alpha + p);
        self.dynamic(out, input, k * q, 2. * q - 1., -k * q);
    }
    fn capacitor(&mut self, n: Pair, c: f64) {
        self.derivative(n, n, c);
    }
    fn rl(&mut self, n: Pair, r: f64, l: f64) -> usize {
        let a = self.alpha * l;
        self.dynamic(n, n, 1. / (a + r), (a - r) / (a + r), 1. / (a + r))
    }
    fn board(&mut self, network: &super::Network) {
        let external = network.external_l();
        let modes = network.dielectric();
        let instant = 1. - modes.iter().map(|w| w.1).sum::<f64>();
        for (i, &p) in PORTS.iter().enumerate() {
            for (j, &q) in PORTS.iter().enumerate() {
                stamp(
                    &mut self.a,
                    [0, 14 + i],
                    [14 + j, 0],
                    network.resistance_ohm[i][j],
                );
                self.derivative([0, 14 + i], [14 + j, 0], external[i][j]);
                let c = network.capacitance_f[i][j];
                if c == 0. {
                    continue;
                }
                self.derivative([p[0], 0], [q[0], 0], c * instant);
                for &(f, w) in &modes {
                    self.pole([p[0], 0], [q[0], 0], c * f * w, f);
                }
            }
        }
        for t in &network.skin {
            self.pole(
                [0, 14 + t.port],
                [14 + t.port, 0],
                t.delta_ohm,
                t.pole_rad_s,
            );
        }
    }
}

pub(super) enum Variant<'a> {
    Ideal,
    Manual,
    Extracted(&'a super::Network),
}
impl Variant<'_> {
    fn name(&self) -> &'static str {
        match self {
            Self::Ideal => "ideal",
            Self::Manual => "manual",
            Self::Extracted(_) => "extracted",
        }
    }
}

fn pad_assumptions(variant: &Variant<'_>) -> [bool; 2] {
    match variant {
        Variant::Ideal => [false, false],
        Variant::Manual => [true, true],
        Variant::Extracted(net) => [net.capacitance_f[0][1] == 0., net.capacitance_f[1][2] == 0.],
    }
}
struct Circuit<'a> {
    study: &'a DptStudy,
    inv: System,
    nonlinear: [State; 2],
    driver: Pair,
    states: Vec<Memory>,
    measured_drain: usize,
    load: usize,
    currents: [f64; 2],
    last: State,
}
impl<'a> Circuit<'a> {
    fn new(study: &'a DptStudy, variant: &Variant<'_>, step: f64) -> Result<Self> {
        Self::start(study, variant, step, None)
    }

    fn start(
        study: &'a DptStudy,
        variant: &Variant<'_>,
        step: f64,
        replay: Option<&ReplayWindow>,
    ) -> Result<Self> {
        let mut initial = [0.; SIZE];
        if let Some(window) = replay {
            initial = window.state(study);
        } else {
            for i in [1, 2, 3, 4, 8, 9, 10, 11] {
                initial[i] = study.bus_v;
            }
        }
        let mut sys = Builder {
            a: [[0.; SIZE]; SIZE],
            states: vec![],
            initial,
            alpha: 2. / step,
        };
        for (i, &p) in PORTS.iter().enumerate() {
            stamp(&mut sys.a, p, [14 + i, 0], 1.);
            stamp(&mut sys.a, [14 + i, 0], p, 1.);
        }
        match variant {
            Variant::Ideal => {}
            Variant::Manual => {
                stamp(&mut sys.a, [0, 14], [14, 0], study.manual_loop_ohm);
                sys.derivative([0, 14], [14, 0], study.manual_loop_h);
            }
            Variant::Extracted(network) => sys.board(network),
        }
        let [high, low] = pad_assumptions(variant);
        if high {
            sys.capacitor([2, 3], study.manual_pad_f);
        }
        if low {
            sys.capacitor([4, 5], study.manual_pad_f);
        }
        sys.static_branch([6, 7], 1. / study.shunt_ohm);
        let load = sys.rl(
            if replay.is_some() { [3, 18] } else { [1, 3] },
            study.load_ohm,
            study.load_h,
        );
        if let Some(window) = replay {
            sys.states[load].initialize(&initial, window.initial.load_a);
        }
        let mut measured_drain = 0;
        let driver = [
            12,
            if study.gate_reference == "ground" {
                0
            } else {
                5
            },
        ];
        for (i, (device, [d, g, s])) in [&study.high_side, &study.low_side]
            .into_iter()
            .zip(DIE)
            .enumerate()
        {
            let p = 2 * i + 2;
            let idx = sys.rl([p, d], device.lead_ohm, device.drain_h);
            if i == 1 {
                measured_drain = idx;
            }
            let source = sys.rl([s, p + 1], device.lead_ohm, device.source_h);
            if replay.is_some() {
                let current = initial[14 + i];
                sys.states[idx].initialize(&initial, current);
                sys.states[source].initialize(&initial, current);
            }
            sys.capacitor([g, s], device.cgs_f);
            sys.capacitor([g, d], device.cgd_f);
            sys.capacitor([d, s], device.cds_f);
            sys.static_branch(
                if i == 0 { [g, p + 1] } else { driver },
                1. / device.gate_ohm,
            );
        }
        sys.a[0] = [0.; SIZE];
        sys.a[0][0] = 1.;
        sys.a[1] = [0.; SIZE];
        sys.a[1][1] = 1.;
        sys.a[18] = [0.; SIZE];
        sys.a[18][18] = 1.;
        let inv = inverse(sys.a)?;
        let nonlinear = DIE.map(|[d, _, s]| std::array::from_fn(|i| inv[i][d] - inv[i][s]));
        Ok(Self {
            study,
            inv,
            nonlinear,
            driver,
            states: sys.states,
            measured_drain,
            load,
            currents: [0.; 2],
            last: initial,
        })
    }

    fn sample(&self, t: f64, high_gate: f64, gate: f64) -> DptSample {
        let x = &self.last;
        let cfg = self.study;
        DptSample {
            time_s: t,
            vds_v: x[11] - x[13],
            vgs_v: x[12] - x[13],
            ids_a: self.states[self.measured_drain].current,
            vsw_v: x[3],
            load_a: self.states[self.load].current,
            gate_v: gate,
            high_gate_v: high_gate,
            high_vgs_v: x[9] - x[10],
            channel_a: cfg.low_side.current(x[12] - x[13], x[11] - x[13]).3,
            source_v: x[13],
        }
    }

    fn residual(&self, open: &State, guess: [f64; 2]) -> (State, [f64; 2], [[f64; 2]; 2]) {
        let state = std::array::from_fn(|i| {
            open[i] - guess[0] * self.nonlinear[0][i] - guess[1] * self.nonlinear[1][i]
        });
        let mut f = [0.; 2];
        let mut jac = [[0.; 2]; 2];
        for (k, [d, g, s]) in DIE.into_iter().enumerate() {
            let device = if k == 0 {
                &self.study.high_side
            } else {
                &self.study.low_side
            };
            let (current, gm, gds, _) = device.current(v(&state, [g, s]), v(&state, [d, s]));
            f[k] = guess[k] - current;
            for (j, z) in self.nonlinear.iter().enumerate() {
                jac[k][j] = u8::from(j == k) as f64 + gm * v(z, [g, s]) + gds * v(z, [d, s]);
            }
        }
        (state, f, jac)
    }

    fn solve(&mut self, t: f64) -> Result<DptSample> {
        self.drive(t, 0., self.study.gate(t))
    }

    fn drive(&mut self, t: f64, high_gate: f64, gate: f64) -> Result<DptSample> {
        let cfg = self.study;
        let mut rhs = [0.; SIZE];
        for m in &self.states {
            add(&mut rhs, m.output, -m.history);
        }
        add(&mut rhs, [9, 3], high_gate / cfg.high_side.gate_ohm);
        add(&mut rhs, self.driver, gate / cfg.low_side.gate_ohm);
        rhs[0] = 0.;
        rhs[1] = self.last[1];
        rhs[18] = self.last[18];
        let open = self
            .inv
            .map(|r| r.iter().zip(&rhs).map(|(z, b)| z * b).sum());
        let norm = |r: [f64; 2]| r[0].abs().max(r[1].abs());
        let mut next = self.currents;
        for _ in 0..32 {
            let (x, f, j) = self.residual(&open, next);
            if norm(f) < 1e-9 && x.iter().all(|z| z.is_finite() && z.abs() < 1e8) {
                self.currents = next;
                self.last = x;
                for m in &mut self.states {
                    m.accept(&x);
                }
                return Ok(self.sample(t, high_gate, gate));
            }
            let det = j[0][0] * j[1][1] - j[0][1] * j[1][0];
            if det.abs() < 1e-16 || !det.is_finite() {
                break;
            }
            let dx = [
                (f[0] * j[1][1] - f[1] * j[0][1]) / det,
                (j[0][0] * f[1] - j[1][0] * f[0]) / det,
            ];
            let mut relax = 1.;
            loop {
                let candidate = [next[0] - relax * dx[0], next[1] - relax * dx[1]];
                if norm(self.residual(&open, candidate).1) < norm(f) || relax <= 1. / 128. {
                    next = candidate;
                    break;
                }
                relax *= 0.5;
            }
        }
        Err(problem(
            &format!("{t:.9e} s"),
            "器件非线性迭代未收敛，已拒绝提交此步",
        ))
    }
}
impl Device {
    // 门极超过阈值后通道按过驱电压增大，双向电流在大漏源压下平滑饱和。
    // on_ohm 对应 10 V 栅压，饱和电压为演示模型的可标定参数。
    fn current(&self, vgs: f64, vds: f64) -> (f64, f64, f64, f64) {
        let sat = (vds / self.saturation_v).tanh();
        let beta = 1. / ((10. - self.threshold_v) * self.on_ohm);
        let conductance = (vgs - self.threshold_v).max(0.) * beta;
        let channel = conductance * self.saturation_v * sat;
        let gm = if vgs > self.threshold_v {
            beta * self.saturation_v * sat
        } else {
            0.
        };
        let diode_conductance = if vds < -self.diode_v {
            1. / self.diode_ohm
        } else {
            0.
        };
        (
            channel + diode_conductance * (vds + self.diode_v),
            gm,
            conductance * (1. - sat * sat) + diode_conductance,
            channel,
        )
    }
}

/// 使用有符号功率，窗口边界逐点线性插值，首尾不要求落在采样点上。
pub fn energy(
    time_s: &[f64],
    voltage_v: &[f64],
    current_a: &[f64],
    window: [f64; 2],
) -> Result<f64> {
    let [start, stop] = window;
    if !positive(stop - start)
        || time_s.len() < 2
        || time_s.len() != voltage_v.len()
        || time_s.len() != current_a.len()
        || time_s[0] > start
        || *time_s.last().unwrap() < stop
        || time_s.windows(2).any(|t| t[0] >= t[1])
        || !time_s
            .iter()
            .chain(voltage_v)
            .chain(current_a)
            .all(|x| x.is_finite())
    {
        return Err(problem(
            "integrationWindow",
            "积分窗需被同步时序完整覆盖，时间须严格递增",
        ));
    }
    let mut joule = 0.;
    for (i, t) in time_s.windows(2).enumerate() {
        let a = t[0].max(start);
        let b = t[1].min(stop);
        if a >= b {
            continue;
        }
        let interpolate = |y: &[f64], x: f64| y[i] + (x - t[0]) / (t[1] - t[0]) * (y[i + 1] - y[i]);
        let (v0, v1) = (interpolate(voltage_v, a), interpolate(voltage_v, b));
        let (i0, i1) = (interpolate(current_a, a), interpolate(current_a, b));
        // 两个线性插值量的乘积是二次多项式，分段精确积分。
        joule += (b - a) * ((2. * v0 + v1) * i0 + (2. * v1 + v0) * i1) / 6.;
    }
    if !joule.is_finite() {
        return Err(problem("energy", "能量积分溢出"));
    }
    Ok(joule)
}

/// 以参考电流正向为正，输出自感电压 L·di/dt。
pub fn inductive_voltage(
    inductance_h: f64,
    from_a: f64,
    to_a: f64,
    duration_s: f64,
) -> Result<f64> {
    let drop = inductance_h * (to_a - from_a) / duration_s;
    if !positive(inductance_h) || !positive(duration_s) || !drop.is_finite() {
        return Err(problem("inductanceH", "电感、斜率或时间窗无效"));
    }
    Ok(drop)
}

fn ringing(time: &[f64], vds: &[f64], off: [f64; 2], peak: f64, bus: f64) -> Option<f64> {
    let level = (peak - bus).max(0.) * 0.05 + 0.001 * bus;
    let mut peaks = vec![];
    for i in 1..time.len() - 1 {
        if time[i] < off[0]
            || time[i] > off[1]
            || vds[i] < bus + level
            || vds[i] < vds[i - 1]
            || vds[i] <= vds[i + 1]
        {
            continue;
        }
        let dt = time[i] - time[i - 1];
        let shift = if ((time[i + 1] - time[i]) / dt - 1.).abs() < 1e-6 {
            0.5 * dt * (vds[i - 1] - vds[i + 1]) / (vds[i - 1] - 2. * vds[i] + vds[i + 1])
        } else {
            0.
        };
        peaks.push(time[i] + shift);
        if peaks.len() == 4 {
            break;
        }
    }
    if peaks.len() < 2 {
        return None;
    }
    let periods: Vec<_> = peaks.windows(2).map(|w| w[1] - w[0]).collect();
    let avg = periods.iter().sum::<f64>() / (periods.len() as f64);
    if periods.iter().any(|p| (p / avg - 1.).abs() > 0.20) {
        return None;
    }
    Some(1. / avg)
}

fn metrics(
    study: &DptStudy,
    time: &[f64],
    vds: &[f64],
    vgs: &[f64],
    ids: &[f64],
) -> Result<DptMetrics> {
    let off = study.window(false);
    let on = study.window(true);
    let eon_j = energy(time, vds, ids, on)?;
    let eoff_j = energy(time, vds, ids, off)?;
    let mut vds_peak_v = f64::NEG_INFINITY;
    let mut disturb = f64::NEG_INFINITY;
    for ((t, v), g) in time.iter().zip(vds).zip(vgs) {
        if (off[0]..=off[1]).contains(t) {
            vds_peak_v = vds_peak_v.max(*v);
        }
        if *t >= study.edges()[1] + study.fall_s && *t <= off[1] {
            disturb = disturb.max(g.abs());
        }
    }
    if !vds_peak_v.is_finite() || !disturb.is_finite() {
        return Err(problem("window", "关断窗口缺少采样点"));
    }
    Ok(DptMetrics {
        vds_peak_v,
        vgs_disturbance_v: disturb,
        ringing_hz: ringing(time, vds, off, vds_peak_v, study.bus_v),
        eon_j,
        eoff_j,
    })
}

fn diff(a: &DptMetrics, b: &DptMetrics) -> f64 {
    let drift = |x: f64, y: f64, floor: f64| (x - y).abs() / y.abs().max(floor);
    let ring = match (a.ringing_hz, b.ringing_hz) {
        (None, None) => 0.,
        (Some(x), Some(y)) => drift(x, y, 1.),
        _ => 1.,
    };
    ring.max(drift(a.vds_peak_v, b.vds_peak_v, 1e-6))
        .max(drift(a.vgs_disturbance_v, b.vgs_disturbance_v, 1e-6))
        .max(drift(a.eon_j, b.eon_j, 1e-12))
        .max(drift(a.eoff_j, b.eoff_j, 1e-12))
}

fn trace(
    study: &DptStudy,
    variant: &Variant<'_>,
    dt: f64,
    cancel: &AtomicBool,
) -> Result<(Vec<DptSample>, DptMetrics)> {
    let mut circuit = Circuit::new(study, variant, dt)?;
    let n = (study.end() / dt).ceil() as usize;
    let mut out = Vec::with_capacity(n + 1);
    for k in 0..=n {
        if k % 256 == 0 {
            poll(cancel)?;
        }
        out.push(circuit.solve(k as f64 * dt)?);
    }
    let time: Vec<_> = out.iter().map(|p| p.time_s).collect();
    let vds: Vec<_> = out.iter().map(|p| p.vds_v).collect();
    let vgs: Vec<_> = out.iter().map(|p| p.vgs_v).collect();
    let ids: Vec<_> = out.iter().map(|p| p.ids_a).collect();
    let m = metrics(study, &time, &vds, &vgs, &ids)?;
    Ok((out, m))
}

fn align(times: &[f64], values: &[f64], target: &[f64], offset: f64) -> Result<Vec<f64>> {
    if values.len() != times.len() || values.iter().any(|v| !v.is_finite()) || !offset.is_finite() {
        return Err(problem("measurement", "实测数据通道长度或延时无效"));
    }
    let mut cursor = 1;
    target
        .iter()
        .map(|x| {
            let t = x + offset;
            if t < times[0] || t > times[times.len() - 1] {
                return Err(problem("measurement", "补偿探头延时后测量记录越界"));
            }
            while cursor + 1 < times.len() && times[cursor] < t {
                cursor += 1;
            }
            let p = cursor - 1;
            Ok(values[p]
                + (t - times[p]) / (times[cursor] - times[p]) * (values[cursor] - values[p]))
        })
        .collect()
}

impl DptMetrics {
    fn values(&self) -> [Option<f64>; 5] {
        [
            Some(self.vds_peak_v),
            Some(self.vgs_disturbance_v),
            self.ringing_hz,
            Some(self.eon_j),
            Some(self.eoff_j),
        ]
    }
}

fn compare_shot(
    shot: &MeasuredShot,
    study: &DptStudy,
    b: &ParasiticResult,
    case: &DptCase,
    band: f64,
) -> Result<Vec<Comparison>> {
    if shot.board_sha256 != b.board_sha256
        || shot.fixture_digest != study.fixture_digest()?
        || shot.deskew_s.iter().any(|d| !d.is_finite())
        || shot
            .gate_edges_s
            .into_iter()
            .zip(study.edges())
            .any(|(actual, expected)| {
                !actual.is_finite()
                    || (actual - expected).abs() > 0.05 * study.rise_s.min(study.fall_s)
            })
        || shot.board_serial.trim().is_empty()
        || shot.setup.trim().is_empty()
        || shot.temperature_c != study.temperature_c
        || shot.bus_v != study.bus_v
        || shot.load_h != study.load_h
        || shot.gate_reference != study.gate_reference
        || !positive(shot.bandwidth_hz)
        || shot.bandwidth_hz < band
    {
        return Err(problem(
            "measurement",
            "待比较实物的试验配置、板号、温度、边沿时刻、带宽或探头参考不一致",
        ));
    }
    let t = &shot.time_s;
    if t.len() < 8
        || t.len() > 2_000_000
        || !t.iter().all(|x| x.is_finite())
        || t.windows(2)
            .any(|w| w[1] <= w[0] || (w[1] - w[0]) * band > 0.2)
    {
        return Err(problem(
            "measurement.timeS",
            "实测时间乱序、超过预算或采样未解析有效带宽",
        ));
    }
    let time: Vec<_> = t
        .iter()
        .copied()
        .filter(|x| {
            shot.deskew_s
                .iter()
                .all(|d| *x + d >= t[0] && *x + d <= t[t.len() - 1])
        })
        .collect();
    let vds = align(t, &shot.vds_v, &time, shot.deskew_s[0])?;
    let vgs = align(t, &shot.vgs_v, &time, shot.deskew_s[1])?;
    let ids = match &shot.ids_a {
        Some(i) => align(t, i, &time, shot.deskew_s[2])?,
        None => vec![0.; time.len()],
    };
    let mut measured = metrics(study, &time, &vds, &vgs, &ids)?.values();
    if shot.ids_a.is_none() {
        measured[3] = None;
        measured[4] = None;
    }
    let expected = case.metrics.values();
    let limits = shot.limits.values();
    let u = shot.uncertainty.values();
    let mut values = vec![];
    for (i, name) in [
        "Vds 峰值（V）",
        "关断后 Vgs 扰动（V）",
        "振铃频率（Hz）",
        "Eon（J）",
        "Eoff（J）",
    ]
    .iter()
    .enumerate()
    {
        if limits[i].is_some_and(|x| !positive(x)) || u[i].is_some_and(|x| x < 0. || !x.is_finite())
        {
            return Err(problem("limits", "各项误差预算必须为正，不确定度不得为负"));
        }
        let error = measured[i].zip(expected[i]).map(|(x, y)| (x - y).abs());
        let status = match (error, limits[i], u[i]) {
            _ if i >= 3 && measured[i].is_some_and(|x| x <= 0.) => "失败",
            (Some(e), Some(l), Some(err)) if case.converged && e + err <= l => "通过",
            (Some(e), Some(l), Some(err)) if case.converged && e - err > l => "失败",
            _ => "待验证",
        };
        values.push(Comparison {
            quantity: name.to_string(),
            measured: measured[i],
            predicted: expected[i],
            absolute_error: error,
            limit: limits[i],
            uncertainty: u[i],
            status: status.into(),
        });
    }
    Ok(values)
}

fn spice(
    study: &DptStudy,
    variant: &Variant<'_>,
    model: &str,
    replay: Option<&ReplayWindow>,
) -> String {
    let mut s = String::from(if replay.is_some() {
        "DDEAsim L1-L2 开环重放（不向 L1 反馈）\n"
    } else {
        "DDEAsim DPT\n"
    });
    writeln!(s, "Vbus bus 0 {:.16e}", study.bus_v).unwrap();
    writeln!(s, "R103 sense sense_ret {:.16e}", study.shunt_ohm).unwrap();
    if let Some(window) = replay {
        writeln!(s,"* t0={:.16e} s\nVout out 0 {:.16e}\nRload sh load {:.16e}\nLload load out {:.16e} IC={:.16e}", window.start_s,window.initial.output_v,study.load_ohm,study.load_h,window.initial.load_a).unwrap();
    } else {
        writeln!(
            s,
            "Rload bus load {:.16e}\nLload load sh {:.16e}",
            study.load_ohm, study.load_h
        )
        .unwrap();
    }
    let reference = if study.gate_reference == "localSource" {
        "sl"
    } else {
        "0"
    };
    if let Some(window) = replay {
        window.write_drivers(study, &mut s, reference);
    } else {
        write!(s, "Vcommand drv {reference} PWL(0 0").unwrap();
        for (i, t) in study.edges().into_iter().enumerate() {
            let (a, b, end) = if i % 2 == 0 {
                (0., study.gate_v, t + study.rise_s)
            } else {
                (study.gate_v, 0., t + study.fall_s)
            };
            write!(s, " {t:.16e} {a:.16e} {end:.16e} {b:.16e}").unwrap();
        }
        s.push_str(")\n");
    }
    let high = if replay.is_some() { "drv_h" } else { "sh" };
    for (key, d, driver) in [("h", &study.high_side, high), ("l", &study.low_side, "drv")] {
        let ic = replay.map_or_else(String::new, |window| {
            let initial = window.state(study);
            let i = if key == "h" { 14 } else { 15 };
            format!(" IC={:.16e}", initial[i])
        });
        let drain = format!("d{key}i");
        // 与 P4 一致，Vsense 正端朝封装导线、负端朝芯片，测量注入漏极的总电流。
        let terminal = if key == "l" {
            s.push_str("Vsense dls dli 0\n");
            "dls"
        } else {
            &drain
        };
        let source = format!("s{key}i");
        let gate = format!("g{key}i");
        let g = 1. / ((10. - d.threshold_v) * d.on_ohm);
        writeln!(
            s,
            "Rd{key} d{key} d{key}x {:.16e}\nLd{key} d{key}x {terminal} {:.16e}{ic}",
            d.lead_ohm, d.drain_h
        )
        .unwrap();
        writeln!(
            s,
            "Rs{key} s{key}x s{key} {:.16e}\nLs{key} {source} s{key}x {:.16e}{ic}",
            d.lead_ohm, d.source_h
        )
        .unwrap();
        writeln!(s, "Rg{key} {driver} {gate} {:.16e}", d.gate_ohm).unwrap();
        writeln!(s,"Cgs{key} {gate} {source} {:.16e}\nCgd{key} {gate} {drain} {:.16e}\nCds{key} {drain} {source} {:.16e}",d.cgs_f,d.cgd_f,d.cds_f).unwrap();
        writeln!(s,"Bchannel{key} {drain} {source} I={g:.16e}*max(0,V({gate},{source})-{:.16e})*{:.16e}*tanh(V({drain},{source})/{:.16e})",d.threshold_v,d.saturation_v,d.saturation_v).unwrap();
        writeln!(
            s,
            "Bdiode{key} {drain} {source} I=min(0,V({drain},{source})+{:.16e})/{:.16e}",
            d.diode_v, d.diode_ohm
        )
        .unwrap();
    }
    let [high, low] = pad_assumptions(variant);
    if high {
        writeln!(s, "Cpad dh sh {:.16e}", study.manual_pad_f).unwrap();
    }
    if low {
        writeln!(s, "Cpad2 dl sl {:.16e}", study.manual_pad_f).unwrap();
    }
    if matches!(variant, Variant::Extracted(_)) {
        s.push_str(model);
    } else {
        if matches!(variant, Variant::Manual) {
            writeln!(
                s,
                "Rloop bus trace {:.16e}\nLloop trace dh {:.16e}",
                study.manual_loop_ohm, study.manual_loop_h
            )
            .unwrap();
        } else {
            s.push_str("Vlead bus dh 0\n");
        }
        s.push_str("Vsw sh dl 0\nVsrc sl sense 0\nVret sense_ret 0 0\n");
    }
    writeln!(
        s,
        "Evds vds 0 dli sli 1\nEvgs vgs 0 gli sli 1\nEsw sw 0 sh 0 1\n.temp {:.16e}",
        study.temperature_c
    )
    .unwrap();
    let (step, stop, uic) = if let Some(window) = replay {
        let x = window.state(study);
        s.push_str(".ic");
        for (n, i) in [
            ("bus", 1),
            ("dh", 2),
            ("sh", 3),
            ("dl", 4),
            ("sl", 5),
            ("sense", 6),
            ("sense_ret", 7),
            ("dhi", 8),
            ("ghi", 9),
            ("shi", 10),
            ("dli", 11),
            ("gli", 12),
            ("sli", 13),
            ("out", 18),
        ] {
            write!(s, " V({n})={:.16e}", x[i]).unwrap();
        }
        s.push('\n');
        (study.step_s, window.end_s - window.start_s, " uic")
    } else {
        (study.step_s * 0.25, study.end(), "")
    };
    writeln!(s, ".tran {step:.16e} {stop:.16e} 0 {step:.16e}{uic}").unwrap();
    let signals = if replay.is_some() {
        " i(lload) v(out)"
    } else {
        ""
    };
    writeln!(s, ".save v(vds) i(vsense) v(vgs){signals} v(sw)\n.end").unwrap();
    s
}

fn simulate(
    study: &DptStudy,
    variant: Variant<'_>,
    netlist: &str,
    cancel: &AtomicBool,
) -> Result<DptCase> {
    let mut levels = vec![];
    let mut trace_fine = vec![];
    let mut step_s = study.step_s;
    for i in 0..3 {
        if i > 0 {
            step_s *= 0.5;
        }
        let (samples, values) = trace(study, &variant, step_s, cancel)?;
        levels.push(values);
        if i == 2 {
            trace_fine = samples;
        }
    }
    let change = diff(&levels[1], &levels[2]);
    Ok(DptCase {
        variant: variant.name().into(),
        metrics: levels[2].clone(),
        level_metrics: levels,
        step_s,
        max_relative_change: change,
        converged: change <= 0.02,
        waveform: trace_fine,
        spice: spice(study, &variant, netlist, None),
    })
}

/// 独立双脉冲的三个受控工况。只有提取网络通过复算、端序校核和频带检查才可进入此流程。
pub fn run_dpt(
    result: &ParasiticResult,
    study: &DptStudy,
    cancel: &AtomicBool,
) -> Result<DptReport> {
    poll(cancel)?;
    study.validate()?;
    result.check_for_use()?;
    let network = &result.reduced_model;
    let mut plan = eka_merge_plan(result)?;
    for b in &mut plan.branches {
        match b.id.as_str() {
            "Rloop" => b.value_si = Some(study.manual_loop_ohm),
            "Lloop" => b.value_si = Some(study.manual_loop_h),
            "Cpad" | "Cpad2" => b.value_si = Some(study.manual_pad_f),
            "R103" => b.value_si = Some(study.shunt_ohm),
            _ => {}
        }
    }
    let merged = merge(result, &plan)?;
    let mut band = 0.35 / study.rise_s.min(study.fall_s);
    if network.frequency_hz[0] > 0.
        || network.frequency_hz[1] < band
        || result.temperature_c != study.temperature_c
    {
        return Err(problem(
            "frequencyHz",
            "网络不覆盖直流及门极边沿频带，或器件与板温不一致",
        ));
    }
    let mut diagnostics = vec![
        problem(
            "device",
            "双脉冲采用指定等效模型，未覆盖非线性电容、反向恢复和自热。EKA 默认值为试验假设",
        )
        .warning(),
    ];
    let mut cases = vec![];
    for mode in [Variant::Ideal, Variant::Manual, Variant::Extracted(network)] {
        let mut case = simulate(study, mode, &merged.spice, cancel)?;
        if let Some(f) = case.metrics.ringing_hz {
            if case.variant == "extracted" {
                band = band.max(f);
                if band > network.frequency_hz[1] {
                    return Err(problem("ringingHz", "输出振铃超出提取网络的有效频带"));
                }
            }
        } else {
            diagnostics
                .push(problem(&case.variant, "未观察到可分辨的同周期振铃，频率保持空值").warning());
        }
        if case.metrics.eon_j <= 0. || case.metrics.eoff_j <= 0. {
            case.converged = false;
            diagnostics.push(
                problem(
                    &case.variant,
                    "开关能量非正，须复核电流极性、积分窗和储能回送",
                )
                .warning(),
            );
        }
        if !case.converged {
            diagnostics
                .push(problem(&case.variant, "双脉冲数值或能量检查未通过，禁用布局排序").warning());
        }
        cases.push(case);
    }
    let comparisons = if let Some(shot) = &study.measurement {
        compare_shot(shot, study, result, &cases[2], band)?
    } else {
        diagnostics
            .push(problem("measurement", "缺少同板同步双脉冲测量，硬件精度待验证").warning());
        vec![]
    };
    let status = if comparisons.iter().any(|p| p.status == "失败") {
        "失败"
    } else if comparisons.len() == 5 && comparisons.iter().all(|p| p.status == "通过") {
        "通过"
    } else {
        "待验证"
    };
    Ok(DptReport {
        schema_version: 1,
        fixture_digest: study.fixture_digest()?,
        gate_edges_s: study.edges(),
        input_digest: frozen(&(&result.input_digest, &result.model_digest, study))?,
        board_sha256: result.board_sha256.clone(),
        model_digest: result.model_digest.clone(),
        cases,
        turn_on_window_s: study.window(true),
        turn_off_window_s: study.window(false),
        required_bandwidth_hz: band,
        merge_plan: plan,
        diagnostics,
        comparisons,
        hardware_status: status.into(),
    })
}

#[path = "replay.rs"]
mod replay;
pub use replay::*;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn standalone_devices() {
        let study = eka_dpt();
        let cancel = AtomicBool::new(false);
        for variant in [Variant::Ideal, Variant::Manual] {
            let case = simulate(&study, variant, "", &cancel).unwrap();
            println!(
                "{} 各档 {:?}，最大偏差 {:.6}",
                case.variant, case.level_metrics, case.max_relative_change
            );
            assert!(case.metrics.eon_j > 0. && case.metrics.eoff_j > 0.);
            assert!(case.metrics.vds_peak_v > study.bus_v);
            assert!(case.converged);
        }
    }
}
