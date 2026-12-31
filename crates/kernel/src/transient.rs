//! Incremental N2. One transaction applies a complete drive vector and
//! advances to an absolute appointment, or leaves the old point intact.
use crate::{
    CircuitPlan, FactorKey, Gates, Indicator, Kind, LinearSolver, Modes, Network, Resolved,
    RunStats, Sample, State, Stepper, Storage, SwitchOptions, positive, resolve,
    solver::Lu,
    storage_at,
    switching::{monitors, next_step, root_seed, sample},
};
use anyhow::{Result, anyhow, ensure};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::time::Instant;

mod bound;
use bound::ExcursionBound;
mod monitor;
pub use monitor::{AdvanceStop, Monitor, Threshold, ThresholdHit};
mod topology;
use topology::Topology;
pub use topology::TransientProfile;

struct Segment {
    point: Resolved,
    indicators: Vec<Indicator<'static>>,
    bound: std::sync::OnceLock<Option<ExcursionBound>>,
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
        topology: &mut Option<Topology>,
    ) -> Result<Self> {
        let point = if let Some(cache) = topology {
            let started = Instant::now();
            cache.stats.resolutions += 1;
            let result =
                crate::devices::resolve_with(net, storage, time, gates, seed, o.modes, |modes| {
                    cache.plan(net, modes)
                });
            cache.stats.settle += started.elapsed();
            result?
        } else {
            resolve(net, storage, time, gates, seed, o.modes)?
        };
        let indicators = monitors(net, &point, o.modes);
        Ok(Self {
            point,
            indicators,
            bound: std::sync::OnceLock::new(),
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
        topology: &mut Option<Topology>,
    ) -> Result<Self> {
        let seed = root_seed(net, self.point.modes.clone(), roots);
        Self::new(
            net,
            &storage_at(&self.point.plan, state)?,
            state.time,
            gates,
            seed,
            o,
            topology,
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
    energy: crate::power::TerminalEnergy,
    work: Cell<crate::MeasurementWork>,
    left_branches: Option<BTreeSet<String>>,
    feedback: RefCell<Storage>,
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
    topology: Option<Topology>,
}
impl Transient {
    pub fn new(net: Network, options: SwitchOptions) -> Result<Self> {
        Self::with_gates(net, options, &Gates::new())
    }
    /// 直接在第一段实际驱动下求解，避免人为制造一个全关断工况。
    pub fn with_gates(net: Network, options: SwitchOptions, initial: &Gates) -> Result<Self> {
        Self::build(net, options, initial, None)
    }

    /// 显式试验入口。LU 和导数缓存仍由 options.cache_capacity 决定。
    /// topology_capacity 为零时每次重新装配，计时和求解路径与启用缓存时相同。
    pub fn profiled(
        net: Network,
        options: SwitchOptions,
        initial: &Gates,
        topology_capacity: usize,
    ) -> Result<Self> {
        Self::build(
            net,
            options,
            initial,
            Some(Topology::new(topology_capacity)?),
        )
    }

    pub fn profile(&self) -> Option<TransientProfile> {
        self.topology.as_ref().map(|v| v.stats)
    }

    fn build(
        net: Network,
        options: SwitchOptions,
        initial: &Gates,
        mut topology: Option<Topology>,
    ) -> Result<Self> {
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
        let active = Segment::new(
            &net,
            &net.initial,
            0.,
            &gates,
            vec![],
            options,
            &mut topology,
        )?;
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
            topology,
            last_roots: Vec::new(),
            meter: None,
            energy: Default::default(),
            work: Default::default(),
            left_branches: None,
            feedback: RefCell::default(),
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
    /// 整机分析单独启用，支路功率表无需开启此积分器。
    pub fn enable_power_meter(&mut self) -> Result<()> {
        ensure!(self.time() == 0., "功率统计应在启动仿真前启用。");
        self.meter = Some(crate::power::Meter::new(&self.net));
        Ok(())
    }
    pub fn measure_energy(&mut self, id: &str, p: &str, n: &str) -> Result<()> {
        self.measure_port_energy(id, id, p, n)
    }
    pub fn measure_port_energy(&mut self, key: &str, id: &str, p: &str, n: &str) -> Result<()> {
        ensure!(self.time() == 0., "能量表应在启动仿真前接线。");
        self.energy
            .ports
            .insert(key.into(), (id.into(), p.into(), n.into()));
        self.energy.joules.insert(key.into(), Default::default());
        Ok(())
    }
    pub fn terminal_energy(&self, id: &str) -> Result<f64> {
        self.energy
            .joules
            .get(id)
            .map(crate::power::Joules::total)
            .ok_or_else(|| anyhow!("支路 {id} 未接能量表。"))
    }
    pub fn terminal_power(&self, voltage: f64, current: f64) -> f64 {
        let mut work = self.work.get();
        work.terminal_power += 1;
        self.work.set(work);
        voltage * current
    }
    pub fn measurement_work(&self) -> crate::MeasurementWork {
        self.work.get()
    }
    /// 只限制左极限采样，不改变比较器的连续监视条件或控制调度。
    pub fn request_left_currents(&mut self, ids: impl IntoIterator<Item = String>) {
        self.left_branches = Some(ids.into_iter().collect());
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
    /// 控制器和仪表借用已求得的稳定截面，不复制整张电位与器件表。
    pub fn settled(&self) -> &Sample {
        &self.stable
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
    /// 返回当前已提交的电路网络，供预检读取实际参与装配的元件和器件参数。
    pub fn network(&self) -> &Network {
        &self.net
    }
    /// 在同一个已提交的状态上由 MNA 方程求支路电流。电容只依赖电位导数的差，
    /// 任意公共模导数不影响结果。这里不对记录帧做数值差分。
    pub fn currents(&self) -> Result<Storage> {
        self.currents_at(
            &self.active,
            &self.active.point.state,
            Some(&self.stable),
            None,
        )
    }
    /// 仅缓存当前稳定截面上已供给控制器的电流。换流、调阻或时间推进后立即失效。
    pub fn feedback_currents<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> Result<Storage> {
        let result = self.selected_currents(ids)?;
        self.feedback.borrow_mut().extend(result.clone());
        Ok(result)
    }
    pub fn selected_currents<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> Result<Storage> {
        let mut ids = ids.into_iter().collect::<BTreeSet<_>>();
        let cached = self.feedback.borrow();
        let mut ready = Storage::new();
        if !cached.is_empty() {
            ids.retain(|id| match cached.get(*id) {
                None => true,
                Some(amperes) => {
                    ready.insert((*id).into(), *amperes);
                    false
                }
            });
        }
        let mut measured = self.currents_at(
            &self.active,
            &self.active.point.state,
            Some(&self.stable),
            Some(&ids),
        )?;
        measured.append(&mut ready);
        Ok(measured)
    }
    fn currents_at(
        &self,
        segment: &Segment,
        state: &State,
        point: Option<&Sample>,
        ids: Option<&BTreeSet<&str>>,
    ) -> Result<Storage> {
        if ids.is_some_and(BTreeSet::is_empty) {
            return Ok(Storage::new());
        }
        let selected = |id: &str| ids.is_none_or(|set| set.contains(id));
        let mut work = self.work.get();
        let p = &segment.point.plan;
        let x = &state.x;
        let t = state.time;
        let mut result = Storage::new();
        let mut dx = Vec::new();
        if self
            .net
            .linear
            .iter()
            .any(|e| e.kind == Kind::C && selected(&e.id))
        {
            work.capacitor_derivatives += 1;
            let b = p
                .rhs(t)?
                .iter()
                .zip(p.g_at(t)?.mv(x))
                .map(|(r, g)| r - g)
                .collect::<Vec<_>>();
            // 只在同一已装配模式内复用。门极、源项或系数变化会创建新段。
            let factor = || Lu::full(p.e().clone());
            dx = if self.options.cache_capacity == 0 {
                factor().solve(&b)
            } else {
                segment.derivative.get_or_init(factor).solve(&b)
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
            if !selected(&e.id) && !e.id.strip_prefix("/leakage/").is_some_and(selected) {
                continue;
            }
            let value = match e.kind {
                Kind::Mutual => continue,
                Kind::R => (v(&e.p, x)? - v(&e.n, x)?) / e.value_at(t)?,
                Kind::C => (v(&e.p, &dx)? - v(&e.n, &dx)?) * e.value,
                Kind::Current => e.value_at(t)?,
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
            if !selected(id) {
                continue;
            }
            let leak = result[branch];
            let total = result
                .get_mut(id)
                .ok_or_else(|| anyhow!("缺少 {id} 电容电流。"))?;
            *total += leak;
            ensure!(total.is_finite(), "{id} 电容端电流非有限。");
        }
        for (i, d) in self.net.devices.iter().enumerate() {
            if !selected(&d.id) {
                continue;
            }
            let current = match point {
                Some(point) => point.devices[&d.id].current,
                None => crate::observe(p, state, d, segment.point.modes[i])?.current,
            };
            result.insert(d.id.clone(), current);
        }
        work.currents += result.len();
        self.work.set(work);
        if ids.is_some() {
            result.retain(|id, _| selected(id));
        }
        Ok(result)
    }
    fn left_limit(&self, segment: &Segment, state: &State) -> Result<(Sample, Storage)> {
        let point = sample(&self.net, &segment.point, state)?;
        let ids = self
            .left_branches
            .as_ref()
            .map(|set| set.iter().map(String::as_str).collect());
        let currents = self.currents_at(segment, state, Some(&point), ids.as_ref())?;
        Ok((point, currents))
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
        let mut topology = self.topology.as_ref().map(Topology::revised);
        let active = self.active.settle(
            &net,
            &self.active.point.state,
            &self.gates,
            &[],
            self.options,
            &mut topology,
        )?;
        self.stable = sample(&net, &active.point, &active.point.state)?;
        self.feedback.get_mut().clear();
        self.net = net;
        self.topology = topology;
        self.active = active;
        self.version += 1;
        Ok(())
    }
    /// Apply the entire drive vector now (absent means low), then integrate
    /// to absolute time `end` in seconds. Equal time changes gates only.
    pub fn advance(&mut self, end: f64, drives: &Gates) -> Result<()> {
        self.integrate_until(end, drives, None).map(|_| ())
    }

    fn integrate_until(
        &mut self,
        end: f64,
        drives: &Gates,
        stop: Option<&[Threshold]>,
    ) -> Result<AdvanceStop> {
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
            Some(self.active.settle(
                &self.net,
                &self.active.point.state,
                drives,
                &[],
                o,
                &mut self.topology,
            )?)
        } else {
            None
        };
        let mut state = pending.as_ref().unwrap_or(&self.active).point.state.clone();
        let active = pending.as_ref().unwrap_or(&self.active);
        let mut watch = stop
            .filter(|limits| !limits.is_empty())
            .map(|limits| monitor::Watch::bind(&self.net, active, limits, o))
            .transpose()?;
        let mut hits = watch.as_ref().map_or_else(Vec::new, |w| w.initial(&state));
        let mut left = if hits.is_empty() {
            None
        } else {
            Some(self.left_limit(active, &state)?)
        };
        let mut totals = self.stats;
        let mut meter = self.meter.clone();
        let mut joules = self.energy.joules.clone();
        let energy_ids = self
            .energy
            .ports
            .values()
            .map(|(id, _, _)| id.as_str())
            .collect::<BTreeSet<_>>();
        let mut roots = Vec::new();
        totals.edges += changes;
        let mut next = self.suggested;
        while state.time < end && hits.is_empty() {
            ensure!(
                totals.frames - self.stats.frames < o.max_steps,
                "switching step budget exhausted"
            );
            let segment = pending.as_ref().unwrap_or(&self.active);
            if let Some(watch) = &mut watch {
                watch.arm(&state);
            }
            let mut stepper =
                Stepper::new(&segment.point.plan, &mut self.solver).with_key(FactorKey {
                    mode: version,
                    ..Default::default()
                });
            let timer = self.topology.as_ref().map(|_| Instant::now());
            if timer.is_some() {
                stepper.probe_time = Some(Default::default());
            }
            let mut step = next_step(
                &mut stepper,
                &state,
                next,
                end,
                watch
                    .as_ref()
                    .map_or(&segment.indicators, |w| &w.indicators),
                o,
                |h| {
                    if segment.indicators.is_empty() && watch.is_none() {
                        return false;
                    }
                    // 纯门极或保护比较器也可使用区间界。只在首次实际推进时建立。
                    let bound = segment.bound.get_or_init(|| {
                        ExcursionBound::new(&self.net, &segment.point, &segment.indicators)
                    });
                    bound.as_ref().is_some_and(|bound| {
                        bound.excludes(
                            &segment.point.plan,
                            &state,
                            h,
                            &segment.indicators,
                            watch.as_ref(),
                        )
                    })
                },
            )?;
            if let (Some(timer), Some(cache), Some(probes)) =
                (timer, &mut self.topology, stepper.probe_time)
            {
                cache.stats.integration += timer.elapsed().saturating_sub(probes);
                cache.stats.probes += probes;
            }
            if let Some(meter) = &mut meter {
                let mut work = self.work.get();
                work.analysis_steps += 1;
                self.work.set(work);
                meter.integrate(
                    &self.net,
                    &segment.point,
                    &state,
                    &step.trial.first_half.end,
                    &step.trial.second_half.end,
                )?;
            }
            // 使用本次已接受步的同一模式、两端点与半步，拒绝步及同刻跳变不累计。
            if !energy_ids.is_empty() {
                let end = &step.trial.second_half.end;
                let h = (end.time - state.time) / 6.;
                let mut work = self.work.get();
                work.energy_steps += energy_ids.len();
                self.work.set(work);
                for (s, weight) in [(&state, h), (&step.trial.first_half.end, 4. * h), (end, h)] {
                    let amps = self.currents_at(segment, s, None, Some(&energy_ids))?;
                    let v = |node: &str| -> Result<f64> {
                        Ok(segment.point.plan.node(node)?.map_or(0., |j| s.x[j]))
                    };
                    for (key, total) in &mut joules {
                        let (id, p, n) = &self.energy.ports[key];
                        let current = amps
                            .get(id)
                            .ok_or_else(|| anyhow!("未找到能量表支路 {id}。"))?;
                        total.add(weight * self.terminal_power(v(p)? - v(n)?, *current));
                        ensure!(
                            total.total().is_finite(),
                            "支路 {id} 的累计能量超出数值范围。"
                        );
                    }
                }
            }
            state = step.trial.second_half.end;
            next = step.trial.suggested_step;
            totals.frames += 1;
            totals.retries += step.retries;
            if stop.is_some() && !step.roots.is_empty() {
                left = Some(self.left_limit(segment, &state)?);
                if let Some(watch) = &watch {
                    hits = watch.extract(&mut step.roots, &state, o.roots.time_tolerance);
                }
            }
            totals.roots += step.roots.len();
            if !step.roots.is_empty() {
                version += 1;
                let settled = segment.settle(
                    &self.net,
                    &state,
                    drives,
                    &step.roots,
                    o,
                    &mut self.topology,
                )?;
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
                if stop.is_some() {
                    break;
                }
            }
        }
        // No user-visible state or event count changes until all substeps and
        // the final observations succeeded. LU attempts remain in solver stats.
        self.stable = sample(
            &self.net,
            &pending.as_ref().unwrap_or(&self.active).point,
            &state,
        )?;
        if pending.is_some() || state.time != self.time() {
            self.feedback.get_mut().clear();
        }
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
        self.energy.joules = joules;
        self.last_roots = roots;
        self.suggested = next;
        self.version = version;
        hits.sort_by(|a, b| a.id.cmp(&b.id));
        let (left, left_currents) = left.unzip();
        Ok(AdvanceStop {
            time: self.time(),
            time_tolerance: o.roots.time_tolerance,
            hits,
            left,
            left_currents,
        })
    }
}
