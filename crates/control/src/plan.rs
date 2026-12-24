use crate::{
    DiscretePi, Event, Output, PeriodicClock, PiConfig, PiResult, Result, TriggerHistory,
    compile_order,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub struct Trigger {
    pub id: String,
    pub tick_seconds: f64,
    pub clock: Option<PeriodicClock>,
}
#[derive(Debug, Clone)]
pub struct PiBlock {
    pub output: String,
    pub reference: String,
    pub measurement: String,
    pub config: PiConfig,
    pub initial_integral: f64,
}
#[derive(Debug, Clone)]
pub struct UnitDelay {
    pub output: String,
    pub input: String,
    pub initial: f64,
}

pub type Signals = BTreeMap<String, f64>;
#[derive(Debug, Clone, PartialEq)]
pub struct ControlFrame {
    pub event: Event,
    pub dt: f64,
    pub values: Signals,
    pub pi: BTreeMap<String, PiResult>,
}

pub struct ControlPlan {
    trigger: Trigger,
    inputs: Vec<String>,
    order: Vec<Output>,
    controllers: Vec<PiBlock>,
    initial_pi: Vec<DiscretePi>,
    delays: Vec<UnitDelay>,
}
impl ControlPlan {
    pub fn new(
        trigger: Trigger,
        inputs: Vec<String>,
        controllers: Vec<PiBlock>,
        delays: Vec<UnitDelay>,
    ) -> Result<Self> {
        if trigger.id.is_empty() || !trigger.tick_seconds.is_finite() || trigger.tick_seconds <= 0.
        {
            return Err("invalid control trigger or tick duration".into());
        }
        let source = |id: &String| Output {
            id: id.clone(),
            dependencies: vec![],
        };
        let mut outputs: Vec<_> = inputs.iter().map(source).collect();
        for pi in &controllers {
            let mut dependencies = vec![pi.reference.clone()];
            if pi.measurement != pi.reference {
                dependencies.push(pi.measurement.clone());
            }
            outputs.push(Output {
                id: pi.output.clone(),
                dependencies,
            });
        }
        // A delay outputs old state and has no instantaneous input dependency.
        outputs.extend(delays.iter().map(|delay| source(&delay.output)));
        let sorted = compile_order(&outputs)?;
        let ids: BTreeSet<_> = outputs.iter().map(|out| &out.id).collect();
        for delay in &delays {
            if !ids.contains(&delay.input) || !delay.initial.is_finite() {
                return Err(format!("invalid delay {} <- {}", delay.output, delay.input));
            }
        }
        let mut plan = Self {
            trigger,
            inputs,
            order: Vec::new(),
            controllers: Vec::new(),
            initial_pi: Vec::new(),
            delays: Vec::new(),
        };
        for index in sorted {
            plan.order.push(outputs[index].clone());
            let Some(i) = index.checked_sub(plan.inputs.len()) else {
                continue;
            };
            if let Some(pi) = controllers.get(i) {
                plan.initial_pi
                    .push(DiscretePi::new(pi.config, pi.initial_integral)?);
                plan.controllers.push(pi.clone());
            } else {
                plan.delays.push(delays[i - controllers.len()].clone());
            }
        }
        Ok(plan)
    }
    pub fn order(&self) -> &[Output] {
        &self.order
    }
    pub fn trigger(&self) -> &Trigger {
        &self.trigger
    }
    pub fn start(&self) -> ControlRun<'_> {
        ControlRun {
            plan: self,
            history: TriggerHistory::default(),
            pi: self.initial_pi.clone(),
            held: self.delays.iter().map(|d| d.initial).collect(),
        }
    }
}

pub struct ControlRun<'a> {
    plan: &'a ControlPlan,
    history: TriggerHistory,
    pi: Vec<DiscretePi>,
    held: Vec<f64>,
}
impl ControlRun<'_> {
    /// Commit event history, PI integrals and feedback delays only if all
    /// blocks succeed. A failed event can be retried with a corrected snapshot.
    pub fn accept(&mut self, event: Event, mut snapshot: Signals) -> Result<ControlFrame> {
        let trigger = &self.plan.trigger;
        let expected_tick = match trigger.clock {
            Some(clock) => clock.at(event.sequence)?,
            None => event.tick,
        };
        if event.id != trigger.id || event.tick != expected_tick {
            return Err(format!("unexpected control event for {}", trigger.id));
        }
        if snapshot.len() != self.plan.inputs.len() {
            return Err(format!("wrong input count for {}", trigger.id));
        }
        for id in &self.plan.inputs {
            if !snapshot.get(id).is_some_and(|x| x.is_finite()) {
                return Err(format!("missing or non-finite input: {id}"));
            }
        }
        let mut history = self.history.clone();
        let first_dt = trigger.clock.map_or(0, |c| c.period());
        let dt = history.accept(&event, first_dt)? as f64 * trigger.tick_seconds;
        if !dt.is_finite() {
            return Err("control interval overflows seconds".into());
        }
        for (delay, &value) in self.plan.delays.iter().zip(&self.held) {
            snapshot.insert(delay.output.clone(), value);
        }
        let mut pi = BTreeMap::new();
        let mut next_pi = self.pi.clone();
        for (block, state) in self.plan.controllers.iter().zip(&mut next_pi) {
            let result =
                state.step(snapshot[&block.reference], snapshot[&block.measurement], dt)?;
            snapshot.insert(block.output.clone(), result.duty);
            pi.insert(block.output.clone(), result);
        }
        for (delay, value) in self.plan.delays.iter().zip(&mut self.held) {
            *value = snapshot[&delay.input];
        }
        self.pi = next_pi;
        self.history = history;
        Ok(ControlFrame {
            event,
            dt,
            values: snapshot,
            pi,
        })
    }
}
