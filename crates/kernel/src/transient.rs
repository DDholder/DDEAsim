//! Incremental N2. One transaction applies a complete drive vector and
//! advances to an absolute appointment, or leaves the old point intact.
use crate::{
    CircuitPlan, FactorKey, Gates, Indicator, Kind, LinearSolver, Matrix, Modes, Network, Resolved,
    RunStats, Sample, State, Stepper, Storage, SwitchOptions, positive, resolve,
    solver::{Lu, dot, norm},
    storage_at,
    switching::{monitors, next_step, root_seed, sample},
};
use anyhow::{Result, anyhow, ensure};

struct ExcursionBound {
    gain: f64,
    feedback: f64,
    rhs: Vec<f64>,
}
impl ExcursionBound {
    // For constant sources A*d = [integral(b-G*x); 0], A = [E; Q*G].
    // A verified left inverse L bounds the entire excursion, not just the two
    // endpoints. Any doubtful conditioning sends us to the full root search.
    fn new(p: &CircuitPlan) -> Option<Self> {
        if p.elements().iter().any(|e| e.signal.is_some()) {
            return None;
        }
        let n = p.rows().len();
        let q = &p.constraints().q;
        let mut a = Matrix::zeros(n + q.nr, n);
        a.insert(0, 0, p.e());
        a.insert(n, 0, &q.mul(p.g()));
        if !a.valid() {
            return None;
        }
        let lu = Lu::full(a.clone());
        if lu.rank != n {
            return None;
        }
        let left = lu.left_inverse();
        if !left.valid() || left.norm() * a.norm() >= 1e8 {
            return None;
        }
        let mut check = left.mul(&a);
        for i in 0..n {
            check[(i, i)] -= 1.;
        }
        if !check.valid() || check.norm() >= 0.125 {
            return None;
        }
        let gain = (0..n)
            .map(|i| left.row(i)[..n].iter().map(|v| v.abs()).sum::<f64>())
            .fold(0., f64::max);
        Some(Self {
            gain,
            feedback: gain * p.g().norm(),
            rhs: p.rhs(0.).ok()?,
        })
    }
    fn excludes(
        &self,
        p: &CircuitPlan,
        start: &State,
        h: f64,
        indicators: &[Indicator<'_>],
    ) -> bool {
        if h * self.feedback >= 0.25 {
            return false;
        }
        let residual = self
            .rhs
            .iter()
            .enumerate()
            .map(|(i, b)| (b - dot(p.g().row(i), &start.x)).abs())
            .fold(0., f64::max);
        let limit = 4. * h * self.gain * residual + 1e-10 * (1. + norm(&start.x));
        indicators
            .iter()
            .all(|item| (item.value)(start) < -limit - item.value_tolerance)
    }
}
struct Segment {
    point: Resolved,
    indicators: Vec<Indicator<'static>>,
    bound: Option<ExcursionBound>,
    derivative: std::sync::OnceLock<Lu>,
}
impl Segment {
    fn new(
        net: &Network,
        storage: &Storage,
        time: f64,
        gates: &Gates,
        seed: Modes,
        o: SwitchOptions,
    ) -> Result<Self> {
        let point = resolve(net, storage, time, gates, seed, o.modes)?;
        let indicators = monitors(net, &point, o.modes);
        let bound = if indicators.is_empty() {
            None
        } else {
            ExcursionBound::new(&point.plan)
        };
        Ok(Self {
            point,
            indicators,
            bound,
            derivative: std::sync::OnceLock::new(),
        })
    }
    fn settle(
        &self,
        net: &Network,
        state: &State,
        gates: &Gates,
        roots: &[String],
        o: SwitchOptions,
    ) -> Result<Self> {
        let seed = root_seed(net, self.point.modes.clone(), roots);
        Self::new(
            net,
            &storage_at(&self.point.plan, state)?,
            state.time,
            gates,
            seed,
            o,
        )
    }
}
/// 一次已提交的自然换流。两侧量都在根时刻从相应的模式方程读取。
pub struct NaturalTransition {
    pub time: f64,
    pub id: String,
    pub before: crate::Mode,
    pub after: crate::Mode,
    pub left: f64,
    pub right: f64,
}

/// Incremental simulation starting with all drives low. Failed operations
/// preserve the stable point and event counts, but solver work is counted.
pub struct Transient {
    net: Network,
    meter: Option<crate::power::Meter>,
    leakage_branches: Vec<(String, String)>,
    options: SwitchOptions,
    solver: LinearSolver,
    gates: Gates,
    active: Segment,
    version: u64,
    suggested: f64,
    stats: RunStats,
    stable: Sample,
    last_roots: Vec<NaturalTransition>,
}
impl Transient {
    pub fn new(net: Network, options: SwitchOptions) -> Result<Self> {
        Self::with_gates(net, options, &Gates::new())
    }
    /// 直接在第一段实际驱动下求解，避免人为制造一个全关断工况。
    pub fn with_gates(net: Network, options: SwitchOptions, initial: &Gates) -> Result<Self> {
        let gates: Gates = options
            .validate(&net)?
            .into_iter()
            .map(|s| {
                let high = initial.get(&s) == Some(&true);
                (s, high)
            })
            .collect();
        ensure!(
            initial.keys().all(|k| gates.contains_key(k)),
            "存在未绑定的初始驱动。"
        );
        let active = Segment::new(&net, &net.initial, 0., &gates, vec![], options)?;
        let stable = sample(&net, &active.point, &active.point.state)?;
        // 仅建立一次并联漏电阻与电容的关联，调阻和换流均不改变支路拓扑。
        let leakage_branches = net
            .linear
            .iter()
            .filter_map(|r| {
                let id = r.id.strip_prefix("/leakage/")?;
                (r.kind == Kind::R
                    && net
                        .linear
                        .iter()
                        .any(|c| c.kind == Kind::C && c.id == id && c.p == r.p && c.n == r.n))
                .then(|| (id.to_owned(), r.id.clone()))
            })
            .collect();
        Ok(Self {
            leakage_branches,
            last_roots: Vec::new(),
            meter: None,
            net,
            options,
            solver: LinearSolver::new(options.cache_capacity),
            gates,
            active,
            version: 0,
            suggested: options.max_step,
            stats: RunStats {
                frames: 1,
                ..Default::default()
            },
            stable,
        })
    }
    /// 从初始时刻累计，保持旧工程的时间步和记录开销不变。
    pub fn enable_power_meter(&mut self) -> Result<()> {
        ensure!(self.time() == 0., "功率统计应在启动仿真前启用。");
        self.meter = Some(crate::power::Meter::new(&self.net));
        Ok(())
    }
    pub fn power_readings(
        &self,
    ) -> Result<std::collections::BTreeMap<String, crate::ComponentPower>> {
        match &self.meter {
            Some(meter) => meter.readings(&self.net, &self.active.point),
            None => Ok(Default::default()),
        }
    }
    pub fn stats(&self) -> RunStats {
        RunStats {
            solver: self.solver.stats(),
            ..self.stats
        }
    }
    /// The last settled right limit, including at initialization.
    pub fn sample(&self) -> Sample {
        self.stable.clone()
    }
    pub fn time(&self) -> f64 {
        self.active.point.state.time
    }
    pub fn roots(&self) -> &[NaturalTransition] {
        &self.last_roots
    }
    pub fn plan(&self) -> &CircuitPlan {
        &self.active.point.plan
    }
    /// 在同一个已提交的状态上由 MNA 方程求支路电流。电容只依赖电位导数的差，
    /// 任意公共模导数不影响结果。这里不对记录帧做数值差分。
    pub fn currents(&self) -> Result<Storage> {
        let point = &self.active.point;
        let p = &point.plan;
        let x = &point.state.x;
        let t = self.time();
        let mut result = Storage::new();
        let mut dx = Vec::new();
        if self.net.linear.iter().any(|e| e.kind == Kind::C) {
            let b = p
                .rhs(t)?
                .iter()
                .zip(p.g().mv(x))
                .map(|(r, g)| r - g)
                .collect::<Vec<_>>();
            // 只在同一已装配模式内复用。门极、源项或系数变化会创建新段。
            let factor = || Lu::full(p.e().clone());
            dx = if self.options.cache_capacity == 0 {
                factor().solve(&b)
            } else {
                self.active.derivative.get_or_init(factor).solve(&b)
            };
            let residual = p.e().mv(&dx);
            ensure!(
                residual
                    .iter()
                    .zip(&b)
                    .all(|(a, b)| (a - b).abs() <= 1e-8 * (1. + a.abs() + b.abs())),
                "电容电流未通过方程残差检查。"
            );
        }
        let v = |s: &str, y: &[f64]| -> Result<f64> { Ok(p.node(s)?.map_or(0., |i| y[i])) };
        for e in &self.net.linear {
            let value = match e.kind {
                Kind::Mutual => continue,
                Kind::R => (v(&e.p, x)? - v(&e.n, x)?) / e.value,
                Kind::C => (v(&e.p, &dx)? - v(&e.n, &dx)?) * e.value,
                Kind::Current => e.signal.as_ref().map_or(e.value, |f| f(t)),
                Kind::VCCS => (v(&e.control_p, x)? - v(&e.control_n, x)?) * e.value,
                Kind::CCCS => x[p.branch(&e.control_branch)?] * e.value,
                _ => x[p.branch(&e.id)?],
            };
            ensure!(value.is_finite(), "{} 支路电流非有限。", e.id);
            result.insert(e.id.clone(), value);
        }
        // 外部电流探针测量的是电容引脚总电流。漏电支路与理想电容并联，
        // 独立保留其内部读数，以便与 ESR 的串联损耗分别统计。
        for (id, branch) in &self.leakage_branches {
            let leak = result[branch];
            let total = result
                .get_mut(id)
                .ok_or_else(|| anyhow!("缺少 {id} 电容电流。"))?;
            *total += leak;
            ensure!(total.is_finite(), "{id} 电容端电流非有限。");
        }
        for (id, obs) in &self.stable.devices {
            result.insert(id.clone(), obs.current);
        }
        Ok(result)
    }
    pub fn set_resistance(&mut self, id: &str, ohms: f64) -> Result<()> {
        self.set_resistances([(id, ohms)])
    }
    /// 同一时刻的多支路调阻只重建一次网络，避免短暂求解不存在的中间工况。
    pub fn set_resistances<'a>(
        &mut self,
        changes: impl IntoIterator<Item = (&'a str, f64)>,
    ) -> Result<()> {
        self.set_values(changes.into_iter().map(|(id, r)| (id, Kind::R, r)))
    }
    /// 同一断点的所有独立源和电阻一起更改，任何一项失败都不提交。
    pub fn set_values<'a>(
        &mut self,
        changes: impl IntoIterator<Item = (&'a str, Kind, f64)>,
    ) -> Result<()> {
        let mut net = self.net.clone();
        let mut changed = false;
        for (id, kind, ohms) in changes {
            ensure!(
                (kind == Kind::R && positive(ohms) && ohms.recip().is_finite())
                    || (matches!(kind, Kind::Voltage | Kind::Current) && ohms.is_finite()),
                "{id} 的电阻或独立源参数无效。"
            );
            let e = net
                .linear
                .iter_mut()
                .find(|e| e.kind == kind && e.id == id && e.signal.is_none())
                .ok_or_else(|| anyhow!("找不到可更新的支路 {id}"))?;
            changed |= e.value != ohms;
            e.value = ohms;
        }
        if !changed {
            return Ok(());
        }
        let active = self.active.settle(
            &net,
            &self.active.point.state,
            &self.gates,
            &[],
            self.options,
        )?;
        self.stable = sample(&net, &active.point, &active.point.state)?;
        self.net = net;
        self.active = active;
        self.version += 1;
        Ok(())
    }
    /// Apply the entire drive vector now (absent means low), then integrate
    /// to absolute time `end` in seconds. Equal time changes gates only.
    pub fn advance(&mut self, end: f64, drives: &Gates) -> Result<()> {
        ensure!(
            end.is_finite() && end >= self.time(),
            "invalid or past transient appointment"
        );
        for id in drives.keys() {
            ensure!(self.gates.contains_key(id), "unknown drive: {id}");
        }
        let high = |s: &str| drives.get(s) == Some(&true);
        let changes = self.gates.iter().filter(|(s, v)| **v != high(s)).count();
        let o = self.options;
        let mut version = self.version;
        let mut pending = if changes > 0 {
            version += 1;
            Some(
                self.active
                    .settle(&self.net, &self.active.point.state, drives, &[], o)?,
            )
        } else {
            None
        };
        let mut state = pending.as_ref().unwrap_or(&self.active).point.state.clone();
        let mut totals = self.stats;
        let mut meter = self.meter.clone();
        let mut roots = Vec::new();
        totals.edges += changes;
        let mut next = self.suggested;
        while state.time < end {
            ensure!(
                totals.frames - self.stats.frames < o.max_steps,
                "switching step budget exhausted"
            );
            let segment = pending.as_ref().unwrap_or(&self.active);
            let safe = segment.bound.as_ref().is_some_and(|bound| {
                bound.excludes(
                    &segment.point.plan,
                    &state,
                    end - state.time,
                    &segment.indicators,
                )
            });
            let mut stepper =
                Stepper::new(&segment.point.plan, &mut self.solver).with_key(FactorKey {
                    mode: version,
                    ..Default::default()
                });
            let step = next_step(
                &mut stepper,
                &state,
                next,
                end,
                &segment.indicators,
                o,
                safe,
            )?;
            if let Some(meter) = &mut meter {
                meter.integrate(
                    &self.net,
                    &segment.point,
                    &state,
                    &step.trial.first_half.end,
                    &step.trial.second_half.end,
                )?;
            }
            state = step.trial.second_half.end;
            next = step.trial.suggested_step;
            totals.frames += 1;
            totals.retries += step.retries;
            totals.roots += step.roots.len();
            if !step.roots.is_empty() {
                version += 1;
                let settled = segment.settle(&self.net, &state, drives, &step.roots, o)?;
                for (i, d) in self.net.devices.iter().enumerate() {
                    let before = segment.point.modes[i];
                    let after = settled.point.modes[i];
                    if before != after || step.roots.contains(&d.id) {
                        let left = crate::observe(&segment.point.plan, &state, d, before)?.current;
                        let right =
                            crate::observe(&settled.point.plan, &settled.point.state, d, after)?
                                .current;
                        roots.push(NaturalTransition {
                            time: state.time,
                            id: d.id.clone(),
                            before,
                            after,
                            left,
                            right,
                        });
                    }
                }
                state = settled.point.state.clone();
                pending = Some(settled);
            }
        }
        // No user-visible state or event count changes until all substeps and
        // the final observations succeeded. LU attempts remain in solver stats.
        self.stable = sample(
            &self.net,
            &pending.as_ref().unwrap_or(&self.active).point,
            &state,
        )?;
        if let Some(segment) = pending {
            self.active = segment;
        }
        self.active.point.state = state;
        if changes > 0 {
            for (s, v) in &mut self.gates {
                *v = high(s);
            }
        }
        self.stats = totals;
        self.meter = meter;
        self.last_roots = roots;
        self.suggested = next;
        self.version = version;
        Ok(())
    }
}
