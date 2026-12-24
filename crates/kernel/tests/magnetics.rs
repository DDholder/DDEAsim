use anyhow::Result;
use ddea_kernel::{Kind::*, *};

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-11, "{actual} != {expected}");
}

#[test]
fn ideal_ratio_polarity_and_reflected_load_at_every_stage() -> Result<()> {
    for (port, sign) in [(("out", "ret"), 1.), (("ret", "out"), -1.)] {
        let mut elements = ideal_transformer("T", ("in", "0"), port, 3.)?;
        elements.extend([
            Element::new(Voltage, "Vin", "in", "0", 0.).with_signal(|t| 12. + 6. * t),
            Element::new(Voltage, "bias", "ret", "0", 2.),
            Element::new(R, "load", "out", "ret", 4.),
        ]);
        let plan = CircuitPlan::new(elements)?;
        let initial = from_storage(&plan, &Storage::new(), 0.)?;
        let mut solver = LinearSolver::default();
        let step = Stepper::new(&plan, &mut solver).fixed(&initial, 0.1)?;
        for state in [initial, step.stage, step.end] {
            let vin = 12. + 6. * state.time;
            let vload = state.x[plan.node("out")?.unwrap()] - 2.;
            let ip = state.x[plan.branch("T")?];
            near(vload, sign * vin / 3.);
            near(ip, vin / 36.);
            near(vin * ip, vload * vload / 4.);
        }
    }
    Ok(())
}

#[test]
fn finite_open_secondary_has_leakage_drop_and_dot_sign() -> Result<()> {
    for (port, sign) in [(("out", "0"), 1.), (("0", "out"), -1.)] {
        let mut elements = finite_transformer("T", ("in", "0"), port, 2., 4e-3, (1e-3, 2e-4))?;
        elements.push(Element::new(Voltage, "Vin", "in", "0", 10.));
        let plan = CircuitPlan::new(elements)?;
        let (p, s) = (plan.branch("T")?, plan.branch("T:s")?);
        near(plan.e()[(p, p)], 5e-3);
        near(plan.e()[(s, s)], 1.2e-3);
        near(plan.e()[(p, s)], 2e-3);
        near(plan.e()[(s, p)], 2e-3);
        let storage = Storage::from([("T".into(), 0.), ("T:s".into(), 0.)]);
        let start = from_storage(&plan, &storage, 0.)?;
        let mut solver = LinearSolver::default();
        let trial = Stepper::new(&plan, &mut solver).trial(&start, 1e-4, Default::default())?;
        let end = trial.second_half.end;
        near(end.x[p], 0.2);
        near(end.x[s], 0.);
        near(end.x[plan.node("out")?.unwrap()], sign * 4.);
    }
    Ok(())
}

#[test]
fn loaded_secondary_relaxes_at_the_leakage_time_constant() -> Result<()> {
    let mut elements = finite_transformer("T", ("in", "0"), ("out", "0"), 2., 4e-3, (1e-3, 2e-4))?;
    elements.extend([
        Element::new(Voltage, "Vin", "in", "0", 10.),
        Element::new(R, "load", "out", "0", 4.),
    ]);
    let plan = CircuitPlan::new(elements)?;
    let storage = Storage::from([("T".into(), 0.), ("T:s".into(), 0.)]);
    let mut state = from_storage(&plan, &storage, 0.)?;
    let mut solver = LinearSolver::default();
    let mut stepper = Stepper::new(&plan, &mut solver);
    for _ in 0..100 {
        state = stepper.fixed(&state, 1e-6)?.end;
    }
    // Eliminate Ip': (Ls - M²/Lp) Is' + R Is = -M Vin/Lp. Here tau=100 us.
    let is = (-1_f64).exp() - 1.;
    let ip = (10. * state.time - 2e-3 * is) / 5e-3;
    assert!((state.x[plan.branch("T:s")?] - is).abs() < 2e-6);
    assert!((state.x[plan.branch("T")?] - ip).abs() < 1e-6);
    Ok(())
}

#[test]
fn signed_mutual_affects_both_current_slopes_and_preserves_storage() -> Result<()> {
    for m in [-1., 1.] {
        // The second winding is shorted. [2 M; M 1] i' = [3; 0].
        let plan = CircuitPlan::new(vec![
            Element::new(Mutual, "M", "Lp", "Ls", m),
            Element::new(L, "Lp", "in", "0", 2.),
            Element::new(L, "Ls", "out", "0", 1.),
            Element::new(Voltage, "V1", "in", "0", 3.),
            Element::new(Voltage, "V2", "out", "0", 0.),
        ])?;
        assert!(plan.node("Lp").is_err() && plan.node("Ls").is_err());
        let storage = Storage::from([("Lp".into(), 1.), ("Ls".into(), -0.25)]);
        let start = from_storage(&plan, &storage, 0.)?;
        let mut solver = LinearSolver::default();
        let mut stepper = Stepper::new(&plan, &mut solver);
        let end = stepper.fixed(&start, 0.1)?.end;
        let mid = stepper.interpolate(&start, &end, 0.05)?;
        for state in [mid, end] {
            let currents = storage_at(&plan, &state)?;
            near(currents["Lp"], 1. + 3. * state.time);
            near(currents["Ls"], -0.25 - m * 3. * state.time);
        }
    }
    Ok(())
}

#[test]
fn full_matrix_must_be_positive_definite_even_when_each_pair_is_valid() -> Result<()> {
    let three = |m| {
        CircuitPlan::new(vec![
            Element::new(L, "A", "a", "0", 1.),
            Element::new(L, "B", "b", "0", 1.),
            Element::new(L, "C", "c", "0", 1.),
            Element::new(Mutual, "AB", "A", "B", m),
            Element::new(Mutual, "AC", "A", "C", m),
            Element::new(Mutual, "BC", "B", "C", m),
        ])
    };
    three(-0.49)?;
    for m in [-0.5, -0.6, 1., -1., 1.1] {
        let error = three(m).err().unwrap().to_string();
        assert!(error.contains("positive definite"), "{error}");
    }
    // Do not form L1*L2: it underflows here, but k=0.5 is well conditioned.
    CircuitPlan::new(vec![
        Element::new(L, "A", "a", "0", 1e-200),
        Element::new(L, "B", "b", "0", 1e-200),
        Element::new(Mutual, "M", "A", "B", 5e-201),
    ])?;
    // Positive nominal leakage that is lost to rounding cannot make L invertible.
    let singular = finite_transformer("T", ("a", "0"), ("b", "0"), 3., 1., (1e-25, 0.))?;
    assert!(CircuitPlan::new(singular).is_err());
    Ok(())
}

#[test]
fn invalid_couplings_ports_and_incompatible_ideal_constraints_fail() -> Result<()> {
    for bad in [
        Element::new(Mutual, "bad", "A", "unknown", 0.1),
        Element::new(Mutual, "bad", "A", "V", 0.1),
        Element::new(Mutual, "bad", "A", "A", 0.1),
        Element::new(Mutual, "bad", "B", "A", 0.1),
        Element::new(Mutual, "bad", "A", "B", f64::NAN),
    ] {
        let result = CircuitPlan::new(vec![
            Element::new(L, "A", "a", "0", 1.),
            Element::new(L, "B", "b", "0", 1.),
            Element::new(Voltage, "V", "a", "0", 1.),
            Element::new(Mutual, "AB", "A", "B", 0.),
            bad,
        ]);
        assert!(result.err().unwrap().to_string().contains("bad"));
    }
    let (p, s) = (("a", "0"), ("b", "0"));
    for bad in [0., -1., f64::NAN, f64::INFINITY] {
        assert!(ideal_transformer("T", p, s, bad).is_err());
        assert!(finite_transformer("T", p, s, 2., bad, (0., 1.)).is_err());
        assert!(finite_transformer("T", p, s, 2., 1., (bad, 0.)).is_err());
    }
    assert!(ideal_transformer("T", ("a", "a"), s, 2.).is_err());
    assert!(ideal_transformer("T", p, ("", "0"), 2.).is_err());
    let mut elements = ideal_transformer("T", p, s, 2.)?;
    elements.extend([
        Element::new(Voltage, "Vin", "a", "0", 10.),
        Element::new(Voltage, "Vout", "b", "0", 4.),
    ]);
    let plan = CircuitPlan::new(elements)?;
    let err = from_storage(&plan, &Storage::new(), 0.)
        .unwrap_err()
        .to_string();
    assert!(err.contains("inconsistent") && err.contains('T'), "{err}");
    Ok(())
}
