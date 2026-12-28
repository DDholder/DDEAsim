//! G3 闭环参考解。沿用 N4 的电感、电容、串联总电阻和交流源，
//! 但由四路门极及理想反并联二极管决定中点电位，不再生成调制波。
use super::{C, CYCLES_PER_LINE, L, LINE_HZ, OMEGA, Plant, R, SWITCH_HZ, State, Step};
use anyhow::{Context, Result, ensure};
use std::f64::consts::FRAC_PI_2;

const PERIOD_NS: u64 = (1e9 / SWITCH_HZ) as u64;
const LINE_NS: u64 = CYCLES_PER_LINE * PERIOD_NS;
const MAX_STEP_NS: u64 = 500;
const HALF_S: f64 = 0.5 / LINE_HZ;

/// 绝对时间半开区间 [start_ns, end_ns)，已含死区和封波；不依赖控制包。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateSegment {
    pub start_ns: u64,
    pub end_ns: u64,
    pub fast_high: bool,
    pub fast_low: bool,
    pub line_high: bool,
    pub line_low: bool,
}

/// 一个完整载波周期内的独立积分和事件计数；不是自启动以来的累计值。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CycleResult {
    pub end: State,
    pub input_j: f64,
    pub output_j: f64,
    pub loss_j: f64,
    pub stored_delta_j: f64,
    pub mean_current_a: f64,
    /// 接受步端点的绝对值峰值，含周期初值。
    pub peak_abs_current_a: f64,
    /// 四路门极原子更新次数，含初次装载，连续重复的电平只计一次。
    pub commutations: u64,
    /// 电感电流到零次数，包括同步反向和二极管截止，不是工频极性变化次数。
    pub zero_crossings: u64,
    /// 实际推进的子区间数，包括零电流时的 RC 放电。
    pub accepted: u64,
    /// 两种有步长上限的四阶法均无误差控制拒步，也不调用 LU。
    pub rejected: u64,
    /// 定位的自然事件总数：电流过零和从截止恢复导通。
    pub roots: u64,
    pub requests: u64,
    pub factorizations: u64,
}

/// 完整载波边界上的定长快照。复制后试算无需重放之前的门极。
#[derive(Clone, Debug, PartialEq)]
pub struct DrivenPlant {
    plant: Plant,
    state: State,
    cycle: u64,
    last_levels: Option<[bool; 4]>,
}

impl DrivenPlant {
    /// 单周期绝对时间跨度，单位 ns。
    pub const PERIOD_NS: u64 = PERIOD_NS;
    /// 实际门极边沿与自然事件会再分割子步，此值仅为积分上限，单位 ns。
    pub const MAX_STEP_NS: u64 = MAX_STEP_NS;

    pub fn new(plant: Plant, initial: State) -> Result<Self> {
        ensure!(
            plant.validate().is_ok() && plant.load_ohm * C >= 1e-9 * MAX_STEP_NS as f64,
            "PFC：负载无效或 RC 时间常数小于参考积分步长"
        );
        ensure!(
            initial.bus_v >= 0. && plant.stored_j(initial).is_finite(),
            "PFC：初始储能或母线电压无效"
        );
        Ok(Self {
            plant,
            state: initial,
            cycle: 0,
            last_levels: None,
        })
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn cycle(&self) -> u64 {
        self.cycle
    }

    /// 仅接受从第 0 拍起连续的四路实际门极。整拍成功后才提交电气状态、模式和时钟。
    pub fn step(&mut self, gates: &[GateSegment]) -> Result<CycleResult> {
        self.advance(gates, MAX_STEP_NS)
    }

    fn advance(&mut self, gates: &[GateSegment], cap_ns: u64) -> Result<CycleResult> {
        self.advance_with::<false>(gates, cap_ns, None)
            .map(|(result, _)| result)
    }

    /// 联合执行的两级四阶 Gauss–Legendre 法。可选采样点按相对周期起点的
    /// 整数 ns 切分实际门极区间；本拍结束才发布该点的电流供下一拍使用。
    pub fn step_gauss(
        &mut self,
        gates: &[GateSegment],
        sample_at_ns: Option<u64>,
    ) -> Result<(CycleResult, Option<f64>)> {
        ensure!(
            sample_at_ns.is_none_or(|ns| (1..PERIOD_NS).contains(&ns)),
            "PFC：采样点必须在一个载波周期内部"
        );
        self.advance_with::<true>(gates, MAX_STEP_NS, sample_at_ns)
    }

    fn advance_with<const GAUSS: bool>(
        &mut self,
        gates: &[GateSegment],
        cap_ns: u64,
        sample_at_ns: Option<u64>,
    ) -> Result<(CycleResult, Option<f64>)> {
        let mut cursor = self
            .cycle
            .checked_mul(PERIOD_NS)
            .context("PFC：载波时钟溢出")?;
        let stop = cursor.checked_add(PERIOD_NS).context("PFC：载波时钟溢出")?;
        let sample_at = sample_at_ns.map(|ns| cursor + ns);
        let mut sampled = None;
        let origin = cursor - cursor % LINE_NS;
        let mut levels = self.last_levels;
        let mut result = CycleResult {
            end: self.state,
            peak_abs_current_a: self.state.current_a.abs(),
            ..Default::default()
        };
        for &gate in gates {
            ensure!(
                gate.start_ns == cursor && cursor < gate.end_ns && gate.end_ns <= stop,
                "PFC：门极段不连续、为空或越过周期边界"
            );
            ensure!(
                !(gate.fast_high && gate.fast_low || gate.line_high && gate.line_low),
                "PFC：同一桥臂上下管不得同时导通"
            );
            let next = [gate.fast_high, gate.fast_low, gate.line_high, gate.line_low];
            if levels != Some(next) {
                result.commutations += 1;
                levels = Some(next);
            }
            // 仅在拍内相对于本工频周期计算浮点时间；整数边界不累积舍入误差。
            while cursor < gate.end_ns {
                let mut end = cursor + cap_ns.min(gate.end_ns - cursor);
                if let Some(ns) = sample_at.filter(|&ns| cursor < ns && ns < end) {
                    end = ns;
                }
                let t = |ns| (ns - origin) as f64 / 1e9;
                self.plant
                    .integrate::<GAUSS>(gate, t(cursor), t(end), &mut result)?;
                if sample_at == Some(end) {
                    sampled = Some(result.end.current_a);
                }
                cursor = end;
            }
        }
        ensure!(cursor == stop, "PFC：门极段未覆盖整个载波周期");
        result.mean_current_a *= SWITCH_HZ;
        result.stored_delta_j = self.plant.stored_j(result.end) - self.plant.stored_j(self.state);
        ensure!(
            [
                result.stored_delta_j,
                result.mean_current_a,
                result.input_j,
                result.output_j,
                result.loss_j
            ]
            .into_iter()
            .all(f64::is_finite),
            "PFC：积分结果不是有限值"
        );
        self.cycle += 1;
        self.state = result.end;
        self.last_levels = levels;
        Ok((result, sampled))
    }
}

impl GateSegment {
    // q = 高频中点 − 工频中点（以母线为单位）。正向电流流入高频臂，
    // 流出工频臂；若该臂双关断，则分别经上管、下管的二极管续流。
    // 反向电流选择相反的二极管。两臂均有管导通时，q 与电流方向无关。
    fn coupling(self, state: State, line_v: f64) -> Option<f64> {
        let pos = f64::from(!self.fast_low) - f64::from(self.line_high);
        let neg = f64::from(self.fast_high) - f64::from(!self.line_low);
        if pos == neg || state.current_a > 0. {
            Some(pos)
        } else if state.current_a < 0. {
            Some(neg)
        } else if line_v > pos * state.bus_v {
            Some(pos)
        } else if line_v < neg * state.bus_v {
            Some(neg)
        } else {
            // 零电流且两种方向均不足以使二极管正偏。不是 q = 0 的同步储能。
            None
        }
    }
}

// 保留首次进入新模式的一侧，误差上限远小于 1 ns 的门极分辨率。
fn event_time(mut lo: f64, mut hi: f64, reached: impl Fn(f64) -> bool) -> f64 {
    while hi - lo > 1e-14 {
        let mid = lo.midpoint(hi);
        if reached(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

impl Plant {
    // 时间限定在一个工频周期。消除 sin(π) 的舍入残差，不能据此判断二极管正偏。
    fn source(&self, time: f64) -> f64 {
        if time == HALF_S || time == 2. * HALF_S {
            0.
        } else {
            self.line_v(time)
        }
    }

    // 在每个固定拓扑中对电流、电压及四个积分量同步进行四阶求积。
    // 损耗只取串联电阻 Ri²，不包含二极管压降、反向恢复和开关损耗。
    fn rk4(&self, x: State, t: f64, end: f64, q: f64) -> (Step, f64) {
        let h = end - t;
        let (u0, um, u1) = (
            self.source(t),
            self.source(t.midpoint(end)),
            self.source(end),
        );
        let slope = |s: State, u| State {
            current_a: (u - R * s.current_a - q * s.bus_v) / L,
            bus_v: (q * s.current_a - s.bus_v / self.load_ohm) / C,
        };
        let at = |k: State, dt| State {
            current_a: x.current_a + dt * k.current_a,
            bus_v: x.bus_v + dt * k.bus_v,
        };
        let a = slope(x, u0);
        let y = at(a, h / 2.);
        let b = slope(y, um);
        let z = at(b, h / 2.);
        let c = slope(z, um);
        let w = at(c, h);
        let d = slope(w, u1);
        let sum = |a, b, c, d| h / 6. * (a + 2. * (b + c) + d);
        let i = [x, y, z, w].map(|s| s.current_a);
        let i2 = i.map(|i| i * i);
        let v2 = [x, y, z, w].map(|s| s.bus_v * s.bus_v);
        (
            Step {
                end: State {
                    current_a: x.current_a
                        + sum(a.current_a, b.current_a, c.current_a, d.current_a),
                    bus_v: x.bus_v + sum(a.bus_v, b.bus_v, c.bus_v, d.bus_v),
                },
                input_j: sum(u0 * i[0], um * i[1], um * i[2], u1 * i[3]),
                output_j: sum(v2[0], v2[1], v2[2], v2[3]) / self.load_ohm,
                loss_j: R * sum(i2[0], i2[1], i2[2], i2[3]),
            },
            sum(i[0], i[1], i[2], i[3]),
        )
    }

    // 固定拓扑满足 x' = A x + b(t)。令 B = h A，消去两级隐式方程的
    // 交叉项，两组斜率共用 D = I - B/2 + B²/12，直接解二阶矩阵。
    // 电流与功率取同一对 Gauss 节点做求积，保留二次储能平衡。
    fn gauss4(&self, x: State, t: f64, end: f64, q: f64) -> (Step, f64) {
        let h = end - t;
        let r = 3_f64.sqrt() / 6.;
        let (a, b, c, d) = (-h * R / L, -h * q / L, h * q / C, -h / (C * self.load_ohm));
        let s = (a + d) / 12. - 0.5;
        let (m, n, p, w) = (
            1. - a / 2. + (a * a + b * c) / 12.,
            b * s,
            c * s,
            1. - d / 2. + (d * d + b * c) / 12.,
        );
        let det = m * w - n * p;
        let u1 = self.source(t + h * (0.5 - r));
        let u2 = self.source(t + h * (0.5 + r));
        let (i, v) = (x.current_a, x.bus_v);
        let f = |u| (u - R * i - q * v) / L;
        let g = (q * i - v / self.load_ohm) / C;
        let slope = |f: f64, other: f64, offset: f64| {
            let j = (0.25 + offset) * other - 0.25 * f;
            let z = offset * g;
            let x = f + a * j + b * z;
            let y = g + c * j + d * z;
            ((w * x - n * y) / det, (m * y - p * x) / det)
        };
        let (di1, dv1) = slope(f(u1), f(u2), -r);
        let (di2, dv2) = slope(f(u2), f(u1), r);
        let state = |init: f64, k1: f64, k2: f64| {
            let mid = init + 0.25 * h * (k1 + k2);
            (
                mid - h * r * k2,
                mid + h * r * k1,
                init + 0.5 * h * (k1 + k2),
            )
        };
        let (i1, i2, current_a) = state(i, di1, di2);
        let (v1, v2, bus_v) = state(v, dv1, dv2);
        (
            Step {
                end: State { current_a, bus_v },
                input_j: h * (u1 * i1 + u2 * i2) / 2.,
                output_j: h * (v1 * v1 + v2 * v2) / (2. * self.load_ohm),
                loss_j: h * R * (i1 * i1 + i2 * i2) / 2.,
            },
            h * (i1 + i2) / 2.,
        )
    }

    fn integrate<const GAUSS: bool>(
        &self,
        gate: GateSegment,
        mut t: f64,
        end: f64,
        result: &mut CycleResult,
    ) -> Result<()> {
        let mut events = 0;
        while t < end {
            ensure!(events < 8, "PFC：子区间内换流未收敛");
            let x = result.end;
            let mut stop = end;
            if let Some(q) = gate.coupling(x, self.source(t)) {
                let trial = |s| {
                    if GAUSS {
                        self.gauss4(x, t, s, q)
                    } else {
                        self.rk4(x, t, s, q)
                    }
                };
                let (mut step, mut charge) = trial(stop);
                let drive = |s, y: State| self.source(s) - q * y.bus_v - R * y.current_a;
                let initial = drive(t, x);
                let sign = if x.current_a != 0. {
                    x.current_a.signum()
                } else if initial != 0. {
                    initial.signum()
                } else {
                    step.end.current_a.signum()
                };
                let crossed = |s| trial(s).0.end.current_a * sign <= 0.;
                let bracket = if step.end.current_a * sign <= 0.
                    && (x.current_a != 0. || step.end.current_a != 0.)
                {
                    Some(stop)
                } else if initial * sign < 0. && drive(stop, step.end) * sign > 0. {
                    // 端点同号也可能先截止再恢复；在电流极值处检查第一次过零。
                    let turn = event_time(t, stop, |s| drive(s, trial(s).0.end) * sign >= 0.);
                    crossed(turn).then_some(turn)
                } else {
                    None
                };
                if let Some(hi) = bracket {
                    stop = event_time(t, hi, crossed);
                    (step, charge) = trial(stop);
                    step.end.current_a = 0.;
                    result.zero_crossings += 1;
                    result.roots += 1;
                }
                result.input_j += step.input_j;
                result.output_j += step.output_j;
                result.loss_j += step.loss_j;
                result.mean_current_a += charge;
                result.end = step.end;
            } else {
                // 封波不等于断开交流侧：母线按 RC 放电，线路超过钳位电压后重新整流。
                let tau = self.load_ohm * C;
                let discharge = |s: f64| State {
                    current_a: 0.,
                    bus_v: x.bus_v * (-(s - t) / tau).exp(),
                };
                let on = |s| gate.coupling(discharge(s), self.source(s)).is_some();
                // 截止期间 |u|/v 的峰值可能位于步内；半周边界必为载波边界。
                let peak = (FRAC_PI_2 + (OMEGA * tau).recip().atan()) / OMEGA
                    + if t >= HALF_S { HALF_S } else { 0. };
                let hi = if t < peak && peak < end { peak } else { end };
                if on(hi) {
                    stop = event_time(t, hi, on);
                    result.roots += 1;
                }
                result.end = discharge(stop);
                // 对 v(t)²/R_load 直接积分，避免短时放电时两大数相减。
                result.output_j += -0.5 * C * x.bus_v.powi(2) * (-2. * (stop - t) / tau).exp_m1();
            }
            ensure!(
                result.end.bus_v >= 0.
                    && result.end.bus_v.is_finite()
                    && result.end.current_a.is_finite(),
                "PFC：功率级状态非有限或母线反压超出模型范围"
            );
            result.peak_abs_current_a = result.peak_abs_current_a.max(result.end.current_a.abs());
            result.accepted += 1;
            events += 1;
            t = stop;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
