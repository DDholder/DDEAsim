use super::{BridgeGate, LlcModel, LlcSample};
use crate::{
    CircuitPlan, Element, FactorKey, Indicator, Kind, LinearSolver, RootOptions, State,
    StepOptions, Stepper, Trial, clip_step, ideal_transformer, locate_step,
};
use BridgeGate::{High, Low, Off};
use anyhow::{Context, Result, ensure};

// All modes have the same unknowns. Only the switch-node *dynamic* row
// changes; in particular the algebraic right limit needs no state reset.
fn compile(m: &LlcModel, c: f64, gate: BridgeGate, clamped: bool) -> Result<CircuitPlan> {
    let mut net = vec![
        Element::new(Kind::L, "Lr", "sw", "a", m.lr),
        Element::new(Kind::C, "Cr", "a", "p", m.cr),
        Element::new(Kind::L, "Lm", "p", "0", m.lm),
        Element::new(Kind::R, "load", "s", "0", m.load),
        Element::new(Kind::C, "Csw", "sw", "0", c),
    ];
    net.extend(ideal_transformer("T", ("p", "0"), ("s", "0"), m.turns)?);
    if clamped {
        // Eliminate the ideal diode's reaction current: Csw * Vsw' = 0.
        // Release as soon as that reaction would reverse direction.
        net.push(Element::new(Kind::CCCS, "clamp", "0", "sw", 1.).current_control("Lr"));
    } else if gate != Off {
        net.push(Element::new(Kind::R, "channel", "sw", "0", m.ron));
        if gate == High {
            net.push(Element::new(
                Kind::Current,
                "supply",
                "0",
                "sw",
                m.bus / m.ron,
            ));
        }
    }
    CircuitPlan::new(net)
}

struct Segment {
    lower: f64,
    upper: f64,
    plans: [CircuitPlan; 4],
}

pub(super) struct Tank<'a> {
    model: &'a LlcModel,
    segments: Vec<Segment>,
    k: usize,
    rail: Option<BridgeGate>,
    state: State,
    sw: usize,
    primary: usize,
    cap: usize,
    im: usize,
    ir: usize,
    pub steps: usize,
    pub changes: usize,
    pub solver: LinearSolver,
}

impl<'a> Tank<'a> {
    pub fn new(m: &'a LlcModel, capacity: usize) -> Result<Self> {
        // Union of low-side knots and *reflected* high-side knots. The
        // affine offsets cancel in dQ/dt, not in the turn-on charge budget.
        let mut knots = vec![0., m.bus];
        knots.extend(m.low.points().iter().map(|p| p.0));
        knots.extend(m.high.points().iter().map(|p| m.bus - p.0));
        knots.retain(|v| (0. ..=m.bus).contains(v));
        knots.sort_by(f64::total_cmp);
        knots.dedup();
        let mut segments = vec![];
        for pair in knots.windows(2) {
            let (lower, upper) = (pair[0], pair[1]);
            let v = lower.midpoint(upper);
            ensure!(
                lower < v && v < upper,
                "LLC: unresolved Qoss interval {lower}..{upper}"
            );
            let c = m.low.capacitance(v)? + m.high.capacitance(m.bus - v)? + m.stray;
            segments.push(Segment {
                lower,
                upper,
                plans: [
                    compile(m, c, Off, false)?,
                    compile(m, c, High, false)?,
                    compile(m, c, Low, false)?,
                    compile(m, c, Off, true)?,
                ],
            });
        }
        let p = &segments[0].plans[0];
        Ok(Self {
            model: m,
            sw: p.node("sw")?.unwrap(),
            primary: p.node("p")?.unwrap(),
            cap: p.node("a")?.unwrap(),
            im: p.branch("Lm")?,
            ir: p.branch("Lr")?,
            state: State {
                time: 0.,
                x: vec![0.; p.rows().len()],
            },
            segments,
            k: 0,
            rail: Some(Low),
            steps: 0,
            changes: 0,
            solver: LinearSolver::new(capacity),
        })
    }
    pub fn time(&self) -> f64 {
        self.state.time
    }
    pub fn sw(&self) -> f64 {
        self.state.x[self.sw]
    }
    pub fn ir(&self) -> f64 {
        self.state.x[self.ir]
    }

    // Outward current at a rail (including a conducting channel). A gate
    // appointment may start or release a clamp without any time advancing.
    fn drive(&self, gate: BridgeGate, voltage: f64) -> f64 {
        match gate {
            Off => 0.,
            High => (self.model.bus - voltage) / self.model.ron,
            Low => -voltage / self.model.ron,
        }
    }

    fn switch(&mut self, gate: BridgeGate) {
        let v = self.sw();
        let net = self.drive(gate, v) - self.ir();
        self.rail = if v == 0. && net <= 0. {
            Some(Low)
        } else if v == self.model.bus && net >= 0. {
            Some(High)
        } else {
            None
        };
        // A scheduled edge exactly on a charge knot can reverse its crossing.
        let s = &self.segments[self.k];
        if v == s.lower && self.k > 0 && net < 0. {
            self.k -= 1;
            self.changes += 1;
        } else if v == s.upper && self.k + 1 < self.segments.len() && net > 0. {
            self.k += 1;
            self.changes += 1;
        }
    }

    fn indicators(&self, gate: BridgeGate) -> Vec<Indicator<'static>> {
        let (ir, sw) = (self.ir, self.sw);
        if let Some(rail) = self.rail {
            let sign = if rail == High { 1. } else { -1. };
            let drive = self.drive(gate, self.sw());
            return vec![Indicator::new("release", move |x| sign * (x.x[ir] - drive))];
        }
        let s = &self.segments[self.k];
        let (lo, hi) = (s.lower, s.upper);
        let mut items = vec![
            Indicator::new("down", move |x| lo - x.x[sw]),
            Indicator::new("up", move |x| x.x[sw] - hi),
        ];
        for i in &mut items {
            i.value_tolerance = 1e-7;
        }
        items
    }

    fn transition(&mut self, id: &str) {
        let s = &self.segments[self.k];
        match id {
            "release" => self.rail = None,
            "up" => {
                self.state.x[self.sw] = s.upper;
                if self.k + 1 == self.segments.len() {
                    self.rail = Some(High);
                } else {
                    self.k += 1;
                    self.changes += 1;
                }
            }
            "down" => {
                self.state.x[self.sw] = s.lower;
                if self.k == 0 {
                    self.rail = Some(Low);
                } else {
                    self.k -= 1;
                    self.changes += 1;
                }
            }
            _ => unreachable!(),
        }
    }

    pub fn advance(
        &mut self,
        gate: BridgeGate,
        stop: f64,
        limit: f64,
        emit: &mut impl FnMut(LlcSample),
        mut observe: impl FnMut(f64, f64, f64, f64, f64, Option<BridgeGate>),
    ) -> Result<()> {
        self.switch(gate);
        let mut items = self.indicators(gate);
        let mut step = limit;
        let options = StepOptions::default();
        while self.time() < stop {
            let t = self.time();
            let remaining = stop - t;
            // Avoid leaving a sub-minimum tail at a scheduled edge. Do not
            // move an accepted root forward to make it coincide with the edge.
            let bound = step.min(limit);
            let h = if bound < remaining && remaining - bound < options.min_step {
                remaining * 0.5
            } else {
                clip_step(t, bound, stop)?
            };
            let mode = match (self.rail, gate) {
                (Some(_), _) => 3,
                (_, Off) => 0,
                (_, High) => 1,
                (_, Low) => 2,
            };
            let plan = &self.segments[self.k].plans[mode];
            let key = FactorKey {
                mode: mode as u64,
                coefficients: self.k as u64,
                ..Default::default()
            };
            let mut stepper = Stepper::new(plan, &mut self.solver).with_key(key);
            let mut trial = stepper.trial(&self.state, h, options).with_context(|| {
                format!("LLC: t={t}, gate={gate:?}, segment={} mode={mode}", self.k)
            })?;
            let mut event = None;
            if items.iter().any(|item| suspect(&self.state, &trial, item)) {
                let located = locate_step(
                    &mut stepper,
                    &self.state,
                    trial.step,
                    &items,
                    options,
                    RootOptions {
                        time_tolerance: 1e-16,
                        subdivisions: 4,
                        ..Default::default()
                    },
                )
                .with_context(|| {
                    format!(
                        "LLC: locating crossing at t={t}, gate={gate:?}, segment={}",
                        self.k
                    )
                })?;
                trial = located.trial;
                event = located.roots.into_iter().next();
            }
            let dt = trial.step;
            step = trial.suggested_step;
            let mut end = trial.second_half.end;
            let rail = self.rail;
            if rail.is_some() {
                // The clamp row is exactly Vsw'=0. Preserve the rail bit for
                // the next mode decision even when C*V/C rounds by an ulp.
                end.x[self.sw] = self.sw();
            }
            ensure!(
                t < end.time && end.time <= stop,
                "LLC: invalid step at t={t}"
            );
            // Simpson weights use only the accepted trajectory. Never publish
            // quadrature from the discarded full step or a root search probe.
            for (x, w) in [(&self.state, 1.), (&trial.first_half.end, 4.), (&end, 1.)] {
                observe(
                    x.time,
                    dt * w / 6.,
                    x.x[self.sw],
                    x.x[self.primary],
                    x.x[self.ir],
                    self.rail,
                );
            }
            self.steps += 1;
            self.state = end;
            if let Some(id) = event {
                self.transition(&id);
                items = self.indicators(gate);
            }
            let s = &self.segments[self.k];
            ensure!(
                (s.lower..=s.upper).contains(&self.sw()),
                "LLC: missed charge crossing at t={}, sw={}, range={}..{}",
                self.time(),
                self.sw(),
                s.lower,
                s.upper
            );
            emit(LlcSample {
                time: self.time(),
                gate,
                clamp: rail,
                switch_voltage: self.sw(),
                primary_voltage: self.state.x[self.primary],
                capacitor_voltage: self.state.x[self.cap] - self.state.x[self.primary],
                resonant_current: self.ir(),
                magnetizing_current: self.state.x[self.im],
            });
        }
        Ok(())
    }
}

// The expensive natural-root search is only needed near a crossing or an
// interior maximum. Include both TR stages so same-sign endpoints alone never
// rule out a charge excursion or a brief release of a body diode.
fn suspect(start: &State, trial: &Trial, item: &Indicator<'_>) -> bool {
    let f = &item.value;
    let mut prev = f(start);
    let mut rising = false;
    for x in [
        &trial.first_half.stage,
        &trial.first_half.end,
        &trial.full.stage,
        &trial.second_half.stage,
        &trial.second_half.end,
    ] {
        let v = f(x);
        if (v >= 0. && prev < 0.) || (rising && v < prev) {
            return true;
        }
        rising = v > prev;
        prev = v;
    }
    false
}
