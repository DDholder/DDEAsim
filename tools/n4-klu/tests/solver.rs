use anyhow::Result;
use ddea_kernel::{FactorKey, LinearSolver, Matrix, Method, StageSolver, replay};
use n4_klu::Klu;

#[test]
fn real_klu_counts_btf_off_diagonal_and_reuses_changed_rhs() -> Result<()> {
    let a = Matrix::from([[2., 3., 0.], [0., 4., 1.], [0., 0., 8.]]);
    let mut klu = Klu::default();
    let key = FactorKey::default();
    let x = klu.solve_stage(&a, &[8., 11., 24.], key)?;
    for (value, expected) in x.iter().zip([1., 2., 3.]) {
        assert!((value - expected).abs() < 1e-14);
    }
    assert_eq!(klu.solve_stage(&a, &[0.; 3], key)?, [0.; 3]);
    let report = klu.stats();
    assert_eq!(report["input_nnz"], 5);
    assert_eq!(report["factor_nnz"], 5);
    assert_eq!(report["fill_ratio"], 1.);
    assert_eq!(report["factorizations"], 1);
    assert_eq!(report["hits"], 1);
    assert!(report["peak_native_bytes"].as_u64().unwrap() > 0);
    assert!(report["peak_factor_bytes"].as_u64().unwrap() > 0);
    assert!(report["min_rcond"].as_f64().unwrap() > 0.);
    Ok(())
}

#[test]
fn cyclic_pattern_reports_numeric_fill_not_just_input_nnz() -> Result<()> {
    let a = Matrix::from([
        [4., -1., 0., -1.],
        [-1., 4., -1., 0.],
        [0., -1., 4., -1.],
        [-1., 0., -1., 4.],
    ]);
    let mut klu = Klu::default();
    klu.solve_stage(&a, &[2.; 4], Default::default())?;
    assert_eq!(klu.stats()["input_nnz"], 12);
    assert_eq!(klu.stats()["factor_nnz"], 14);
    Ok(())
}

#[test]
fn replay_matches_dense_including_cache_and_layout_changes() -> Result<()> {
    let a = Matrix::from([[0., 3., 1.], [2., 0., 4.], [1., 1., 1.]]);
    let mut trace = replay::Capture::default();
    let mut key = FactorKey {
        method: Method::TrBdf2,
        step: 1e-6,
        ..Default::default()
    };
    for mode in [0, 1, 2, 3, 0, 4, 0, 1] {
        key.mode = mode;
        trace.solve_stage(&a, &[1., 2., mode as f64], key)?;
    }
    key.step *= 0.5;
    trace.solve_stage(&a, &[1.; 3], key)?;
    let mut other = a.clone();
    other[(0, 0)] = 5.; // stale key must not yield a hit
    trace.solve_stage(&other, &[1.; 3], key)?;
    key.layout += 1;
    trace.solve_stage(&other, &[1.; 3], key)?;
    trace.solve_stage(&Matrix::from([[1e-20]]), &[1e-20], key)?;
    let dense = replay::dense(&trace.samples)?;
    let mut klu = Klu::default();
    let report = replay::compare(&trace.samples, &mut klu)?;
    assert!(report["max_rel_error"].as_f64().unwrap() < 1e-13);
    for name in ["hits", "invalidations", "factorizations", "input_nnz"] {
        assert_eq!(klu.stats()[name], dense[name], "{name}");
    }
    let mut cold = Klu::new(0);
    replay::compare(&trace.samples, &mut cold)?;
    assert_eq!(cold.stats()["hits"], 0);
    assert_eq!(cold.stats()["factorizations"], trace.samples.len());
    Ok(())
}

#[test]
fn rejects_bad_inputs_and_retries_failed_factors_without_poisoning_cache() -> Result<()> {
    let mut klu = Klu::default();
    let key = FactorKey::default();
    let a = Matrix::from([[1.]]);
    for (matrix, rhs) in [
        (Matrix::zeros(0, 0), vec![]),
        (Matrix::zeros(1, 2), vec![1.]),
        (a.clone(), vec![]),
        (a.clone(), vec![f64::NAN]),
        (Matrix::from([[f64::INFINITY]]), vec![1.]),
    ] {
        assert!(klu.solve_stage(&matrix, &rhs, key).is_err());
    }
    for step in [0., -1., f64::NAN] {
        let bad = FactorKey {
            step,
            method: Method::TrBdf2,
            ..key
        };
        assert!(klu.solve_stage(&a, &[1.], bad).is_err());
    }
    assert_eq!(klu.stats()["requests"], 0);
    for bad in [
        Matrix::zeros(2, 2),
        Matrix::from([[1., 2.], [2., 4.]]),
        Matrix::from([[1., 1.], [1., 1. + 1e-15]]),
    ] {
        assert!(klu.solve_stage(&bad, &[1., 1.], key).is_err());
        assert!(LinearSolver::default().solve(&bad, &[1., 1.], key).is_err());
    }
    assert_eq!(klu.stats()["factorizations"], 6);
    assert_eq!(klu.solve_stage(&a, &[7.], key)?, [7.]);
    let tiny = Matrix::from([[1e-100]]);
    klu.solve_stage(&tiny, &[1.], key)?;
    assert!(klu.solve_stage(&tiny, &[f64::MAX], key).is_err());
    assert_eq!(klu.solve_stage(&tiny, &[0.], key)?, [0.]);
    Ok(())
}
