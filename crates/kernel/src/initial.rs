//! Consistent initial values, including redundant capacitor and cutset constraints.
use crate::{
    CircuitPlan, LinearSolver, Matrix, State, Storage,
    solver::{Lu, dot, finite, norm},
};
use anyhow::{Result, bail, ensure};

fn labels(plan: &CircuitPlan) -> String {
    plan.rows()
        .iter()
        .map(|row| format!("{}[{}]", row.name, row.elements.join(" ")))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The last columns of an augmented system are derivatives, not necessarily
/// unique. Test the rank contributed by the physical state independently.
fn constrained(
    mut a: Matrix,
    mut b: Vec<f64>,
    n: usize,
    plan: &CircuitPlan,
) -> Result<Option<Vec<f64>>> {
    ensure!(n != 0, "empty circuit");
    ensure!(a.valid() && finite(&b), "non-finite initial equations");
    for i in 0..a.nr {
        let scale = norm(a.row(i));
        if scale > 0. {
            for j in 0..a.nc {
                a[(i, j)] /= scale;
            }
            b[i] /= scale;
        }
    }
    let mut scales = vec![1.; a.nc];
    for j in 0..a.nc {
        let scale = (0..a.nr).map(|i| a[(i, j)].abs()).fold(0., f64::max);
        if scale > 0. {
            scales[j] = scale;
            for i in 0..a.nr {
                a[(i, j)] /= scale;
            }
        }
    }
    let lu = Lu::full(a.clone());
    let mut y = lu.solve(&b);
    // 换流时很小的储能电流可能与安培级负载一起消元。绝对残差即使很小，
    // 经 nS 级关断电导折算也可能反转二极管电压判据。对唯一解的方阵，
    // 若按本行量级计算的相对残差失准，复用同一分解解一次修正方程。
    // 冗余约束及不定系统仍走原来的秩与一致性判断。
    if a.nr == a.nc && lu.rank == a.nc {
        let relative = |x: &[f64]| {
            b.iter()
                .enumerate()
                .map(|(i, rhs)| {
                    let row = a.row(i);
                    let scale =
                        rhs.abs() + row.iter().zip(x).map(|(u, v)| (u * v).abs()).sum::<f64>();
                    (dot(row, x) - rhs).abs() / scale.max(f64::MIN_POSITIVE)
                })
                .fold(0., f64::max)
        };
        let before = relative(&y);
        if before > 1e-11 {
            let residual: Vec<_> = b
                .iter()
                .zip(a.mv(&y))
                .map(|(rhs, value)| rhs - value)
                .collect();
            let candidate: Vec<_> = y
                .iter()
                .zip(lu.solve(&residual))
                .map(|(v, delta)| v + delta)
                .collect();
            if finite(&candidate) && relative(&candidate) < before {
                y = candidate;
            }
        }
    }
    for (i, rhs) in b.iter().enumerate() {
        let mag = rhs.abs()
            + a.row(i)
                .iter()
                .zip(&y)
                .map(|(u, v)| u.abs() * v.abs())
                .sum::<f64>();
        let err = (dot(a.row(i), &y) - rhs).abs() / (1. + mag);
        ensure!(
            mag.is_finite() && err.is_finite(),
            "non-finite initial residual"
        );
        ensure!(
            err <= 1e-11,
            "inconsistent initial constraints, scaled residual {err} at row {i}: {}",
            labels(plan)
        );
    }
    let derivative_rank = if a.nc == n {
        0
    } else {
        let mut d = Matrix::zeros(a.nr, a.nc - n);
        for i in 0..a.nr {
            for j in n..a.nc {
                d[(i, j - n)] = a[(i, j)];
            }
        }
        Lu::full(d).rank
    };
    if lu.rank < n + derivative_rank {
        return Ok(None);
    }
    let x: Vec<_> = (0..n).map(|i| y[i] / scales[i]).collect();
    ensure!(finite(&x), "non-finite initial state");
    Ok(Some(x))
}
pub fn operating_point(plan: &CircuitPlan, time: f64) -> Result<State> {
    let b = plan.rhs(time)?;
    let g = plan.g_at(time)?;
    match LinearSolver::new(0).solve(&g, &b, Default::default()) {
        Ok(r) => Ok(State { time, x: r.x }),
        Err(e) => {
            let n = b.len();
            ensure!(
                constrained(g.into_owned(), b, n, plan)?.is_some(),
                "floating or underdetermined initial state: {}",
                labels(plan)
            );
            Err(e)
        }
    }
}
pub fn from_storage(plan: &CircuitPlan, values: &Storage, time: f64) -> Result<State> {
    let c = plan.constraints();
    let b = plan.rhs(time)?;
    let (n, k, s) = (b.len(), c.q.nr, c.ids.len());
    let g = plan.g_at(time)?;
    let algebraic = c.q.mul(&g);
    let mut a = Matrix::zeros(k + s, n);
    a.insert(0, 0, &algebraic);
    a.insert(k, 0, &c.storage);
    let mut rhs = c.q.mv(&b);
    for id in &c.ids {
        let Some(&v) = values.get(id).filter(|v| v.is_finite()) else {
            bail!("missing or invalid initial value: {id}")
        };
        rhs.push(v);
    }
    if values.len() != s {
        for id in values.keys() {
            ensure!(c.ids.contains(id), "unexpected initial value: {id}");
        }
    }
    if let Some(x) = constrained(a, rhs, n, plan)? {
        return Ok(State { time, x });
    }
    // Differentiate QGx=Qb only for constant excitation. Keep the original
    // differential equations as well as all specified storage constraints.
    for el in plan.elements() {
        ensure!(
            el.signal.is_none(),
            "时刻 {time} s，支路 {} 需要连续激励的导数，请检查理想源回路和储能初值约束。",
            el.id
        );
    }
    let mut ext = Matrix::zeros(n + k + s, 2 * n);
    ext.insert(0, 0, &g);
    ext.insert(0, n, plan.e());
    ext.insert(n, n, &algebraic);
    ext.insert(n + k, 0, &c.storage);
    let mut target = b;
    target.resize(n + k, 0.);
    target.extend(c.ids.iter().map(|id| values[id]));
    let Some(x) = constrained(ext, target, n, plan)? else {
        bail!(
            "floating or underdetermined initial state (check source loops and cutsets): {}",
            labels(plan)
        )
    };
    Ok(State { time, x })
}
pub fn storage_at(plan: &CircuitPlan, state: &State) -> Result<Storage> {
    plan.check_state(state)?;
    let c = plan.constraints();
    let y = c.storage.mv(&state.x);
    ensure!(finite(&y), "non-finite storage");
    Ok(c.ids.iter().cloned().zip(y).collect())
}
fn validate(plan: &CircuitPlan, state: &State) -> Result<()> {
    let expected = from_storage(plan, &storage_at(plan, state)?, state.time)?;
    for (i, (x, y)) in state.x.iter().zip(expected.x).enumerate() {
        ensure!(
            (x - y).abs() <= 1e-10 * (1. + y.abs()),
            "inconsistent snapshot: {:?}",
            plan.rows()[i]
        );
    }
    Ok(())
}
/// In-process checkpoint. Recompilation invalidates the plan identity.
#[derive(Clone)]
pub struct Snapshot {
    plan: CircuitPlan,
    state: State,
}
impl Snapshot {
    pub fn new(plan: &CircuitPlan, state: State) -> Result<Self> {
        validate(plan, &state)?;
        Ok(Self {
            plan: plan.clone(),
            state,
        })
    }
    pub fn restore(&self, plan: &CircuitPlan) -> Result<State> {
        ensure!(self.plan.same(plan), "snapshot plan mismatch");
        validate(plan, &self.state)?;
        Ok(self.state.clone())
    }
}
