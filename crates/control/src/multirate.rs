//! Periodic scalar tasks. A step commits one physical tick, not one callback.
use crate::{Event, PeriodicClock, Result, Signals, Tick};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Read-only clock preview shared by the CLI and editor. No model callbacks.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub window_s: f64,
    pub rates: Vec<Rate>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rate {
    pub id: String,
    pub period_s: f64,
    #[serde(default)]
    pub phase_s: f64,
}

#[derive(Debug, Serialize)]
pub struct Triggers {
    pub id: String,
    pub period_s: f64,
    pub ticks_ps: Vec<Tick>,
}

fn picoseconds(time: f64) -> Result<Tick> {
    let ps = time * 1e12;
    if !(0.0..=9_007_199_254_740_991.).contains(&ps)
        || (ps - ps.round()).abs() > 4. * f64::EPSILON * ps
    {
        return Err(format!(
            "expected a nonnegative integer number of picoseconds: {time} s"
        ));
    }
    Ok(ps.round() as Tick)
}

impl Schedule {
    /// Record actual trigger instants on [0, window), not a rounded rate ratio.
    pub fn preview(&self) -> Result<Vec<Triggers>> {
        let end = picoseconds(self.window_s)?;
        if end == 0 || self.rates.len() > 64 {
            return Err("expected positive window and at most 64 clocks".into());
        }
        let mut triggers = Vec::new();
        let mut tasks = Vec::new();
        let mut remaining = 8192;
        for rate in &self.rates {
            let period = picoseconds(rate.period_s)?;
            let phase = picoseconds(rate.phase_s)?;
            let clock = PeriodicClock::new(period, phase)?;
            let count = end.saturating_sub(phase).div_ceil(period);
            if count > remaining {
                return Err("clock preview exceeds 8192 events".into());
            }
            remaining -= count;
            tasks.push(Task {
                id: rate.id.clone(),
                clock,
                microstep: 0,
                priority: triggers.len() as u32,
                inputs: BTreeMap::new(),
                output: rate.id.clone(),
                initial: 0.,
                state: (),
            });
            triggers.push(Triggers {
                id: rate.id.clone(),
                period_s: rate.period_s,
                ticks_ps: Vec::with_capacity(count as usize),
            });
        }
        if !tasks.is_empty() {
            let plan = RatePlan::new(tasks)?;
            let mut run = plan.start();
            while run.next_tick().is_some_and(|tick| tick < end) {
                for frame in run.step(|_, _, _| Ok(0.))? {
                    triggers[frame.event.priority as usize]
                        .ticks_ps
                        .push(frame.event.tick);
                }
            }
        }
        Ok(triggers)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    None,
    /// Average all new samples through the selected phase (the first window
    /// starts at source sequence zero and may be shorter than the rate ratio).
    Boxcar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    /// Equal or slower producer; read its last published value.
    Hold,
    /// Faster producer; the reader period must be an integer multiple of the
    /// producer period. Publish when source sequence % rate ratio == phase.
    /// Until then, hold the last selection, or the producer's initial value.
    Decimate { phase: Tick, filter: Filter },
}

/// One writer per signal. Inputs are keyed by the producing signal's name.
/// `state` must clone independently; keep all mutable algorithm state here.
#[derive(Debug, Clone)]
pub struct Task<S> {
    pub id: String,
    pub clock: PeriodicClock,
    pub microstep: u32,
    pub priority: u32,
    pub inputs: BTreeMap<String, Transfer>,
    pub output: String,
    pub initial: f64,
    pub state: S,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RateFrame {
    pub event: Event,
    pub inputs: Signals,
    pub output: f64,
}

// Each reader has its own selection phase, partial window and held value.
#[derive(Debug, Clone, Copy)]
struct Wire {
    source: usize,
    ratio: Tick,
    phase: Tick,
    filter: Filter,
    held: f64,
    sum: f64,
    count: Tick,
}

impl Wire {
    fn publish(&mut self, sequence: u64, value: f64) -> Result<()> {
        if self.filter == Filter::Boxcar {
            self.sum += value;
            self.count += 1;
            if !self.sum.is_finite() {
                return Err("non-finite boxcar sum".into());
            }
        }
        if sequence % self.ratio == self.phase {
            self.held = match self.filter {
                Filter::None => value,
                Filter::Boxcar => self.sum / self.count as f64,
            };
            self.sum = 0.;
            self.count = 0;
        }
        Ok(())
    }
}

/// Immutable topology. Compiling rejects multiple writers even if their
/// microsteps differ: publication order is not a conflict resolution policy.
#[derive(Debug)]
pub struct RatePlan<S> {
    tasks: Vec<Task<S>>,
    incoming: Vec<Vec<usize>>,
    outgoing: Vec<Vec<usize>>,
    wires: Vec<Wire>,
}

impl<S: Clone> RatePlan<S> {
    pub fn new(mut tasks: Vec<Task<S>>) -> Result<Self> {
        if tasks.is_empty() {
            return Err("empty rate plan".into());
        }
        // For a given tick each task fires at most once. This is Event order.
        tasks.sort_by(|a, b| {
            (a.microstep, a.priority, &a.id).cmp(&(b.microstep, b.priority, &b.id))
        });
        let mut ids = BTreeSet::new();
        let mut writers = BTreeMap::new();
        for (i, task) in tasks.iter().enumerate() {
            if task.id.trim().is_empty() || !ids.insert(&task.id) {
                return Err(format!("empty or duplicate task ID: {}", task.id));
            }
            if task.output.trim().is_empty() || !task.initial.is_finite() {
                return Err(format!("{}: invalid output or initial value", task.id));
            }
            if let Some(other) = writers.insert(&task.output, i) {
                return Err(format!(
                    "multiple writers to {}: {}, {}",
                    task.output, tasks[other].id, task.id
                ));
            }
        }
        let mut incoming = vec![vec![]; tasks.len()];
        let mut outgoing = vec![vec![]; tasks.len()];
        let mut wires = vec![];
        for (reader, task) in tasks.iter().enumerate() {
            let period = task.clock.period();
            for (name, &transfer) in &task.inputs {
                let &source = writers
                    .get(name)
                    .ok_or_else(|| format!("{}: unknown input {name}", task.id))?;
                let src_period = tasks[source].clock.period();
                let (ratio, phase, filter) = match transfer {
                    Transfer::Hold if src_period >= period => (1, 0, Filter::None),
                    Transfer::Decimate { phase, filter }
                        if src_period < period
                            && period.is_multiple_of(src_period)
                            && phase < period / src_period =>
                    {
                        (period / src_period, phase, filter)
                    }
                    _ => {
                        return Err(format!(
                            "{name} -> {}: invalid {transfer:?} for periods {src_period} -> {period}",
                            task.id
                        ));
                    }
                };
                incoming[reader].push(wires.len());
                outgoing[source].push(wires.len());
                wires.push(Wire {
                    source,
                    ratio,
                    phase,
                    filter,
                    held: tasks[source].initial,
                    sum: 0.,
                    count: 0,
                });
            }
        }
        Ok(Self {
            tasks,
            incoming,
            outgoing,
            wires,
        })
    }

    pub fn start(&self) -> RateRun<'_, S> {
        RateRun {
            plan: self,
            states: self.tasks.iter().map(|t| t.state.clone()).collect(),
            next: self
                .tasks
                .iter()
                .map(|t| t.clock.at(0).ok().map(|tick| (tick, 0)))
                .collect(),
            wires: self.wires.clone(),
        }
    }
}

/// Independent scheduler and algorithm state. Cloning checkpoints a run.
#[derive(Clone)]
pub struct RateRun<'a, S> {
    plan: &'a RatePlan<S>,
    states: Vec<S>,
    next: Vec<Option<(Tick, u64)>>,
    wires: Vec<Wire>,
}

impl<S: Clone> RateRun<'_, S> {
    /// None once no future event fits in the tick domain.
    pub fn next_tick(&self) -> Option<Tick> {
        self.next.iter().flatten().map(|&(tick, _)| tick).min()
    }

    /// Call only after the runtime accepts `next_tick()`. A callback may read
    /// external measurements but must not produce external side effects: only
    /// its owned state, outputs, filter windows and clocks can be rolled back.
    pub fn step(
        &mut self,
        evaluate: impl Fn(&Event, &Signals, &mut S) -> Result<f64>,
    ) -> Result<Vec<RateFrame>> {
        let tick = self.next_tick().ok_or("no representable periodic tick")?;
        let plan = self.plan;
        let due: Vec<_> = self
            .next
            .iter()
            .enumerate()
            .filter_map(|(i, next)| {
                next.filter(|&(t, _)| t == tick)
                    .map(|(_, sequence)| (i, sequence))
            })
            .collect();
        let mut wires = self.wires.clone();
        let mut states = Vec::with_capacity(due.len());
        let mut frames = Vec::with_capacity(due.len());
        for group in
            due.chunk_by(|&(a, _), &(b, _)| plan.tasks[a].microstep == plan.tasks[b].microstep)
        {
            let start = frames.len();
            for &(i, sequence) in group {
                let task = &plan.tasks[i];
                let event = Event {
                    tick,
                    microstep: task.microstep,
                    priority: task.priority,
                    id: task.id.clone(),
                    sequence,
                };
                let inputs = plan.incoming[i]
                    .iter()
                    .map(|&index| {
                        let wire = &wires[index];
                        (plan.tasks[wire.source].output.clone(), wire.held)
                    })
                    .collect();
                let mut state = self.states[i].clone();
                let output = evaluate(&event, &inputs, &mut state)
                    .map_err(|e| format!("{} at tick {tick}: {e}", task.id))?;
                if !output.is_finite() {
                    return Err(format!("{} at tick {tick}: non-finite output", task.id));
                }
                states.push(state);
                frames.push(RateFrame {
                    event,
                    inputs,
                    output,
                });
            }
            // Only later microsteps see the batch. Nothing is committed yet.
            for (&(i, sequence), frame) in group.iter().zip(&frames[start..]) {
                for &index in &plan.outgoing[i] {
                    wires[index]
                        .publish(sequence, frame.output)
                        .map_err(|e| format!("{} at tick {tick}: {e}", frame.event.id))?;
                }
            }
        }
        self.wires = wires;
        for ((i, sequence), state) in due.into_iter().zip(states) {
            self.states[i] = state;
            self.next[i] = tick
                .checked_add(plan.tasks[i].clock.period())
                .zip(sequence.checked_add(1));
        }
        Ok(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, period: Tick) -> Task<u64> {
        Task {
            id: id.into(),
            clock: PeriodicClock::new(period, 0).unwrap(),
            microstep: 0,
            priority: 0,
            inputs: BTreeMap::new(),
            output: format!("{id}.out"),
            initial: -1.,
            state: 0,
        }
    }

    fn count(_: &Event, _: &Signals, state: &mut u64) -> Result<f64> {
        *state += 1;
        Ok(*state as f64)
    }

    fn v07(inner_step: u32, reverse: bool) -> Vec<RateFrame> {
        // One tick = 1 µs. Higher priority makes the outer callback run first
        // but does not give its write early visibility in the same microstep.
        let mut inner = task("inner", 10);
        inner.priority = 1;
        inner.microstep = inner_step;
        inner.inputs.insert("outer.out".into(), Transfer::Hold);
        let mut outer = task("outer", 200);
        outer.inputs.insert(
            "inner.out".into(),
            Transfer::Decimate {
                phase: 19,
                filter: Filter::None,
            },
        );
        let mut tasks = vec![inner, outer];
        if reverse {
            tasks.reverse();
        }
        let plan = RatePlan::new(tasks).unwrap();
        let mut run = plan.start();
        let mut frames = vec![];
        while run.next_tick().is_some_and(|tick| tick < 1000) {
            frames.extend(run.step(count).unwrap());
        }
        assert_eq!(run.next_tick(), Some(1000));
        frames
    }

    #[test]
    fn v07_counts_snapshot_visibility_and_reversed_order() {
        for step in [0, 1] {
            let frames = v07(step, false);
            assert_eq!(frames, v07(step, true));
            assert!(frames.windows(2).all(|w| w[0].event < w[1].event));
            let (inner, outer): (Vec<_>, Vec<_>) =
                frames.iter().partition(|f| f.event.id == "inner");
            assert_eq!((inner.len(), outer.len()), (100, 5));
            assert_eq!((inner[20].event.tick, outer[1].event.tick), (200, 200));
            assert_eq!(outer[0].inputs["inner.out"], -1.);
            assert_eq!(outer[1].inputs["inner.out"], 20.);
            assert_eq!(
                inner[20].inputs["outer.out"],
                if step == 0 { 1. } else { 2. }
            );
            assert_eq!(inner[21].event.tick, 210);
            assert_eq!(inner[21].inputs["outer.out"], 2.);
        }
    }

    #[test]
    fn reversing_execution_priority_does_not_change_snapshot_feedback() {
        for first in ["a", "b"] {
            let mut a = task("a", 1);
            let mut b = task("b", 1);
            a.initial = 1.;
            b.initial = 2.;
            a.inputs.insert("b.out".into(), Transfer::Hold);
            b.inputs.insert("a.out".into(), Transfer::Hold);
            a.priority = u32::from(first != "a");
            b.priority = u32::from(first != "b");
            let plan = RatePlan::new(vec![a, b]).unwrap();
            let mut run = plan.start();
            for expected_a in [2., 1., 2.] {
                let frames = run
                    .step(|_, inputs, _| Ok(*inputs.values().next().unwrap()))
                    .unwrap();
                assert_eq!(frames[0].event.id, first);
                for frame in frames {
                    assert_eq!(
                        frame.output,
                        if frame.event.id == "a" {
                            expected_a
                        } else {
                            3. - expected_a
                        }
                    );
                }
            }
        }
    }

    fn reader(id: &str, phase: Tick, filter: Filter) -> Task<u64> {
        let mut reader = task(id, 12);
        reader.clock = PeriodicClock::new(12, 2).unwrap();
        reader.microstep = 1;
        reader
            .inputs
            .insert("fast.out".into(), Transfer::Decimate { phase, filter });
        reader
    }

    #[test]
    fn independent_phases_and_boxcar_follow_source_sequence_not_tick() {
        let mut fast = task("fast", 3);
        fast.clock = PeriodicClock::new(3, 2).unwrap();
        let plan = RatePlan::new(vec![
            fast,
            reader("a", 1, Filter::None),
            reader("b", 1, Filter::Boxcar),
            reader("c", 3, Filter::None),
        ])
        .unwrap();
        let mut run = plan.start();
        let mut samples = vec![];
        while run.next_tick().unwrap() <= 26 {
            for frame in run.step(count).unwrap() {
                if frame.event.microstep == 1 {
                    samples.push(frame.inputs["fast.out"]);
                }
            }
        }
        assert_eq!(samples, [-1., -1., -1., 2., 1.5, 4., 6., 4.5, 8.]);
    }

    #[test]
    fn failed_late_microstep_rolls_back_clocks_both_states_and_partial_window() {
        let mut slow = reader("slow", 2, Filter::Boxcar);
        slow.clock = PeriodicClock::new(3, 2).unwrap();
        let plan = RatePlan::new(vec![task("fast", 1), slow]).unwrap();
        let mut run = plan.start();
        let mut baseline = plan.start();
        for _ in 0..2 {
            run.step(count).unwrap();
        }
        assert_eq!(baseline.next_tick(), Some(0));
        for _ in 0..2 {
            baseline.step(count).unwrap();
        }
        for failure in [Err("controller failed".into()), Ok(f64::NAN)] {
            let error = run
                .step(|event, inputs, state| {
                    let output = count(event, inputs, state)?;
                    if event.id == "slow" {
                        assert_eq!(inputs["fast.out"], 2.);
                        failure.clone()
                    } else {
                        Ok(output)
                    }
                })
                .unwrap_err();
            assert!(error.contains("slow at tick 2"));
            assert_eq!(run.next_tick(), Some(2));
        }
        for _ in 0..7 {
            assert_eq!(run.step(count).unwrap(), baseline.step(count).unwrap());
        }
    }

    #[test]
    fn filter_error_does_not_consume_a_sample() {
        let plan = RatePlan::new(vec![task("fast", 3), reader("slow", 1, Filter::Boxcar)]).unwrap();
        let mut run = plan.start();
        run.step(|_, _, _| Ok(f64::MAX)).unwrap();
        run.step(count).unwrap(); // reader at tick 2, before the first selection
        let error = run.step(|_, _, _| Ok(f64::MAX)).unwrap_err();
        assert!(error.contains("non-finite boxcar sum"));
        assert_eq!(run.next_tick(), Some(3));
        run.step(|_, _, _| Ok(-f64::MAX)).unwrap();
        while run.next_tick().unwrap() < 14 {
            run.step(count).unwrap();
        }
        assert_eq!(run.step(count).unwrap()[0].inputs["fast.out"], 0.);
    }

    #[test]
    fn rejects_conflicting_writers_and_invalid_transfers_at_compile_time() {
        let fast = task("fast", 3);
        let mut other = task("other", 12);
        other.microstep = 1;
        other.output = fast.output.clone();
        let error = RatePlan::new(vec![fast.clone(), other]).unwrap_err();
        assert!(error.contains("multiple writers to fast.out"));
        assert!(RatePlan::new(vec![fast.clone(), fast.clone()]).is_err());
        assert!(RatePlan::new(vec![reader("slow", 0, Filter::None)]).is_err());
        assert!(RatePlan::new(vec![fast.clone(), reader("slow", 4, Filter::None)]).is_err());
        let mut slow = reader("slow", 0, Filter::None);
        for period in [1, 3, 10] {
            slow.clock = PeriodicClock::new(period, 0).unwrap();
            assert!(RatePlan::new(vec![fast.clone(), slow.clone()]).is_err());
        }
        slow.inputs.insert("fast.out".into(), Transfer::Hold);
        assert!(RatePlan::new(vec![fast, slow]).is_err());
        let mut invalid = task("invalid", 1);
        invalid.initial = f64::INFINITY;
        assert!(RatePlan::new(vec![invalid]).is_err());
    }

    #[test]
    fn final_representable_tick_does_not_wrap() {
        let mut last = task("last", 1);
        last.clock = PeriodicClock::new(1, Tick::MAX).unwrap();
        let plan = RatePlan::new(vec![last]).unwrap();
        let mut run = plan.start();
        assert_eq!(run.step(count).unwrap()[0].event.tick, Tick::MAX);
        assert_eq!(run.next_tick(), None);
        assert!(run.step(count).is_err());
    }
}
