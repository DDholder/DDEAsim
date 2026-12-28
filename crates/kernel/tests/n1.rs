use anyhow::Result;
use ddea_kernel::{Kind::*, *};
use std::sync::{Arc, Mutex};
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-12, "{a} != {b}");
}
fn element(kind: Kind, id: &str, p: &str, n: &str, v: f64) -> Element {
    Element::new(kind, id, p, n, v)
}
fn store(key: &str, value: f64) -> Storage {
    Storage::from([(key.into(), value)])
}
#[test]
fn passive_stamps_orientation_and_rows() -> Result<()> {
    let p = CircuitPlan::new(vec![
        element(R, "R", "z", "a", 2.),
        element(C, "C", "z", "a", 3.),
        element(L, "L", "a", "z", 4.),
        element(Voltage, "V", "z", "0", 11.),
        element(Current, "I", "z", "a", 2.),
        element(Current, "in", "0", "z", 7.),
        element(Current, "load", "a", "0", 4.),
    ])?;
    assert_eq!(
        (
            p.node("0")?,
            p.node("z")?,
            p.node("a")?,
            p.branch("L")?,
            p.branch("V")?
        ),
        (None, Some(0), Some(1), 2, 3)
    );
    assert_eq!(p.rows()[0].elements, ["R", "C", "L", "V", "I", "in"]);
    assert_eq!(p.rows()[1].elements, ["R", "C", "L", "I", "load"]);
    assert_eq!(
        p.e(),
        &Matrix::from([
            [3., -3., 0., 0.],
            [-3., 3., 0., 0.],
            [0., 0., 4., 0.],
            [0.; 4]
        ])
    );
    assert_eq!(
        p.g(),
        &Matrix::from([
            [0.5, -0.5, -1., 1.],
            [-0.5, 0.5, 1., 0.],
            [1., -1., 0., 0.],
            [1., 0., 0., 0.]
        ])
    );
    assert_eq!(p.rhs(0.)?, [5., -2., 0., 11.]);
    let r = CircuitPlan::new(vec![
        element(C, "C", "z", "a", 3.),
        element(R, "R", "a", "z", 2.),
        element(L, "L", "z", "a", 4.),
        element(Voltage, "V", "0", "z", 11.),
        element(Current, "I", "a", "z", 2.),
    ])?;
    assert_eq!(r.e(), p.e());
    assert_eq!(
        r.g(),
        &Matrix::from([
            [0.5, -0.5, 1., -1.],
            [-0.5, 0.5, -1., 0.],
            [-1., 1., 0., 0.],
            [-1., 0., 0., 0.]
        ])
    );
    assert_eq!(r.rhs(0.)?, [2., -2., 0., 11.]);
    Ok(())
}
#[test]
fn controlled_stamps_and_forward_branch_references() -> Result<()> {
    let p = CircuitPlan::new(vec![
        element(VCVS, "E", "out", "ret", 3.).voltage_control("hi", "lo"),
        element(VCCS, "G", "out", "ret", 2.).voltage_control("lo", "hi"),
        element(VCVS, "inv", "0", "lo", -4.).voltage_control("0", "out"),
    ])?;
    assert!(p.rows()[2].elements.is_empty());
    assert_eq!(
        p.g(),
        &Matrix::from([
            [0., 0., -2., 2., 1., 0.],
            [0., 0., 2., -2., -1., 0.],
            [0.; 6],
            [0., 0., 0., 0., 0., -1.],
            [1., -1., -3., 3., 0., 0.],
            [-4., 0., 0., -1., 0., 0.]
        ])
    );
    let p = CircuitPlan::new(vec![
        element(CCCS, "F", "x", "y", 2.).current_control("x"),
        element(CCVS, "H", "y", "x", -3.).current_control("L"),
        element(Voltage, "x", "x", "0", 9.),
        element(L, "L", "0", "y", 5.),
        element(CCCS, "F2", "0", "x", 0.5).current_control("H"),
    ])?;
    assert_eq!((p.node("x")?, p.branch("x")?), (Some(0), 3));
    assert_eq!(p.rows()[0].elements, ["F", "H", "x", "F2"]);
    assert_eq!(
        p.g(),
        &Matrix::from([
            [0., 0., -1.5, 3., 0.],
            [0., 0., 1., -2., -1.],
            [-1., 1., 0., 0., 3.],
            [1., 0., 0., 0., 0.],
            [0., 1., 0., 0., 0.]
        ])
    );
    assert_eq!(p.e()[(4, 4)], 5.);
    assert_eq!(p.rhs(0.)?, [0., 0., 0., 9., 0.]);
    Ok(())
}
#[test]
fn invalid_inputs_and_tied_sources() -> Result<()> {
    for k in [R, L, C] {
        for v in [0., -1., f64::NAN] {
            assert!(CircuitPlan::new(vec![element(k, "bad", "x", "0", v)]).is_err());
        }
    }
    for e in [
        element(R, "", "x", "0", 1.),
        element(Current, "I", "", "0", 1.),
        element(VCVS, "E", "x", "0", 1.).voltage_control("a", ""),
        element(CCVS, "H", "x", "0", 1.),
        element(CCCS, "F", "x", "0", 1.).current_control("R"),
        element(R, "wrong", "x", "0", 1.).voltage_control("a", "b"),
        element(L, "L", "x", "0", 1.).with_signal(|_| 1.),
        element(R, "tiny", "x", "0", 0f64.next_up()),
    ] {
        assert!(CircuitPlan::new(vec![e]).is_err());
    }
    let a = element(C, "a", "v", "0", f64::MAX);
    assert!(CircuitPlan::new(vec![a.clone(), a.clone()]).is_err());
    assert!(CircuitPlan::new(vec![a, element(C, "overflow", "v", "0", f64::MAX)]).is_err());
    let calls = Arc::new(Mutex::new(vec![]));
    let log = calls.clone();
    let p = CircuitPlan::new(vec![
        element(Current, "I", "p", "n", 99.).with_signal(move |t| {
            log.lock().unwrap().push(t);
            t + 1.
        }),
        element(Voltage, "V", "n", "0", 99.).with_signal(|t| -2. * t),
        element(Current, "tie", "p", "p", 0.).with_signal(|_| 1e30),
        element(C, "C", "p", "0", 1.),
        element(C, "tied", "p", "p", 1e30),
    ])?;
    assert_eq!(p.e()[(0, 0)], 1.);
    assert_eq!(p.rhs(0.5)?, [-1.5, 1.5, -1.]);
    assert_eq!(p.rhs(2.)?, [-3., 3., -4.]);
    assert_eq!(*calls.lock().unwrap(), [0.5, 2.]);
    let p = CircuitPlan::new(vec![
        element(Current, "I", "a", "a", 0.).with_signal(|_| f64::NAN),
    ])?;
    assert!(
        p.rhs(0.).is_err()
            && p.rhs(f64::NAN).is_err()
            && p.node("missing").is_err()
            && p.branch("I").is_err()
    );
    Ok(())
}
#[test]
fn lu_equilibration_and_diagnostics() -> Result<()> {
    let mut solver = LinearSolver::default();
    let key = FactorKey::default();
    let a = Matrix::from([[0., 2.], [3., 1.]]);
    let y = solver.solve(&a, &[-4., 10.], key)?;
    near(y.x[0], 4.);
    near(y.x[1], -2.);
    near(y.min_abs_pivot, 1.);
    assert!(y.rcond > 0.1 && y.backward_error < 1e-15);
    assert_eq!(solver.solve(&a, &[0.; 2], key)?.x, [0.; 2]);
    assert_eq!(solver.stats().hits, 1);
    let a = Matrix::from([[1e-15, 1e-6], [2e3, -1e12]]);
    let y = solver.solve(&a, &[3e-6, 0.], key)?;
    near(y.x[0] / 1e9, 1.);
    near(y.x[1], 2.);
    near(y.row_scale[0] * a[(0, 0)] * y.column_scale[0], 0.5);
    let mut solver = LinearSolver::default();
    let b = [1.; 2];
    for (m, row, reason) in [
        ([[0., 0.], [1., 1.]], 0, "pivot"),
        ([[1., 1.], [1., 1. + 1e-14]], 1, "rcond"),
    ] {
        let e = solver
            .solve(&Matrix::from(m), &b, key)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains(&format!("equation row {row}")) && e.contains(reason),
            "{e}"
        );
    }
    assert_eq!(solver.stats().factorizations, 4);
    let a = Matrix::from([[1e-300, 0.], [0., 1.]]);
    solver.solve(&a, &b, key)?;
    assert!(solver.solve(&a, &[1e300, 1.], key).is_err());
    assert_eq!(
        (
            solver.stats().hits,
            solver.stats().invalidations,
            solver.stats().factorizations
        ),
        (1, 1, 6)
    );
    solver.solve(&a, &b, key)?;
    assert_eq!(solver.stats().factorizations, 7);
    let before = solver.stats();
    assert!(solver.solve(&Matrix::zeros(2, 3), &b, key).is_err());
    assert!(solver.solve(&a, &[f64::NAN; 2], key).is_err());
    assert!(
        solver
            .solve(
                &a,
                &b,
                FactorKey {
                    method: Method::TrBdf2,
                    ..key
                }
            )
            .is_err()
    );
    assert_eq!(solver.stats(), before);
    Ok(())
}
#[test]
fn stage_only_keeps_diagnostics_and_cache_behavior() -> Result<()> {
    let key = FactorKey::default();
    for capacity in [0, 2] {
        let mut stage = LinearSolver::new(capacity);
        let mut full = LinearSolver::new(capacity);
        let large = Matrix::from([[2., -1.], [1., 3.]]);
        let small = Matrix::from([[0.25]]);
        for (a, b) in [
            (&large, &[7., -3.][..]),
            (&large, &[-1., 0.]),
            (&small, &[0.5]),
            (&large, &[0., 0.]),
            (&large, &[0.001, 1e6]),
        ] {
            let reference = full.solve(a, b, key)?;
            assert_eq!(reference.row_scale.len(), b.len());
            assert_eq!(reference.column_scale.len(), b.len());
            let x = stage.solve_stage(a, b, key)?;
            assert!(
                x.iter()
                    .map(|v| v.to_bits())
                    .eq(reference.x.iter().map(|v| v.to_bits()))
            );
            assert_eq!(stage.stats(), full.stats());
        }
        // 缩放溢出后，即使复用右端暂存空间，下一组合法输入也不能读到失败值。
        let bad = [f64::MAX];
        assert!(stage.solve_stage(&small, &bad, key).is_err());
        assert!(full.solve(&small, &bad, key).is_err());
        assert_eq!(stage.solve_stage(&small, &[2.], key)?, [8.]);
        assert_eq!(full.solve(&small, &[2.], key)?.x, [8.]);
        assert_eq!(stage.stats(), full.stats());
    }
    Ok(())
}

#[test]
fn lu_lru_and_exact_matrix_keys() -> Result<()> {
    let mut solver = LinearSolver::new(2);
    let mut fresh = LinearSolver::new(0);
    for h in [1., 0.5, 1., 0.2, 1., 0.5] {
        let key = FactorKey {
            step: h,
            method: Method::TrBdf2,
            ..Default::default()
        };
        let m = Matrix::from([[1., h], [-h, 1.]]);
        let b = [1., -h];
        assert_eq!(solver.solve(&m, &b, key)?.x, fresh.solve(&m, &b, key)?.x);
    }
    assert_eq!(
        solver.stats(),
        SolverStats {
            requests: 6,
            hits: 2,
            invalidations: 2,
            factorizations: 4
        }
    );
    assert_eq!(fresh.stats().factorizations, 6);
    let mut solver = LinearSolver::new(8);
    let mut key = FactorKey {
        layout: 1,
        mode: 2,
        coefficients: 3,
        method: Method::TrBdf2,
        step: 0.1,
    };
    let mut a = Matrix::from([[1., 0.], [0., 1.]]);
    for x in [1., 2., 2f64.next_up()] {
        a[(0, 0)] = x;
        solver.solve(&a, &[1.; 2], key)?;
    }
    assert_eq!(solver.stats().invalidations, 2);
    for k in 0..5 {
        match k {
            0 => key.step = key.step.next_down(),
            1 => key.mode += 1,
            2 => key.coefficients += 1,
            3 => key.method = Method::Static,
            _ => key.layout += 1,
        };
        solver.solve(&a, &[1.; 2], key)?;
    }
    solver.solve(&Matrix::from([[1.]]), &[1.], key)?;
    assert_eq!((solver.stats().hits, solver.stats().factorizations), (0, 9));
    Ok(())
}
#[test]
fn consistent_initial_and_snapshot_identity() -> Result<()> {
    let p = CircuitPlan::new(vec![
        element(Voltage, "Vs", "in", "0", 5.),
        element(R, "R", "in", "out", 10.),
        element(C, "C", "out", "0", 1e-6),
    ])?;
    let op = operating_point(&p, 0.)?;
    near(op.x[1], 5.);
    near(op.x[2], 0.);
    let mut start = from_storage(&p, &store("C", 1.), 0.1)?;
    near(start.x[2], -0.4);
    let s = Snapshot::new(&p, start.clone())?;
    assert_eq!(s.restore(&p.clone())?, start);
    start.x[2] += 1.;
    assert!(Snapshot::new(&p, start).is_err());
    assert!(
        s.restore(&CircuitPlan::new(p.elements().to_vec())?)
            .is_err()
    );
    for bad in [
        Storage::new(),
        store("C", f64::INFINITY),
        Storage::from([("C".into(), 0.), ("R".into(), 0.)]),
    ] {
        assert!(from_storage(&p, &bad, 0.).is_err());
    }
    let p = CircuitPlan::new(vec![
        element(R, "floating_R", "a", "b", 10.),
        element(R, "grounded_R", "c", "0", 1.),
    ])?;
    for result in [
        operating_point(&p, 0.),
        from_storage(&p, &Storage::new(), 0.),
    ] {
        assert!(result.unwrap_err().to_string().contains("floating_R"));
    }
    let conflict = CircuitPlan::new(vec![
        element(Voltage, "V1", "a", "0", 5.),
        element(Voltage, "V2", "a", "0", 4.),
    ])?;
    let error = operating_point(&conflict, 0.).unwrap_err().to_string();
    assert!(["V1", "V2", "residual"].iter().all(|s| error.contains(s)));
    let parallel = CircuitPlan::new(vec![
        element(C, "Ca", "a", "b", 1e-6),
        element(C, "Cb", "b", "a", 2e-6),
        element(R, "Ra", "a", "0", 1.),
        element(R, "Rb", "b", "0", 3.),
    ])?;
    let mut values = Storage::from([("Ca".into(), 4.), ("Cb".into(), -4.)]);
    let x = from_storage(&parallel, &values, 0.)?.x;
    near(x[0], 1.);
    near(x[1], -3.);
    values.insert("Cb".into(), 4.);
    assert!(from_storage(&parallel, &values, 0.).is_err());
    Ok(())
}
#[test]
fn derivative_constraints() -> Result<()> {
    let p = CircuitPlan::new(vec![
        element(Voltage, "Vclamp", "a", "0", 2.),
        element(C, "Cout", "a", "0", 1e-6),
        element(R, "Rload", "a", "0", 10.),
    ])?;
    let x = from_storage(&p, &store("Cout", 2.), 0.)?.x;
    near(x[0], 2.);
    near(x[1], -0.2);
    assert!(from_storage(&p, &store("Cout", 0.), 0.).is_err());
    let p = CircuitPlan::new(vec![
        element(Current, "Iin", "0", "a", 3.),
        element(L, "Lout", "a", "0", 1e-3),
    ])?;
    assert_eq!(from_storage(&p, &store("Lout", 3.), 0.)?.x, [0., 3.]);
    assert!(from_storage(&p, &store("Lout", 2.), 0.).is_err());
    Ok(())
}
#[test]
fn stages_and_appointment_sampling() -> Result<()> {
    let times = Arc::new(Mutex::new(vec![]));
    let log = times.clone();
    let source = element(Current, "I", "0", "a", 0.).with_signal(move |t| {
        log.lock().unwrap().push(t);
        t * t
    });
    let p = CircuitPlan::new(vec![
        element(R, "R", "a", "0", 0.5),
        element(C, "C", "a", "0", 2.),
        source,
    ])?;
    let (h, g) = (0.25, 2. - std::f64::consts::SQRT_2);
    let ah = g * h / 2.;
    let beta = 1. / (g * (2. - g));
    let t = 0.5 + g * h;
    let xg = ((2. - 2. * ah) * 1.5 + ah * (0.25 + t * t)) / (2. + 2. * ah);
    let x1 = (2. * (beta * xg + (1. - beta) * 1.5) + ah * 0.75 * 0.75) / (2. + 2. * ah);
    let mut solver = LinearSolver::default();
    let key = FactorKey {
        layout: 1,
        mode: 2,
        coefficients: 3,
        step: 42.,
        ..Default::default()
    };
    let step = Stepper::new(&p, &mut solver).with_key(key).fixed(
        &State {
            time: 0.5,
            x: vec![1.5],
        },
        h,
    )?;
    near(step.stage.x[0], xg);
    near(step.end.x[0], x1);
    assert_eq!(*times.lock().unwrap(), [0.5, t, 0.75]);
    solver.solve(
        &Matrix::from([[2. + 2. * ah]]),
        &[1.],
        FactorKey {
            method: Method::TrBdf2,
            step: h,
            ..key
        },
    )?;
    assert_eq!(solver.stats().hits, 2);
    let h = 7. * f64::EPSILON;
    let end = 1. + h;
    assert!((1. + h / 2.) + h / 2. > end);
    let p = CircuitPlan::new(vec![
        element(Current, "I", "0", "a", 0.).with_signal(move |t| {
            assert!((1. ..=end).contains(&t));
            t
        }),
        element(R, "R", "a", "0", 1.),
    ])?;
    let trial = Stepper::new(&p, &mut solver).trial(
        &State {
            time: 1.,
            x: vec![1.],
        },
        h,
        Default::default(),
    )?;
    assert_eq!(
        (trial.full.end.time, trial.second_half.end.time, trial.error),
        (end, end, 0.)
    );
    Ok(())
}
#[test]
fn wrms_storage_units_and_algebraic_gate() -> Result<()> {
    let p = CircuitPlan::new(vec![
        element(C, "C", "a", "b", 1.),
        element(R, "R", "a", "b", 1.),
        element(Voltage, "V", "b", "0", 100.),
        element(L, "L", "c", "0", 1.),
        element(R, "R2", "c", "0", 2.),
        element(Current, "I", "0", "c", 3.),
    ])?;
    let mut s = State {
        time: 0.,
        x: vec![101., 100., 4., 0., 1.],
    };
    let mut solver = LinearSolver::default();
    let result = Stepper::new(&p, &mut solver).trial(
        &s,
        0.25,
        StepOptions {
            rtol: 0.01,
            voltage_atol: 0.02,
            current_atol: 0.005,
            ..Default::default()
        },
    )?;
    let (x, y) = (&result.second_half.end.x, &result.full.end.x);
    let dv = ((x[0] - x[1]) - (y[0] - y[1])) / (3. * 0.03);
    let di = (x[4] - y[4]) / (3. * (0.005 + 0.01 * x[4]));
    near(result.error, dv.hypot(di) / std::f64::consts::SQRT_2);
    assert_eq!((result.retries, solver.stats().factorizations), (0, 2));
    s.x[p.branch("V")?] = 0.1;
    let err = Stepper::new(&p, &mut solver)
        .trial(
            &s,
            0.25,
            StepOptions {
                rtol: 1e6,
                ..Default::default()
            },
        )
        .unwrap_err()
        .to_string();
    assert!(
        ["algebraic residual", ":a", ":b"]
            .iter()
            .all(|v| err.contains(v))
    );
    assert_eq!(solver.stats().requests, 6);
    Ok(())
}
#[test]
fn retry_budget_and_invalid_steps() -> Result<()> {
    let p = CircuitPlan::new(vec![
        element(C, "C", "a", "0", 1.),
        element(R, "R", "a", "0", 1.),
    ])?;
    let mut solver = LinearSolver::default();
    let s = State {
        time: 2.,
        x: vec![1.],
    };
    let mut stepper = Stepper::new(&p, &mut solver);
    for h in [0., -1., f64::INFINITY, f64::NAN, 1e-30] {
        assert!(stepper.fixed(&s, h).is_err());
        assert!(stepper.trial(&s, h, Default::default()).is_err());
    }
    for o in [
        StepOptions {
            rtol: -1.,
            ..Default::default()
        },
        StepOptions {
            min_step: 2.,
            ..Default::default()
        },
        StepOptions {
            voltage_atol: 0.,
            ..Default::default()
        },
        StepOptions {
            current_atol: f64::INFINITY,
            ..Default::default()
        },
    ] {
        assert!(stepper.trial(&s, 1., o).is_err());
    }
    let err = stepper
        .trial(
            &s,
            1.,
            StepOptions {
                rtol: 0.,
                voltage_atol: 1e-14,
                max_retries: 1,
                ..Default::default()
            },
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("retries=1") && err.contains("WRMS="));
    assert!(
        stepper
            .trial(
                &s,
                1.,
                StepOptions {
                    min_step: 0.9,
                    ..Default::default()
                }
            )
            .is_err()
    );
    let trial = stepper.trial(&s, 1., Default::default())?;
    assert!(trial.retries > 0 && trial.error <= 1. && trial.step < 1.);
    assert_eq!(solver.stats().requests, 18 + 6 * (trial.retries + 1));
    let replay = Stepper::new(&p, &mut LinearSolver::new(0)).trial(
        &s,
        trial.step,
        StepOptions {
            max_retries: 0,
            ..Default::default()
        },
    )?;
    assert_eq!(replay.second_half.end, trial.second_half.end);
    assert_eq!(replay.error, trial.error);
    Ok(())
}
