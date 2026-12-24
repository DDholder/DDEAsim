//! Instantaneous output equations at one trial stage. Nothing is committed here.

use crate::continuous::StateSpace;
use crate::graph::{Component, Output, analyze_graph};
use crate::{Result, Signals};
use std::collections::{BTreeMap, VecDeque};

/// One fully qualified instance.output. Use an affine constant for a held
/// input or the old state of an explicit delay, not a dependency on its input.
#[derive(Debug, Clone, PartialEq)]
pub struct Equation {
    output: Output,
    law: Law,
}

#[derive(Debug, Clone, PartialEq)]
enum Law {
    Affine { bias: f64, gains: Vec<f64> },
    Nonlinear,
    Isr,
}

impl Equation {
    /// `id = bias + Σ gain * source`. Each nonzero source must occur once.
    pub fn affine(id: &str, bias: f64, terms: &[(&str, f64)]) -> Self {
        let mut terms = terms.to_vec();
        terms.retain(|&(_, gain)| gain != 0.);
        // Fix the order of floating point additions, not just the SCC order.
        terms.sort_unstable_by_key(|&(name, _)| name);
        let (dependencies, gains) = terms
            .into_iter()
            .map(|(name, gain)| (name.to_owned(), gain))
            .unzip();
        Self {
            output: Output {
                id: id.into(),
                dependencies,
            },
            law: Law::Affine { bias, gains },
        }
    }

    /// Extract Cx and D at the trial state. After solving, evaluate the model
    /// with the actual input for dx; a zero D does not remove B from dx.
    pub fn from_state_space(
        id: &str,
        input: &str,
        model: &StateSpace,
        t: f64,
        x: &[f64],
    ) -> Result<Self> {
        let stage = model.stage(t, x, 0.).map_err(|e| format!("{id}: {e}"))?;
        Ok(Self::affine(id, stage.y, &[(input, stage.d)]))
    }

    /// Declare instantaneous nonlinear dependencies for loop diagnostics.
    pub fn nonlinear(id: &str, inputs: &[&str]) -> Self {
        Self::opaque(id, inputs, Law::Nonlinear)
    }

    /// Declare a side-effecting dependency for diagnostics; never calls an ISR.
    pub fn isr(id: &str, inputs: &[&str]) -> Self {
        Self::opaque(id, inputs, Law::Isr)
    }

    fn opaque(id: &str, inputs: &[&str], law: Law) -> Self {
        let mut dependencies: Vec<String> = inputs.iter().map(|s| (*s).into()).collect();
        dependencies.sort_unstable();
        Self {
            output: Output {
                id: id.into(),
                dependencies,
            },
            law,
        }
    }

    pub fn output(&self) -> &Output {
        &self.output
    }
}

fn path(outputs: &[Output], cycle: &[usize]) -> String {
    cycle
        .iter()
        .map(|&i| outputs[i].id.as_str())
        .collect::<Vec<_>>()
        .join(" -> ")
}

// A strongly connected group can have several cycles. If the graph's witness
// misses the rejected output, walk inputs backwards and report a real forward
// path through that output rather than printing the sorted SCC members.
fn rejected_path(outputs: &[Output], group: &Component, rejected: usize) -> String {
    if group.cycle.contains(&rejected) {
        return path(outputs, &group.cycle);
    }
    let ids: BTreeMap<_, _> = group.members.iter().map(|&i| (&outputs[i].id, i)).collect();
    let mut successor = BTreeMap::new();
    let mut queue = VecDeque::from([rejected]);
    while let Some(i) = queue.pop_front() {
        for dep in &outputs[i].dependencies {
            let Some(&j) = ids.get(dep) else { continue };
            if j == rejected {
                let mut cycle = vec![rejected, i];
                let mut current = i;
                while current != rejected {
                    current = successor[&current];
                    cycle.push(current);
                }
                return path(outputs, &cycle);
            }
            if let std::collections::btree_map::Entry::Vacant(slot) = successor.entry(j) {
                slot.insert(i);
                queue.push_back(j);
            }
        }
    }
    unreachable!("every member of a cyclic SCC lies on a cycle")
}

/// Solve the affine outputs of a single stage, in stable SCC order. Only a
/// cyclic SCC needs a dense system. Nonlinear and ISR declarations are for
/// diagnostics only; supply externally evaluated values as constants instead.
pub fn solve(equations: &[Equation]) -> Result<Signals> {
    let outputs: Vec<_> = equations.iter().map(|e| e.output.clone()).collect();
    let groups = analyze_graph(&outputs)?;
    // Diagnose forbidden loops even when an earlier input is itself opaque.
    for group in groups.iter().filter(|g| !g.cycle.is_empty()) {
        for &i in &group.members {
            let kind = match equations[i].law {
                Law::Affine { .. } => continue,
                Law::Nonlinear => "nonlinear",
                Law::Isr => "ISR",
            };
            return Err(format!(
                "unsupported {kind} feedthrough loop: {}",
                rejected_path(&outputs, group, i)
            ));
        }
    }
    let mut values = Signals::new();
    for group in groups {
        let n = group.members.len();
        let cyclic = !group.cycle.is_empty();
        let mut a = if cyclic {
            vec![vec![0.; n]; n]
        } else {
            Vec::new()
        };
        let mut rhs = Vec::with_capacity(n);
        for (row, &i) in group.members.iter().enumerate() {
            let out = &outputs[i];
            let Law::Affine { bias, gains } = &equations[i].law else {
                return Err(format!("{} requires an externally evaluated value", out.id));
            };
            if cyclic {
                a[row][row] = 1.;
            }
            let mut r = *bias;
            for (dep, gain) in out.dependencies.iter().zip(gains) {
                if let Some(&value) = values.get(dep) {
                    r = gain.mul_add(value, r);
                } else {
                    // analyze_graph validates references and sorts SCC members by ID.
                    let col = group
                        .members
                        .binary_search_by(|&j| outputs[j].id.cmp(dep))
                        .expect("unresolved dependency must be local");
                    a[row][col] -= gain;
                }
            }
            if !r.is_finite() {
                return Err(format!("non-finite feedthrough value: {}", out.id));
            }
            if cyclic {
                rhs.push(vec![r]);
            } else {
                values.insert(out.id.clone(), r);
            }
        }
        if cyclic {
            let result = solve_dense(a, rhs).map_err(|e| {
                format!("{e} in feedthrough loop: {}", path(&outputs, &group.cycle))
            })?;
            for (&i, row) in group.members.iter().zip(result) {
                values.insert(outputs[i].id.clone(), row[0]);
            }
        }
    }
    Ok(values)
}

/// Solve A X = B for small dense control models, with all RHS columns sharing
/// one elimination. Matrices are stored by row. An order-zero model is valid.
pub(crate) fn solve_dense(mut a: Vec<Vec<f64>>, mut rhs: Vec<Vec<f64>>) -> Result<Vec<Vec<f64>>> {
    let n = a.len();
    let m = rhs.first().map_or(0, Vec::len);
    if rhs.len() != n || a.iter().any(|r| r.len() != n) || rhs.iter().any(|r| r.len() != m) {
        return Err("invalid dense system dimensions".into());
    }
    if a.iter().chain(&rhs).flatten().any(|x| !x.is_finite()) {
        return Err("non-finite dense system input".into());
    }

    // Equilibrate both axes: changing signal units should not turn a small
    // but independent column into a numerically zero pivot. Solve for S x.
    let mut scales = vec![0_f64; n];
    for (row, b) in a.iter_mut().zip(&mut rhs) {
        let scale = row.iter().map(|v| v.abs()).fold(0., f64::max);
        if scale == 0. {
            return Err("singular linear system (zero row)".into());
        }
        for (v, s) in row.iter_mut().zip(&mut scales) {
            *v /= scale;
            *s = s.max(v.abs());
        }
        for v in b {
            *v /= scale;
        }
    }
    if scales.contains(&0.) {
        return Err("singular linear system (zero column)".into());
    }
    for row in &mut a {
        for (v, s) in row.iter_mut().zip(&scales) {
            *v /= s;
        }
    }

    fn subtract(row: &mut [f64], factor: f64, pivot: &[f64]) {
        for (v, p) in row.iter_mut().zip(pivot) {
            *v = (-factor).mul_add(*p, *v);
        }
    }
    for k in 0..n {
        let mut pivot = k;
        for i in k + 1..n {
            if a[i][k].abs() > a[pivot][k].abs() {
                pivot = i;
            }
        }
        if a[pivot][k].abs() <= f64::EPSILON * n as f64 {
            return Err(format!("singular linear system at pivot {k}"));
        }
        a.swap(k, pivot);
        rhs.swap(k, pivot);
        let (top, rest) = a.split_at_mut(k + 1);
        let (solved, tail) = rhs.split_at_mut(k + 1);
        for (row, b) in rest.iter_mut().zip(tail) {
            let factor = row[k] / top[k][k];
            subtract(&mut row[k + 1..], factor, &top[k][k + 1..]);
            subtract(b, factor, &solved[k]);
        }
    }
    for k in (0..n).rev() {
        let (head, solved) = rhs.split_at_mut(k + 1);
        for (gain, x) in a[k][k + 1..].iter().zip(solved) {
            subtract(&mut head[k], *gain, x);
        }
        for v in &mut head[k] {
            *v /= a[k][k];
        }
    }
    for (row, scale) in rhs.iter_mut().zip(scales) {
        for v in row {
            *v /= scale;
            if !v.is_finite() {
                return Err("non-finite linear solution".into());
            }
        }
    }
    Ok(rhs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() <= 1e-13 * expected.abs().max(1.),
            "{actual} != {expected}"
        );
    }

    #[test]
    fn trial_state_and_direct_gain_close_the_analytic_loop() -> Result<()> {
        let mut model = StateSpace {
            a: vec![vec![-2.]],
            b: vec![3.],
            c: vec![4.],
            d: 0.5,
        };
        let x = [0.25];
        let plant = Equation::from_state_space("plant.y", "reg.u", &model, 0., &x)?;
        let reg = Equation::affine("reg.u", 0., &[("plant.y", 0.2)]);
        assert_eq!(plant.output().dependencies, ["reg.u"]);
        let values = solve(&[reg.clone(), plant])?;
        close(values["plant.y"], 10. / 9.);
        close(values["reg.u"], 2. / 9.);
        let stage = model.stage(0., &x, values["reg.u"])?;
        close(stage.y, values["plant.y"]);
        close(stage.dx[0], 1. / 6.);

        // B still contributes after breaking the instantaneous edge with D = 0.
        model.d = -0.;
        let plant = Equation::from_state_space("plant.y", "reg.u", &model, 0., &x)?;
        assert!(plant.output().dependencies.is_empty());
        let values = solve(&[plant, reg])?;
        assert_eq!(values["plant.y"], 1.);
        close(model.stage(0., &x, values["reg.u"])?.dx[0], 0.1);
        assert!(
            Equation::from_state_space("plant.y", "reg.u", &model, 0., &[])
                .unwrap_err()
                .contains("plant.y")
        );
        Ok(())
    }

    #[test]
    fn cascaded_groups_are_stable_by_instance_and_output() -> Result<()> {
        let mut equations = [
            Equation::affine("top.b.z", 0., &[("top.b.y", 3.), ("top.a.z", -1.)]),
            Equation::affine("top.b.y", 1., &[("top.b.y", -1.), ("top.a.y", 2.)]),
            Equation::affine("top.a.y", 0., &[("top.a.z", 0.5), ("held.y", 1.)]),
            Equation::affine("top.a.z", 0., &[("top.a.y", -2.)]),
            Equation::affine("held.y", 4., &[("top.b.y", 0.)]),
        ];
        let values = solve(&equations)?;
        assert_eq!(values["top.a.y"], 2.);
        assert_eq!(values["top.a.z"], -4.);
        assert_eq!(values["top.b.y"], 2.5);
        assert_eq!(values["top.b.z"], 11.5);
        equations.reverse();
        assert_eq!(solve(&equations)?, values);
        assert!(solve(&[])?.is_empty());
        Ok(())
    }

    #[test]
    fn declaration_order_does_not_change_roundoff() -> Result<()> {
        let mut terms = [("a.y", 1e16), ("b.y", -1e16), ("c.y", 1.)];
        for _ in 0..3 {
            let values = solve(&[
                Equation::affine("a.y", 1., &[]),
                Equation::affine("b.y", 1., &[]),
                Equation::affine("c.y", 1., &[]),
                Equation::affine("d.y", 0., &terms),
            ])?;
            assert_eq!(values["d.y"], 1.);
            terms.rotate_left(1);
        }
        Ok(())
    }

    #[test]
    fn singular_inconsistent_and_underdetermined_loops_report_closed_paths() {
        for bias in [0., 1.] {
            let mut equations = [
                Equation::affine("a.y", bias, &[("b.y", 0.5)]),
                Equation::affine("b.y", 0., &[("c.y", 2.)]),
                Equation::affine("c.y", 0., &[("a.y", 1.)]),
            ];
            let error = solve(&equations).unwrap_err();
            assert!(
                error.contains("singular") && error.contains("a.y -> c.y -> b.y -> a.y"),
                "{error}"
            );
            equations.reverse();
            assert_eq!(solve(&equations).unwrap_err(), error);
        }
        let err = solve(&[Equation::affine("u.y", 1., &[("u.y", 1.)])]).unwrap_err();
        assert!(err.contains("singular") && err.contains("u.y -> u.y"));
    }

    #[test]
    fn forbidden_loop_diagnostic_passes_through_the_offender() {
        for (invalid, reason) in [
            (Equation::nonlinear("p.y", &["a.y"]), "nonlinear"),
            (Equation::isr("p.y", &["a.y"]), "ISR"),
        ] {
            let error =
                solve(&[invalid.clone(), Equation::affine("a.y", 0., &[("p.y", 1.)])]).unwrap_err();
            assert!(
                error.contains(reason) && error.contains("a.y -> p.y -> a.y"),
                "{error}"
            );
            // The first witness in this SCC is a.y -> a.y, not the forbidden loop.
            let mut equations = [
                invalid,
                Equation::affine("a.y", 0., &[("a.y", 0.5), ("b.y", 1.)]),
                Equation::affine("b.y", 0., &[("p.y", 1.)]),
            ];
            let error = solve(&equations).unwrap_err();
            assert!(
                error.contains(reason) && error.contains("p.y -> b.y -> a.y -> p.y"),
                "{error}"
            );
            equations.reverse();
            assert_eq!(solve(&equations).unwrap_err(), error);
        }
        let err = solve(&[Equation::isr("task.u", &[])]).unwrap_err();
        assert!(err.contains("task.u") && err.contains("externally"));
    }

    #[test]
    fn rejects_invalid_references_and_non_finite_arithmetic() {
        let source = Equation::affine("a.y", 2., &[]);
        for (e, reason) in [
            (source.clone(), "duplicate output"),
            (Equation::affine("b", 0., &[]), "invalid output"),
            (
                Equation::affine("b.y", 0., &[("x.y", 1.)]),
                "unknown dependency",
            ),
            (
                Equation::affine("b.y", 0., &[("a.y", 1.), ("a.y", -1.)]),
                "duplicate dependency",
            ),
            (Equation::affine("b.y", f64::NAN, &[]), "non-finite"),
            (
                Equation::affine("b.y", 0., &[("a.y", f64::MAX)]),
                "non-finite",
            ),
            (
                Equation::affine("b.y", 0., &[("b.y", f64::INFINITY)]),
                "non-finite",
            ),
        ] {
            let err = solve(&[source.clone(), e]).unwrap_err();
            assert!(err.contains(reason), "{err}");
        }
    }

    #[test]
    fn dense_pivoting_scales_and_solves_all_rhs_columns() -> Result<()> {
        assert!(solve_dense(vec![], vec![])?.is_empty());
        let x = solve_dense(
            vec![vec![0., 2.], vec![1., 3.]],
            vec![vec![4., -2.], vec![7., 0.]],
        )?;
        for (row, expected) in x.iter().zip([[1., 3.], [2., -1.]]) {
            close(row[0], expected[0]);
            close(row[1], expected[1]);
        }
        let values = solve(&[
            Equation::affine("a.y", 1., &[("b.y", 1e20)]),
            Equation::affine("b.y", 0., &[("a.y", 0.5e-20)]),
        ])?;
        close(values["a.y"], 2.);
        close(values["b.y"] * 1e20, 1.);
        Ok(())
    }

    #[test]
    fn dense_invalid_shape_rank_and_overflow_are_errors() {
        assert!(solve_dense(vec![vec![1.]], vec![]).is_err());
        assert!(solve_dense(vec![vec![]], vec![vec![1.]]).is_err());
        let a = vec![vec![1., 0.], vec![2., 0.]];
        assert!(solve_dense(a.clone(), vec![vec![0.], vec![]]).is_err());
        assert!(
            solve_dense(a, vec![vec![0.]; 2])
                .unwrap_err()
                .contains("singular")
        );
        assert!(
            solve_dense(vec![vec![f64::MIN_POSITIVE]], vec![vec![10.]])
                .unwrap_err()
                .contains("non-finite")
        );
    }
}
