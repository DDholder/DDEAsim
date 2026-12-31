//! TR-BDF2 与步长加倍误差控制。常系数电路在两阶段共享矩阵。
use crate::{
    CircuitPlan, FactorKey, LinearSolver, Method, Quantity, StageSolver, State, Storage,
    from_storage, positive,
    solver::{Lu, dot, finite},
};
use anyhow::{Result, ensure};

const GAMMA: f64 = 2. - std::f64::consts::SQRT_2;
const BETA: f64 = 1. / (GAMMA * (2. - GAMMA));
#[derive(Clone, Copy, Debug)]
pub struct StepOptions {
    pub rtol: f64,
    pub voltage_atol: f64,
    pub current_atol: f64,
    pub min_step: f64,
    pub max_retries: usize,
}
impl Default for StepOptions {
    fn default() -> Self {
        Self {
            rtol: 1e-5,
            voltage_atol: 1e-6,
            current_atol: 1e-6,
            min_step: 1e-15,
            max_retries: 12,
        }
    }
}
impl StepOptions {
    pub(crate) fn survey(min_step: f64) -> Self {
        Self {
            rtol: 0.,
            voltage_atol: f64::MAX,
            current_atol: f64::MAX,
            min_step,
            max_retries: 0,
        }
    }
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.rtol >= 0.
                && self.rtol.is_finite()
                && positive(self.voltage_atol)
                && positive(self.current_atol)
                && positive(self.min_step),
            "TR-BDF2: invalid tolerances or minimum step"
        );
        Ok(())
    }
}
#[derive(Debug, Clone)]
pub struct FixedStep {
    pub stage: State,
    pub end: State,
}
#[derive(Debug, Clone)]
pub struct Trial {
    pub full: FixedStep,
    pub first_half: FixedStep,
    pub second_half: FixedStep,
    pub error: f64,
    pub step: f64,
    pub suggested_step: f64,
    pub retries: usize,
}
pub struct Stepper<'a, S: StageSolver = LinearSolver> {
    plan: &'a CircuitPlan,
    solver: &'a mut S,
    key: FactorKey,
    pub(crate) probe_time: Option<std::time::Duration>,
}
impl Stepper<'_> {
    /// 寻根内点只取两个半步的终值。时变源保留整步的求值时刻、顺序和错误检查。
    pub(crate) fn probe_end(&mut self, start: &State, h: f64) -> Result<State> {
        if self.plan.elements().iter().any(|e| e.signal.is_some()) {
            return Ok(self
                .trial(start, h, StepOptions::survey(h))?
                .second_half
                .end);
        }
        self.validate(start, h)?;
        let (_, second) = self.half_steps(start, h, start.time + h).map_err(|e| {
            anyhow::anyhow!(
                "TR-BDF2 事件探测失败，起点为 {}，步长为 {h}，{e}",
                start.time
            )
        })?;
        Ok(second.end)
    }
}
impl<'a, S: StageSolver> Stepper<'a, S> {
    pub fn new(plan: &'a CircuitPlan, solver: &'a mut S) -> Self {
        Self {
            plan,
            solver,
            key: Default::default(),
            probe_time: None,
        }
    }
    pub fn with_key(mut self, key: FactorKey) -> Self {
        self.key = key;
        self
    }
    fn validate(&self, start: &State, h: f64) -> Result<()> {
        self.plan.check_state(start)?;
        ensure!(
            !start.x.is_empty() && h > 0. && (start.time + h).is_finite(),
            "TR-BDF2: invalid step or endpoint"
        );
        Ok(())
    }
    // Independent KCL/KVL gate in the original equations: a small h may mask
    // a large algebraic residual in E + gamma*h/2 G.
    fn check(&self, state: &State, b: &[f64], g: &crate::Matrix) -> Result<()> {
        let q = &self.plan.constraints().q;
        let rows = self.plan.static_rows().filter(|_| finite(&state.x));
        for i in 0..q.nr {
            let (mut residual, mut scale) = (0., 0.);
            if let Some(rows) = rows {
                for &j in rows.q.entries(i) {
                    residual += rows.g.dot(g, j, &state.x) - b[j];
                    let row = g.row(j);
                    scale += b[j].abs()
                        + rows
                            .g
                            .entries(j)
                            .iter()
                            .map(|&c| row[c].abs() * state.x[c].abs())
                            .sum::<f64>();
                }
            } else {
                for (j, &weight) in q.row(i).iter().enumerate() {
                    if weight != 0. {
                        residual += dot(g.row(j), &state.x) - b[j];
                        scale += b[j].abs()
                            + g.row(j)
                                .iter()
                                .zip(&state.x)
                                .map(|(a, x)| a.abs() * x.abs())
                                .sum::<f64>();
                    }
                }
            }
            let err = residual.abs() / (1. + scale);
            ensure!(
                scale.is_finite() && err <= 1e-11,
                "algebraic residual {err} at t={}, equation rows: {:?}",
                state.time,
                q.row(i)
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| **v != 0.)
                    .map(|(j, _)| format!("{j}:{}", self.plan.rows()[j].name))
                    .collect::<Vec<_>>()
            );
        }
        Ok(())
    }
    fn advance(&mut self, start: &State, h: f64, end: f64) -> Result<FixedStep> {
        let t = start.time + GAMMA * h;
        let ah = GAMMA / 2. * h;
        ensure!(
            start.time < t && t < end && ah > 0.,
            "TR-BDF2: step too small to resolve distinct stages"
        );
        let p = self.plan;
        let key = FactorKey {
            method: Method::TrBdf2,
            step: h,
            ..self.key
        };
        let b0 = p.rhs(start.time)?;
        let g0 = p.g_at(start.time)?;
        self.check(start, &b0, &g0)?;
        let gg = p.g_at(t)?;
        let matrix = p.e().add_scaled(&gg, ah);
        let bg = p.rhs(t)?;
        let tr: Vec<_> = if let Some(rows) = p.static_rows().filter(|_| finite(&start.x)) {
            (0..b0.len())
                .map(|i| {
                    rows.e.dot(p.e(), i, &start.x)
                        + ah * (b0[i] - rows.g.dot(&g0, i, &start.x) + bg[i])
                })
                .collect()
        } else {
            let mut tr = p.e().mv(&start.x);
            for (i, v) in tr.iter_mut().enumerate() {
                *v += ah * (b0[i] - dot(g0.row(i), &start.x) + bg[i]);
            }
            tr
        };
        let stage = State {
            time: t,
            x: self.solver.solve_stage(&matrix, &tr, key)?,
        };
        ensure!(
            stage.x.len() == tr.len(),
            "TR-BDF2: invalid stage dimension"
        );
        self.check(&stage, &bg, &gg)?;
        let b1 = p.rhs(end)?;
        let g1 = p.g_at(end)?;
        let matrix = if matches!(g1, std::borrow::Cow::Borrowed(_)) {
            matrix
        } else {
            p.e().add_scaled(&g1, ah)
        };
        let mix: Vec<_> = stage
            .x
            .iter()
            .zip(&start.x)
            .map(|(a, b)| a + (BETA - 1.) * (a - b))
            .collect();
        let mut bdf = if let Some(rows) = p.static_rows().filter(|_| finite(&mix)) {
            (0..mix.len()).map(|i| rows.e.dot(p.e(), i, &mix)).collect()
        } else {
            p.e().mv(&mix)
        };
        for (v, b) in bdf.iter_mut().zip(&b1) {
            *v += ah * b;
        }
        let end = State {
            time: end,
            x: self.solver.solve_stage(&matrix, &bdf, key)?,
        };
        ensure!(
            end.x.len() == bdf.len(),
            "TR-BDF2: invalid endpoint dimension"
        );
        self.check(&end, &b1, &g1)?;
        Ok(FixedStep { stage, end })
    }
    pub fn fixed(&mut self, start: &State, h: f64) -> Result<FixedStep> {
        self.validate(start, h)?;
        self.advance(start, h, start.time + h)
    }
    fn half_steps(&mut self, start: &State, h: f64, end: f64) -> Result<(FixedStep, FixedStep)> {
        // 第二个半步使用整步的绝对终点，避免两次浮点加法改变探测时刻。
        let first = self.advance(start, h / 2., start.time + h / 2.)?;
        let second = self.advance(&first.end, h / 2., end)?;
        Ok((first, second))
    }
    fn wrms(&self, start: &State, full: &State, half: &State, o: StepOptions) -> Result<f64> {
        let c = self.plan.constraints();
        if c.units.is_empty() {
            return Ok(0.);
        }
        let diff: Vec<_> = half.x.iter().zip(&full.x).map(|(x, y)| x - y).collect();
        let mut norm = 0f64;
        for (i, &unit) in c.units.iter().enumerate() {
            let row = c.storage.row(i);
            let atol = if unit == Quantity::Voltage {
                o.voltage_atol
            } else {
                o.current_atol
            };
            let scale = atol + o.rtol * dot(row, &start.x).abs().max(dot(row, &half.x).abs());
            let d = dot(row, &diff);
            ensure!(
                scale.is_finite() && d.is_finite(),
                "non-finite storage error or tolerance"
            );
            norm = norm.hypot((d / 3.) / scale);
        }
        Ok(norm / (c.units.len() as f64).sqrt())
    }
    pub fn trial(&mut self, start: &State, max_step: f64, o: StepOptions) -> Result<Trial> {
        self.validate(start, max_step)?;
        o.validate()?;
        let mut h = max_step;
        ensure!(
            h >= o.min_step,
            "TR-BDF2: below minimum step, start={}, h={h}",
            start.time
        );
        let mut retries = 0;
        loop {
            // Pin both paths to the same endpoint, including at appointments.
            let end = start.time + h;
            let mut attempt = || -> Result<_> {
                let full = self.advance(start, h, end)?;
                let (first_half, second_half) = self.half_steps(start, h, end)?;
                let error = self.wrms(start, &full.end, &second_half.end, o)?;
                Ok((full, first_half, second_half, error))
            };
            let (full, first_half, second_half, error) = attempt().map_err(|e| {
                anyhow::anyhow!(
                    "TR-BDF2: {e}, start={}, h={h}, retries={retries}",
                    start.time
                )
            })?;
            let factor = if error == 0. {
                5.
            } else {
                (0.9 / error.cbrt()).clamp(0.2, 5.)
            };
            if error <= 1. {
                return Ok(Trial {
                    full,
                    first_half,
                    second_half,
                    error,
                    step: h,
                    suggested_step: (h * factor).clamp(o.min_step, f64::MAX),
                    retries,
                });
            }
            ensure!(
                retries < o.max_retries,
                "TR-BDF2: retry limit, start={}, h={h}, retries={retries}, WRMS={error}",
                start.time
            );
            let next = h * factor;
            ensure!(
                next >= o.min_step && next < h,
                "TR-BDF2: retry below minimum step or cannot reduce step, start={}, h={h}, retries={retries}, WRMS={error}",
                start.time
            );
            h = next;
            retries += 1;
        }
    }
    /// Cubic Hermite prediction in physical storage coordinates only. Re-solve
    /// algebraic rows at the probe time instead of interpolating their values.
    pub fn interpolate(&self, left: &State, right: &State, time: f64) -> Result<State> {
        let p = self.plan;
        let h = right.time - left.time;
        p.check_state(left)?;
        p.check_state(right)?;
        ensure!(
            positive(h) && left.time <= time && time <= right.time,
            "events: invalid interpolation interval or state"
        );
        if left.time == time {
            return Ok(left.clone());
        }
        if right.time == time {
            return Ok(right.clone());
        }
        let c = p.constraints();
        let lu = Lu::full(p.e().clone());
        let slope = |x: &State| -> Result<Vec<f64>> {
            let mut b = p.rhs(x.time)?;
            let g = p.g_at(x.time)?;
            for (i, v) in b.iter_mut().enumerate() {
                *v -= dot(g.row(i), &x.x);
            }
            Ok(c.storage.mv(&lu.solve(&b)))
        };
        let (a, b) = (slope(left)?, slope(right)?);
        let u = (time - left.time) / h;
        let v = 1. - u;
        let mut values = Storage::new();
        for (i, id) in c.ids.iter().enumerate() {
            let row = c.storage.row(i);
            let y = v * v * (1. + 2. * u) * dot(row, &left.x)
                + u * u * (1. + 2. * v) * dot(row, &right.x)
                + h * u * v * (v * a[i] - u * b[i]);
            ensure!(y.is_finite(), "events: non-finite interpolated storage");
            values.insert(id.clone(), y);
        }
        from_storage(p, &values, time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Element, Kind};

    #[test]
    fn probe_matches_trial_endpoint_in_four_solves() -> Result<()> {
        let plan = CircuitPlan::new(vec![
            Element::new(Kind::R, "R", "a", "0", 1.),
            Element::new(Kind::C, "C", "a", "0", 1.),
        ])?;
        let start = State {
            time: 1.,
            x: vec![1.],
        };
        let h = 1.7 - start.time;
        assert_ne!(start.time + h / 2. + h / 2., start.time + h);
        let mut solver = LinearSolver::default();
        let probe = Stepper::new(&plan, &mut solver).probe_end(&start, h)?;
        assert_eq!(solver.stats().requests, 4);
        let trial = Stepper::new(&plan, &mut solver).trial(&start, h, StepOptions::survey(h))?;
        assert_eq!(solver.stats().requests, 4 + 6);
        assert_eq!(probe, trial.second_half.end);
        assert_eq!(probe.time, start.time + h);
        Ok(())
    }

    #[test]
    fn probe_rejects_invalid_state_and_algebraic_residual() -> Result<()> {
        let plan = CircuitPlan::new(vec![Element::new(Kind::R, "R", "a", "0", 1.)])?;
        let mut solver = LinearSolver::default();
        let mut stepper = Stepper::new(&plan, &mut solver);
        for x in [vec![], vec![f64::NAN], vec![1.]] {
            assert!(stepper.probe_end(&State { time: 0., x }, 1.).is_err());
        }
        Ok(())
    }

    #[test]
    fn probe_checks_time_dependent_source_at_full_stage() -> Result<()> {
        let source = Element::new(Kind::Current, "I", "0", "a", 0.)
            .with_signal(|t| if t == GAMMA { f64::NAN } else { 0. });
        let plan = CircuitPlan::new(vec![source, Element::new(Kind::C, "C", "a", "0", 1.)])?;
        let start = State {
            time: 0.,
            x: vec![0.],
        };
        let mut solver = LinearSolver::default();
        assert!(
            Stepper::new(&plan, &mut solver)
                .probe_end(&start, 1.)
                .is_err()
        );
        Ok(())
    }
}
