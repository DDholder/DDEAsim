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
/// Incremental simulation starting with all drives low. Failed operations
/// preserve the stable point and event counts, but solver work is counted.
pub struct Transient {
    net: Network,
    options: SwitchOptions,
    solver: LinearSolver,
    gates: Gates,
    active: Segment,
    version: u64,
    suggested: f64,
    stats: RunStats,
    stable: Sample,
}
impl Transient {
    pub fn new(net: Network, options: SwitchOptions) -> Result<Self> {
        let gates = options
            .validate(&net)?
            .into_iter()
            .map(|s| (s, false))
            .collect();
        let active = Segment::new(&net, &net.initial, 0., &gates, vec![], options)?;
        let stable = sample(&net, &active.point, &active.point.state)?;
        Ok(Self {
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
    pub fn set_resistance(&mut self, id: &str, ohms: f64) -> Result<()> {
        self.set_resistances([(id, ohms)])
    }
    /// 同一时刻的多支路调阻只重建一次网络，避免短暂求解不存在的中间工况。
    pub fn set_resistances<'a>(
        &mut self,
        changes: impl IntoIterator<Item = (&'a str, f64)>,
    ) -> Result<()> {
        let mut net = self.net.clone();
        let mut changed = false;
        for (id, ohms) in changes {
            ensure!(
                positive(ohms) && ohms.recip().is_finite(),
                "{id}：阻值无效。"
            );
            let e = net
                .linear
                .iter_mut()
                .find(|e| e.kind == Kind::R && e.id == id)
                .ok_or_else(|| anyhow!("找不到电阻：{id}"))?;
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
            state = step.trial.second_half.end;
            next = step.trial.suggested_step;
            totals.frames += 1;
            totals.retries += step.retries;
            totals.roots += step.roots.len();
            if !step.roots.is_empty() {
                version += 1;
                let settled = segment.settle(&self.net, &state, drives, &step.roots, o)?;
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
        self.suggested = next;
        self.version = version;
        Ok(())
    }
}
