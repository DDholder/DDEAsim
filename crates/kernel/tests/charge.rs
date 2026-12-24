use Direction::{Falling, Rising};
use anyhow::Result;
use ddea_kernel::{
    ChargeCurve, CircuitPlan, Direction, Element, FactorKey, Indicator, Kind, LinearSolver, Method,
    SolverStats, State, Stepper, locate_step,
};

#[test]
fn continuous_affine_segments_have_directional_slopes() -> Result<()> {
    let points = [(-2., -3.), (1., 1.), (3., 2.), (4., 5.)];
    let curve = ChargeCurve::new(&points)?;
    assert_eq!(curve.points(), points);
    for (v, q) in points {
        assert_eq!(curve.charge(v)?, q);
        for direction in [Rising, Falling] {
            assert_eq!(curve.segment(v, direction)?.charge(v)?, q);
        }
    }
    assert_eq!(curve.charge(2.)?, 1.5);
    assert_eq!(curve.capacitance(2.)?, 0.5);
    assert_eq!(curve.capacitance(1.)?, 0.5);
    assert_eq!(curve.capacitance(4.)?, 3.);
    assert_eq!(curve.segment(1., Falling)?.capacitance(), 4. / 3.);
    assert_eq!(curve.segment(1., Rising)?.capacitance(), 0.5);
    assert_eq!(curve.segment(-2., Falling)?.boundary(Falling), None);
    assert_eq!(curve.segment(4., Rising)?.boundary(Rising), None);
    Ok(())
}

#[test]
fn reject_bad_tables_and_extrapolation() -> Result<()> {
    let tiny = f64::from_bits(1);
    for points in [
        &[][..],
        &[(0., 0.)],
        &[(0., 0.), (0., 1.)],
        &[(1., 0.), (0., 1.)],
        &[(0., 0.), (1., 0.)],
        &[(0., 1.), (1., 0.)],
        &[(f64::NAN, 0.), (1., 1.)],
        &[(0., 0.), (1., f64::INFINITY)],
        &[(-f64::MAX, 0.), (f64::MAX, 1.)],
        &[(0., -f64::MAX), (1., f64::MAX)],
        &[(0., 0.), (tiny, 1.)],
        &[(0., 0.), (10., tiny)],
    ] {
        assert!(ChargeCurve::new(points).is_err(), "{points:?}");
    }
    let curve = ChargeCurve::new(&[(0., 1.), (1., 2.), (3., 4.)])?;
    for v in [
        -tiny,
        3.0_f64.next_up(),
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert!(curve.charge(v).is_err());
        assert!(curve.capacitance(v).is_err());
    }
    assert!(curve.segment(0., Rising)?.charge(2.).is_err());
    Ok(())
}

#[test]
fn invalid_or_premature_crossing_preserves_mode_and_key() -> Result<()> {
    let curve = ChargeCurve::new(&[(0., 1.), (1., 2.), (3., 3.), (4., 4.)])?;
    let mut segment = curve.segment(0., Rising)?;
    let mut key = FactorKey {
        layout: 8,
        mode: 42,
        coefficients: 13,
        method: Method::TrBdf2,
        step: 1e-9,
    };
    let initial = key;
    for (direction, voltage, tolerance) in [
        (Falling, 0., 0.),
        (Rising, 0.9, 1e-9),
        (Rising, 3., 1e-9),
        (Rising, f64::NAN, 1e-9),
        (Rising, 1., -1.),
        (Rising, 1., f64::INFINITY),
    ] {
        assert!(
            segment
                .cross(direction, voltage, tolerance, &mut key)
                .is_err()
        );
        assert_eq!(segment.index(), 0);
        assert_eq!(key, initial);
    }
    segment.cross(Rising, 1., 0., &mut key)?;
    assert_eq!(
        key,
        FactorKey {
            coefficients: 14,
            ..initial
        }
    );
    key.coefficients = u64::MAX;
    assert!(segment.cross(Falling, 1., 0., &mut key).is_err());
    assert_eq!(segment.index(), 1);
    assert_eq!(key.coefficients, u64::MAX);
    Ok(())
}

fn driven_capacitor(c: f64, current: f64) -> Result<CircuitPlan> {
    CircuitPlan::new(vec![
        Element::new(Kind::C, "C", "v", "0", c),
        Element::new(Kind::Current, "I", "0", "v", current),
    ])
}

// A single request would traverse both internal knots. Reintegrate to each
// one and carry the actual accepted voltage into the next compiled plan.
fn round_trip(capacity: usize) -> Result<(Vec<State>, SolverStats)> {
    let curve = ChargeCurve::new(&[(0., -0.25e-6), (1., 0.75e-6), (3., 4.75e-6), (7., 6.75e-6)])?;
    let mut segment = curve.segment(0.5, Rising)?;
    let mut solver = LinearSolver::new(capacity);
    let mut key = FactorKey::default();
    let mut state = State {
        time: 0.,
        x: vec![0.5],
    };
    let mut trace = vec![];
    for (direction, current, stop, expected) in [
        (Rising, 1., 5.5e-6, [1., 3., 5.]),
        (Falling, -1., 11e-6, [3., 1., 0.5]),
    ] {
        for target in expected {
            let plan = driven_capacitor(segment.capacitance(), current)?;
            let mut stepper = Stepper::new(&plan, &mut solver).with_key(key);
            let boundary = segment.boundary(direction);
            let indicators: Vec<_> = boundary
                .into_iter()
                .map(|knot| {
                    let mut item = Indicator::new("C", move |s| s.x[0] - knot);
                    item.direction = direction;
                    item
                })
                .collect();
            let located = locate_step(
                &mut stepper,
                &state,
                stop - state.time,
                &indicators,
                Default::default(),
                Default::default(),
            )?;
            let end = located.trial.second_half.end;
            assert!((end.x[0] - target).abs() < 1e-10);
            let dq = curve.charge(end.x[0])? - curve.charge(state.x[0])?;
            assert!((dq - current * (end.time - state.time)).abs() < 1e-16);
            if let Some(knot) = boundary {
                assert_eq!(located.roots, ["C"]);
                assert_eq!(target, knot);
                let q = segment.charge(knot)?;
                segment.cross(direction, end.x[0], indicators[0].value_tolerance, &mut key)?;
                assert_eq!(segment.charge(knot)?, q);
            } else {
                assert!(located.roots.is_empty());
                assert_eq!(end.time, stop);
            }
            state = end;
            trace.push(state.clone());
        }
    }
    assert_eq!(key.coefficients, 4);
    assert_eq!(segment.index(), 0);
    Ok((trace, solver.stats()))
}

#[test]
fn locate_and_reintegrate_charge_and_discharge_with_or_without_cache() -> Result<()> {
    let (reference, cold) = round_trip(0)?;
    let (cached, warm) = round_trip(16)?;
    assert_eq!(reference, cached);
    assert_eq!(cold.requests, warm.requests);
    assert_eq!(cold.hits, 0);
    assert!(warm.hits > 0 && warm.factorizations < cold.factorizations);
    Ok(())
}

#[test]
fn equal_step_refactors_on_every_crossing_even_for_equal_slopes() -> Result<()> {
    // Each interval needs exactly one coulomb. Keeping h constant isolates
    // the coefficients key from step-size changes and matrix mismatch checks.
    let curve = ChargeCurve::new(&[(0., 1.), (1., 2.), (1.5, 3.), (2., 4.), (3., 5.)])?;
    let mut segment = curve.segment(0., Rising)?;
    let mut solver = LinearSolver::new(16);
    let mut key = FactorKey::default();
    let mut state = State {
        time: 0.,
        x: vec![0.],
    };
    for (direction, current, targets) in [
        (Rising, 1., [1., 1.5, 2., 3.]),
        (Falling, -1., [2., 1.5, 1., 0.]),
    ] {
        for v in targets {
            let plan = driven_capacitor(segment.capacitance(), current)?;
            state = Stepper::new(&plan, &mut solver)
                .with_key(key)
                .fixed(&state, 1.)?
                .end;
            assert!((state.x[0] - v).abs() < 1e-13);
            if segment.boundary(direction).is_some() {
                segment.cross(direction, state.x[0], 1e-13, &mut key)?;
            }
        }
    }
    assert_eq!(key.coefficients, 6);
    assert_eq!(
        solver.stats(),
        SolverStats {
            requests: 16,
            factorizations: 7,
            hits: 9,
            invalidations: 0
        }
    );
    Ok(())
}
