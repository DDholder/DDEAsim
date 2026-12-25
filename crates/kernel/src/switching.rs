//! Ordered fixed gate tables. Publish only settled, accepted frames.
use crate::{
    DeviceKind, FactorKey, Gates, Indicator, LinearSolver, LocatedStep, Mode, ModeOptions, Modes,
    Network, Observation, Resolved, RootOptions, SolverStats, State, StepOptions, Stepper, Storage,
    clip_step, locate_step, observe, positive, resolve, storage_at,
};
use anyhow::{Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GateEdge {
    pub tick: u64,
    pub id: String,
    pub drive: String,
    pub high: bool,
    pub priority: u32,
}
impl GateEdge {
    pub fn new(tick: u64, id: &str, drive: &str, high: bool) -> Self {
        Self {
            tick,
            id: id.into(),
            drive: drive.into(),
            high,
            priority: 0,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct SwitchOptions {
    pub tick_seconds: f64,
    pub max_step: f64,
    pub step: StepOptions,
    pub roots: RootOptions,
    pub modes: ModeOptions,
    pub cache_capacity: usize,
    pub max_steps: usize,
}
impl Default for SwitchOptions {
    fn default() -> Self {
        Self {
            tick_seconds: 1e-9,
            max_step: 1e-5,
            step: Default::default(),
            roots: Default::default(),
            modes: Default::default(),
            cache_capacity: 4,
            max_steps: 100000,
        }
    }
}
impl SwitchOptions {
    pub(crate) fn validate(self, net: &Network) -> Result<BTreeSet<String>> {
        ensure!(
            positive(self.tick_seconds) && positive(self.max_step) && self.max_steps != 0,
            "invalid switching options"
        );
        self.step.validate()?;
        self.roots.validate()?;
        let mut drives = BTreeSet::new();
        for d in &net.devices {
            if d.kind != DeviceKind::Diode {
                ensure!(!d.drive.is_empty(), "missing drive: {}", d.id);
                drives.insert(d.drive.clone());
            }
        }
        Ok(drives)
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    pub storage: Storage,
    pub voltages: BTreeMap<String, f64>,
    pub devices: BTreeMap<String, Observation>,
    pub modes: Modes,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub sequence: usize,
    pub time: f64,
    pub left: Option<Sample>,
    pub right: Sample,
    pub edges: Vec<GateEdge>,
    pub roots: Vec<String>,
    pub microsteps: Vec<Modes>,
    pub retries: usize,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunStats {
    pub frames: usize,
    pub edges: usize,
    pub roots: usize,
    pub retries: usize,
    pub solver: SolverStats,
}

pub(crate) fn sample(net: &Network, point: &Resolved, state: &State) -> Result<Sample> {
    let mut result = Sample {
        storage: storage_at(&point.plan, state)?,
        modes: point.modes.clone(),
        ..Default::default()
    };
    let mut node = |s: &str| -> Result<()> {
        if !s.is_empty()
            && let Some(j) = point.plan.node(s)?
        {
            result.voltages.insert(s.into(), state.x[j]);
        }
        Ok(())
    };
    for e in &net.linear {
        if e.kind == crate::Kind::Mutual {
            continue;
        }
        node(&e.p)?;
        node(&e.n)?;
        node(&e.control_p)?;
        node(&e.control_n)?;
    }
    for (d, &m) in net.devices.iter().zip(&point.modes) {
        node(&d.p)?;
        node(&d.n)?;
        result
            .devices
            .insert(d.id.clone(), observe(&point.plan, state, d, m)?);
    }
    Ok(result)
}
pub(crate) fn monitors(net: &Network, point: &Resolved, o: ModeOptions) -> Vec<Indicator<'static>> {
    let mut result = vec![];
    for (device, &m) in net.devices.iter().zip(&point.modes) {
        let monitor = match device.kind {
            DeviceKind::Igbt => m != Mode::Off,
            DeviceKind::Switch => false,
            DeviceKind::Diode | DeviceKind::Mosfet => m != Mode::Channel,
        };
        if !monitor {
            continue;
        }
        let plan = point.plan.clone();
        let d = device.clone();
        let mut item = Indicator::new(&device.id, move |s| {
            observe(&plan, s, &d, m).map_or(f64::NAN, |obs| obs.margin)
        });
        item.value_tolerance = o.tolerance(m).max(64. * f64::EPSILON);
        result.push(item);
    }
    result
}
pub(crate) fn root_seed(net: &Network, mut seed: Modes, roots: &[String]) -> Modes {
    for (d, m) in net.devices.iter().zip(&mut seed) {
        if roots.binary_search(&d.id).is_ok() {
            *m = m.toggle();
        }
    }
    seed
}
fn stages_clear(trial: &crate::Trial, indicators: &[Indicator<'_>]) -> bool {
    [&trial.full, &trial.first_half, &trial.second_half]
        .into_iter()
        .flat_map(|step| [&step.stage, &step.end])
        .all(|s| {
            indicators.iter().all(|item| {
                let margin = (item.value)(s);
                margin.is_finite() && margin < -item.value_tolerance
            })
        })
}

pub(crate) fn next_step(
    stepper: &mut Stepper<'_>,
    start: &State,
    suggested: f64,
    boundary: f64,
    indicators: &[Indicator<'_>],
    o: SwitchOptions,
    excludes: impl FnOnce(f64) -> bool,
) -> Result<LocatedStep> {
    let remaining = boundary - start.time;
    let mut limit = suggested.min(o.max_step);
    if limit < remaining && remaining - limit <= 4. * f64::EPSILON * boundary {
        limit = remaining;
    } else if limit < remaining
        && remaining - limit < o.step.min_step
        && remaining >= 2. * o.step.min_step
    {
        // 连续累加固定步长可能留下小于最小步长的尾差。提前均分最后两步，
        // 既不越过断点，也不放宽最小步长、根定位或误差控制。
        limit = remaining * 0.5;
    }
    let h = clip_step(start.time, limit, boundary)?;
    // 排除界只覆盖本次实际试步，长预约区间可能含很多独立子步。
    let safe = excludes(h);
    // 区间界针对连续解。若离散试算的任何阶段接近边界，从原起点完整寻根。
    let mut step = if safe
        && let Ok(fast) = locate_step(stepper, start, h, &[], o.step, o.roots)
        && stages_clear(&fast.trial, indicators)
    {
        fast
    } else {
        locate_step(stepper, start, h, indicators, o.step, o.roots)?
    };
    let endpoint = &mut step.trial.second_half.end;
    // Only round to an actual appointment, never to an earlier retry or root.
    if step.trial.step == h && limit >= remaining && endpoint.time == boundary.next_down() {
        endpoint.time = boundary;
    }
    for item in indicators {
        let margin = (item.value)(endpoint);
        ensure!(
            margin.is_finite() && margin <= item.value_tolerance,
            "unresolved crossing before commit: {} at t={}..{}, margin={}..{margin}, excluded={safe}",
            item.id,
            start.time,
            endpoint.time,
            (item.value)(start)
        );
    }
    Ok(step)
}

#[cfg(test)]
#[test]
fn internal_stage_can_override_exclusion() -> Result<()> {
    use crate::{CircuitPlan, Element, Kind};
    let plan = CircuitPlan::new(vec![Element::new(Kind::R, "R", "a", "0", 1.)])?;
    let mut solver = LinearSolver::default();
    let mut stepper = Stepper::new(&plan, &mut solver);
    let start = State {
        time: 0.,
        x: vec![0.],
    };
    let opts = SwitchOptions {
        max_step: 1.,
        ..Default::default()
    };
    // 两端都安全，但阶段点跨界。即使先验界误判，也要回退并选最早的根。
    let monitor = Indicator::new("pulse", |s| 0.0625 - (s.time - 0.5).powi(2));
    let step = next_step(&mut stepper, &start, 1., 3., &[monitor], opts, |h| {
        assert_eq!(h, 1.);
        true
    })?;
    assert_eq!(step.roots, ["pulse"]);
    assert!((step.trial.second_half.end.time - 0.25).abs() <= opts.roots.time_tolerance);
    Ok(())
}
fn prepare(net: &Network, edges: &mut Vec<GateEdge>, stop: u64, o: SwitchOptions) -> Result<()> {
    let drives = o.validate(net)?;
    let mut seen = BTreeMap::new();
    for e in edges.iter() {
        ensure!(
            e.tick <= stop && !e.id.is_empty() && drives.contains(&e.drive),
            "invalid gate edge: {} on {}",
            e.id,
            e.drive
        );
        if let Some(old) = seen.insert((e.tick, &e.id), e) {
            ensure!(old == e, "conflicting trigger: {}", e.id);
        }
    }
    edges.sort_by(|a, b| (a.tick, a.priority, &a.id).cmp(&(b.tick, b.priority, &b.id)));
    edges.dedup();
    let mut last = 0;
    for tick in edges.iter().map(|e| e.tick).chain([stop]) {
        let t = tick as f64 * o.tick_seconds;
        ensure!(
            t.is_finite() && (tick == last || t > last as f64 * o.tick_seconds),
            "gate ticks cannot be resolved in seconds"
        );
        last = tick;
    }
    Ok(())
}
pub fn run_switching(
    net: &Network,
    mut edges: Vec<GateEdge>,
    stop_tick: u64,
    mut sink: impl FnMut(&Frame),
    o: SwitchOptions,
) -> Result<RunStats> {
    prepare(net, &mut edges, stop_tick, o)?;
    let mut solver = LinearSolver::new(o.cache_capacity);
    let mut stats = RunStats::default();
    let mut gates = Gates::new();
    let mut version = 0;
    let seconds = |tick: u64| tick as f64 * o.tick_seconds;
    let mut edges = edges.into_iter().peekable();
    let mut initial = vec![];
    while let Some(edge) = edges.next_if(|e| e.tick == 0) {
        initial.push(edge);
    }
    for edge in &initial {
        gates.insert(edge.drive.clone(), edge.high);
    }
    let mut point = resolve(net, &net.initial, 0., &gates, vec![], o.modes)?;
    stats.frames = 1;
    stats.edges = initial.len();
    sink(&Frame {
        sequence: 1,
        edges: initial,
        right: sample(net, &point, &point.state)?,
        microsteps: std::mem::take(&mut point.trace),
        ..Default::default()
    });
    let mut suggested = o.max_step;
    while point.state.time < seconds(stop_tick) {
        ensure!(
            stats.frames <= o.max_steps,
            "switching step budget exhausted"
        );
        let tick = edges.peek().map_or(stop_tick, |e| e.tick);
        let boundary = seconds(tick);
        let mut stepper = Stepper::new(&point.plan, &mut solver).with_key(FactorKey {
            mode: version,
            ..Default::default()
        });
        let step = next_step(
            &mut stepper,
            &point.state,
            suggested,
            boundary,
            &monitors(net, &point, o.modes),
            o,
            |_| false,
        )?;
        point.state = step.trial.second_half.end;
        suggested = step.trial.suggested_step;
        let mut frame = Frame {
            sequence: stats.frames + 1,
            time: point.state.time,
            retries: step.retries,
            roots: step.roots,
            ..Default::default()
        };
        if frame.time == boundary {
            while let Some(edge) = edges.next_if(|e| e.tick == tick) {
                frame.edges.push(edge);
            }
        }
        if !frame.edges.is_empty() || !frame.roots.is_empty() {
            let left = sample(net, &point, &point.state)?;
            let mut seed = root_seed(net, point.modes.clone(), &frame.roots);
            // A simultaneous group must settle after every ordered edge. For a
            // natural root alone, perform one solve with unchanged drives.
            for i in 0..frame.edges.len().max(1) {
                if let Some(edge) = frame.edges.get(i) {
                    gates.insert(edge.drive.clone(), edge.high);
                }
                point = resolve(net, &left.storage, frame.time, &gates, seed, o.modes)?;
                seed = point.modes.clone();
                frame.microsteps.append(&mut point.trace);
                version += 1;
            }
            frame.left = Some(left);
        }
        frame.right = sample(net, &point, &point.state)?;
        stats.frames += 1;
        stats.roots += frame.roots.len();
        stats.edges += frame.edges.len();
        stats.retries += frame.retries;
        sink(&frame);
    }
    stats.solver = solver.stats();
    Ok(stats)
}
