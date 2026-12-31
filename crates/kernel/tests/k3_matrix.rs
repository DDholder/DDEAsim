//! 用逐行消元、逐列求逆的标量参考核对 K3。只通过公开接口调用被测求解器。
use anyhow::Result;
use ddea_kernel::{FactorKey, LinearSolver, Matrix, SolveResult, StageSolver};

fn max_abs(v: &[f64]) -> f64 {
    v.iter().map(|x| x.abs()).fold(0., f64::max)
}

// 保留 K2 的算术次序，不跳过零项。用独立的行向量和单位右端逐列计算逆的 1 范数。
fn reference(a: &Matrix, b: &[f64]) -> SolveResult {
    let n = b.len();
    let mut lu: Vec<_> = (0..n).map(|i| a.row(i).to_vec()).collect();
    let mut row_scale = Vec::new();
    for row in &mut lu {
        let gain = max_abs(row).max(f64::MIN_POSITIVE).recip();
        row_scale.push(gain);
        for value in row {
            *value *= gain;
        }
    }
    let mut column_scale = Vec::new();
    let mut one_norm = 0_f64;
    for j in 0..n {
        let gain = lu
            .iter()
            .map(|row| row[j].abs())
            .fold(f64::MIN_POSITIVE, f64::max)
            .recip();
        column_scale.push(gain);
        for row in &mut lu {
            row[j] *= gain;
        }
        one_norm = one_norm.max(lu.iter().map(|row| row[j].abs()).sum());
    }
    let mut order: Vec<_> = (0..n).collect();
    let mut min_abs_pivot = f64::INFINITY;
    for k in 0..n {
        let mut p = k;
        for r in k + 1..n {
            if lu[r][k].abs() > lu[p][k].abs() {
                p = r;
            }
        }
        order.swap(k, p);
        lu.swap(k, p);
        let (head, tail) = lu.split_at_mut(k + 1);
        let pivot = &head[k];
        min_abs_pivot = min_abs_pivot.min(pivot[k].abs());
        for row in tail {
            row[k] /= pivot[k];
            let f = row[k];
            for j in k + 1..n {
                row[j] -= f * pivot[j];
            }
        }
    }
    let solve = |rhs: &[f64]| {
        let mut x = vec![0.; n];
        for (i, row) in lu.iter().enumerate() {
            let mut v = rhs[order[i]];
            for j in 0..i {
                v -= row[j] * x[j];
            }
            x[i] = v;
        }
        for (i, row) in lu.iter().enumerate().rev() {
            let mut v = x[i];
            for j in (i + 1..n).rev() {
                v -= row[j] * x[j];
            }
            x[i] = v / row[i];
        }
        x
    };
    let mut inverse_norm = 0_f64;
    let mut rhs = vec![0.; n];
    for j in 0..n {
        rhs[j] = 1.;
        inverse_norm = inverse_norm.max(solve(&rhs).iter().map(|v| v.abs()).sum());
        rhs[j] = 0.;
    }
    for i in 0..n {
        rhs[i] = b[i] * row_scale[i];
    }
    let mut x = solve(&rhs);
    for i in 0..n {
        x[i] *= column_scale[i];
    }
    let mut residual = 0_f64;
    let mut norm = 0_f64;
    for (i, &target) in b.iter().enumerate() {
        let row = a.row(i);
        norm = norm.max(row.iter().map(|v| v.abs()).sum());
        let actual: f64 = row.iter().zip(&x).map(|(v, x)| v * x).sum();
        residual = residual.max((actual - target).abs());
    }
    SolveResult {
        backward_error: residual / (norm * max_abs(&x) + max_abs(b)),
        rcond: (one_norm * inverse_norm).recip(),
        min_abs_pivot,
        row_scale,
        column_scale,
        x,
    }
}

#[test]
fn pivoted_fill_and_dense_tail_match_scalar_reference() -> Result<()> {
    // 循环移行强制换主元。非对称周期带的消元会产生原结构以外的填充。
    // 阶数刻意不对齐，让末尾不足一组的右端也参与条件数计算。
    for (n, dense) in [(129, false), (71, true)] {
        let mut a = Matrix::zeros(n, n);
        let mut b = vec![0.; n];
        for i in 0..n {
            let r = (i + 7) % n;
            let scale = [2_f64.powi(-400), 1., 2_f64.powi(400)][i % 3];
            if dense {
                for j in 0..n {
                    a[(r, j)] = scale * (((i * 17 + j * 11) % 47) as f64 - 23.) / 1024.;
                }
            } else {
                a[(r, (i + 3) % n)] = -1.7 * scale;
                a[(r, (i + n - 2) % n)] = 0.5 * scale;
            }
            a[(r, i)] = (7. + (i % 5) as f64) * scale;
            a[(r, 0)] *= 0.125;
            b[r] = ((i % 11) as f64 - 4.25) * scale;
        }
        let expected = reference(&a, &b);
        let mut solver = LinearSolver::default();
        let actual = solver.solve(&a, &b, FactorKey::default())?;
        for (i, (x, y)) in actual.x.iter().zip(&expected.x).enumerate() {
            assert_eq!(x.to_bits(), y.to_bits(), "第 {i} 个分量与标量参考不符");
        }
        assert_eq!(actual.rcond.to_bits(), expected.rcond.to_bits());
        assert_eq!(actual.min_abs_pivot, expected.min_abs_pivot);
        assert_eq!(actual.row_scale, expected.row_scale);
        assert_eq!(actual.column_scale, expected.column_scale);
        assert_eq!(actual.backward_error, expected.backward_error);
        assert_eq!(a.check_residual(&b, &actual.x)?, expected.backward_error);
    }
    Ok(())
}

#[test]
fn changed_sparsity_invalidates_same_key_and_keeps_stage_in_sync() -> Result<()> {
    let n = 257;
    let mut a = Matrix::zeros(n, n);
    for i in 0..n {
        a[(i, i)] = 2.;
    }
    let key = FactorKey::default();
    let mut solver = LinearSolver::default();
    let b = vec![2.; n];
    assert_eq!(solver.solve(&a, &b, key)?.x, vec![1.; n]);
    assert_eq!(solver.solve_stage(&a, &vec![-4.; n], key)?, vec![-2.; n]);
    a[(n - 1, 0)] = 1.;
    let result = solver.solve(&a, &b, key)?;
    assert_eq!(result.x[n - 1], 0.5);
    assert_eq!(result.rcond, 1. / 2.25);
    assert_eq!(result.backward_error, 0.);
    assert_eq!(solver.solve_stage(&a, &b, key)?, result.x);
    let stats = solver.stats();
    assert_eq!(
        (stats.hits, stats.invalidations, stats.factorizations),
        (2, 1, 2)
    );
    Ok(())
}

#[test]
fn signed_zeros_tiny_coefficients_and_nonfinite_cache_inputs() -> Result<()> {
    let n = 65;
    let mut a = Matrix::zeros(n, n);
    let mut b = vec![-0.; n];
    for i in 0..n {
        a[(i, i)] = if i % 2 == 0 { 1. } else { -1. };
    }
    a[(7, 4)] = -0.;
    a[(n - 1, 0)] = 1e-200;
    b[0] = 1.;
    let expected = reference(&a, &b);
    let key = FactorKey::default();
    let mut solver = LinearSolver::default();
    let first = solver.solve(&a, &b, key)?;
    assert_eq!(first.x[n - 1], -1e-200);
    let stats = solver.stats();
    for invalid in [f64::NAN, f64::INFINITY] {
        let mut bad = a.clone();
        bad[(n - 1, n - 2)] = invalid;
        assert!(solver.solve(&bad, &b, key).is_err());
        let mut rhs = b.clone();
        rhs[n - 1] = invalid;
        assert!(solver.solve(&a, &rhs, key).is_err());
        assert_eq!(solver.stats(), stats);
    }
    for result in [first, solver.solve(&a, &b, key)?] {
        for (x, y) in result.x.iter().zip(&expected.x) {
            assert_eq!(x.to_bits(), y.to_bits());
        }
    }
    assert_eq!(solver.stats().hits, 1);
    Ok(())
}

#[test]
fn static_rows_and_time_dependent_stamps_match_single_section() -> Result<()> {
    use ddea_kernel::{CircuitPlan, Element, Kind, State, Stepper};

    // 各组只在地端相连。每组含一个储能节点和一个必须通过 KCL 校验的节点。
    for rate in [None, Some(0.), Some(0.75)] {
        let run = |count: usize| -> Result<_> {
            let mut elements = vec![];
            for i in 0..count {
                let a = format!("n{i:02}a");
                let b = format!("n{i:02}b");
                let r = Element::new(Kind::R, &format!("R{i}"), &a, &b, 2.);
                elements.push(match rate {
                    Some(k) => r.with_signal(move |t| 2. + k * t),
                    None => r,
                });
                elements.push(Element::new(Kind::R, &format!("L{i}"), &b, "0", 1.));
                elements.push(Element::new(Kind::C, &format!("C{i}"), &a, "0", 0.5));
                elements.push(Element::new(Kind::Current, &format!("I{i}"), "0", &a, 1.));
            }
            let plan = CircuitPlan::new(elements)?;
            let mut solver = LinearSolver::default();
            let start = State {
                time: 0.,
                x: vec![0.; 2 * count],
            };
            let step = Stepper::new(&plan, &mut solver).fixed(&start, 0.125)?;
            assert_eq!(
                solver.stats().factorizations,
                if rate == Some(0.75) { 2 } else { 1 }
            );
            Ok([step.stage.x, step.end.x])
        };
        for (actual, scalar) in run(21)?.iter().zip(run(1)?) {
            assert_eq!(*actual, scalar.repeat(21));
        }
    }
    Ok(())
}

#[test]
fn scaled_pivot_and_condition_guards_are_distinct() -> Result<()> {
    let n = 96;
    let mut a = Matrix::zeros(n, n);
    for i in 0..n {
        a[(i, i)] = 1.;
    }
    // 末尾 2×2 子块的第二主元约为 δ，缩放后 rcond 约为 δ/4。
    a[(n - 2, n - 1)] = 1.;
    a[(n - 1, n - 2)] = 1.;
    let mut solver = LinearSolver::default();
    let b = vec![1.; n];
    for (delta, reason) in [(0., "pivot"), (2_f64.powi(-43), "rcond")] {
        a[(n - 1, n - 1)] = 1. + delta;
        let error = solver
            .solve(&a, &b, FactorKey::default())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("equation row 95") && error.contains(reason),
            "{error}"
        );
    }
    a[(n - 1, n - 1)] = 1. + 2_f64.powi(-38);
    let actual = solver.solve(&a, &b, FactorKey::default())?;
    assert_eq!(actual.rcond, reference(&a, &b).rcond);
    assert_eq!(actual.x[n - 2..], [1., 0.]);
    Ok(())
}
