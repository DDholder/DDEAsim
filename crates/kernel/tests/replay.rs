use anyhow::Result;
use ddea_kernel::{
    CircuitPlan, Element, FactorKey, Kind, LinearSolver, Matrix, Method, StageSolver, Stepper,
    Storage, from_storage,
    replay::{Capture, compare, dense},
};

#[test]
fn rc_trial_replays_both_stages_and_half_steps_from_a_cold_cache() -> Result<()> {
    let plan = CircuitPlan::new(vec![
        Element::new(Kind::R, "R", "out", "0", 1000.),
        Element::new(Kind::C, "C", "out", "0", 1e-6),
    ])?;
    let initial = from_storage(&plan, &Storage::from([("C".into(), 1.)]), 0.)?;
    let h = 10e-6;
    let mut capture = Capture::default();
    let trial = Stepper::new(&plan, &mut capture).trial(&initial, h, Default::default())?;
    assert_eq!(trial.retries, 0);
    let samples = &capture.samples;
    assert_eq!(samples.len(), 6);
    for (pair, step) in samples.chunks_exact(2).zip([h, h / 2., h / 2.]) {
        assert_eq!(pair[0].key.method, Method::TrBdf2);
        assert_eq!(pair[0].key.step, step);
        assert_eq!(pair[0].key, pair[1].key);
        assert_eq!(pair[0].a, pair[1].a);
        assert_ne!(pair[0].b, pair[1].b);
    }
    assert_eq!(samples[0].x, trial.full.stage.x);
    assert_eq!(samples[5].x, trial.second_half.end.x);
    assert!((samples[5].x[0] - (-h / 1e-3).exp()).abs() < 1e-7);

    let report = dense(samples)?;
    assert_eq!(report["samples"], 6);
    assert_eq!(report["max_dimension"], 1);
    assert_eq!(report["hits"], 4);
    assert_eq!(report["factorizations"], 2);
    assert_eq!(report["input_nnz"], 2);
    assert_eq!(report["factor_nnz"], 2);
    assert_eq!(report["fill_ratio"], 1.);
    assert_eq!(report["max_abs_error"], 0.);
    assert_eq!(report["max_rel_error"], 0.);
    assert!(report["max_backward_error"].as_f64().unwrap() <= 64. * f64::EPSILON);
    let parts =
        ["factor_ns", "condition_ns", "solve_ns"].map(|field| report[field].as_u64().unwrap());
    assert!(report["stage_ns"].as_u64().unwrap() >= parts.iter().sum());

    let mut uncached = LinearSolver::new(0);
    assert_eq!(compare(samples, &mut uncached)?["max_abs_error"], 0.);
    assert_eq!(uncached.stats().factorizations, 6);
    Ok(())
}

#[test]
fn fill_counts_follow_actual_misses_including_stale_keys() -> Result<()> {
    let mut capture = Capture::default();
    let mut a = Matrix::from([[4., 1., 1.], [1., 2., 0.], [1., 0., 2.]]);
    let mut key = FactorKey::default();
    capture.solve_stage(&a, &[1., 0., 0.], key)?;
    capture.solve_stage(&a, &[0., 1., 0.], key)?;
    a[(0, 0)] = 5.;
    capture.solve_stage(&a, &[0., 1., 0.], key)?;
    key.layout += 1;
    capture.solve_stage(&a, &[0., 1., 0.], key)?;
    let report = dense(&capture.samples)?;
    assert_eq!(report["factorizations"], 3);
    assert_eq!(report["invalidations"], 2);
    assert_eq!(report["hits"], 1);
    assert_eq!(report["input_nnz"], 21);
    assert_eq!(report["factor_nnz"], 27);
    assert_eq!(report["fill_ratio"], 9. / 7.);
    assert!(report["peak_factor_bytes"].as_u64().unwrap() >= 2 * 9 * 8);
    Ok(())
}

#[test]
fn invalid_samples_and_incorrect_backend_answers_are_not_benchmark_results() -> Result<()> {
    struct Answer(Vec<f64>);
    impl StageSolver for Answer {
        fn solve_stage(&mut self, _: &Matrix, _: &[f64], _: FactorKey) -> Result<Vec<f64>> {
            Ok(self.0.clone())
        }
    }
    let mut capture = Capture::default();
    assert!(
        capture
            .solve_stage(&Matrix::from([[0.]]), &[1.], FactorKey::default())
            .is_err()
    );
    assert!(capture.samples.is_empty());
    assert!(dense(&capture.samples).is_err());
    let a = Matrix::from([[2.]]);
    assert!(a.check_residual(&[4.], &[]).is_err());
    assert!(a.check_residual(&[4.], &[f64::NAN]).is_err());
    assert_eq!(a.check_residual(&[4.], &[2.])?, 0.);
    capture.solve_stage(&a, &[4.], FactorKey::default())?;
    let rounded = 2_f64.next_up();
    let report = compare(&capture.samples, &mut Answer(vec![rounded]))?;
    assert_eq!(report["max_abs_error"], rounded - 2.);
    assert_eq!(report["max_rel_error"], (rounded - 2.) / 3.);
    assert!(report["max_backward_error"].as_f64().unwrap() > 0.);
    for bad in [vec![], vec![f64::NAN], vec![1.]] {
        let error = compare(&capture.samples, &mut Answer(bad)).unwrap_err();
        assert!(error.to_string().contains("stage 0"));
    }
    capture.samples[0].x.clear();
    assert!(dense(&capture.samples).is_err());
    Ok(())
}
