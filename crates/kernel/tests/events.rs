use anyhow::Result;
use ddea_kernel::{Direction::*, Kind::*, *};

#[test]
fn appointments_and_directional_extrema() -> Result<()> {
    let o = RootOptions::default();
    let grid = RootOptions {
        subdivisions: 4,
        ..o
    };
    assert_eq!(clip_step(4e-6, 1e-5, 8e-6)?, 4e-6);
    assert_eq!(clip_step(4e-6, 1e-6, 4e-6)?, 0.);
    assert_eq!(clip_step(4e-6, 1e-6, f64::INFINITY)?, 1e-6);
    let a = 1.5 * f64::EPSILON;
    let end = 1. + 3. * f64::EPSILON;
    assert!(a + (end - a) > end && a + clip_step(a, 2., end)? <= end);
    assert!(
        clip_step(1., 1., 0.).is_err()
            && clip_step(1., 0., 2.).is_err()
            && clip_step(1., 1e-30, 2.).is_err()
    );
    for center in [0.0123, 0.3641, 0.9834] {
        let dip = |t: f64| {
            assert!((0. ..=1.).contains(&t));
            (t - center) * (t - center) - 1e-10
        };
        let down = first_bracket(dip, 0., 1., Falling, grid)?.unwrap();
        let up = first_bracket(dip, 0., 1., Rising, grid)?.unwrap();
        assert!(down.hi <= up.lo && down.flo > 0. && down.fhi <= 0. && up.flo < 0. && up.fhi >= 0.);
        assert_eq!((down.flo, down.fhi), (dip(down.lo), dip(down.hi)));
        assert!(
            down.lo < center - 1e-5
                && down.hi >= center - 1e-5
                && up.lo < center + 1e-5
                && up.hi >= center + 1e-5
        );
    }
    assert!(
        first_bracket(
            |t| t.exp() * (t - 0.321) * (t - 0.32101),
            0.,
            1.,
            Falling,
            grid
        )?
        .is_some()
    );
    assert_eq!(
        first_bracket(
            |t| (t - 0.125) * (t - 0.375) * (t - 0.75),
            0.,
            1.,
            Rising,
            o
        )?
        .unwrap()
        .hi,
        0.125
    );
    for center in [0.5, 0.5034, 1.] {
        for dir in [Falling, Rising] {
            assert!(first_bracket(|t| (t - center).powi(2), 0., 1., dir, o)?.is_none());
        }
    }
    assert!(first_bracket(|t| t, 0., 1., Rising, o)?.is_none());
    assert!(first_bracket(|_| 0., 0., 1., Falling, o)?.is_none());
    assert_eq!(
        first_bracket(|t| t * (t - 0.75), 0., 1., Rising, o)?
            .unwrap()
            .hi,
        0.75
    );
    let current = |t: f64| {
        assert!((4e-6..=8e-6).contains(&t));
        (8e-6 - t) * 120000.
    };
    assert_eq!(
        first_bracket(current, 4e-6, 8e-6, Falling, o)?.unwrap().hi,
        8e-6
    );
    assert!(first_bracket(current, 4e-6, 8e-6, Rising, o)?.is_none());
    assert!(first_bracket(|_| f64::NAN, 0., 1., Rising, o).is_err());
    assert!(first_bracket(|t| t, 1., 0., Falling, o).is_err());
    Ok(())
}
#[test]
fn safeguarded_illinois_and_steep_crossing() -> Result<()> {
    let o = RootOptions::default();
    let stiff = |t: f64| t.powi(30) - 0.1;
    let b = Bracket {
        lo: 0.,
        hi: 1.,
        flo: stiff(0.),
        fhi: stiff(1.),
    };
    assert!((refine_root(stiff, b, o)? - 0.1f64.powf(1. / 30.)).abs() < 1e-13);
    let linear = |t| 120000. * (8e-6 - t);
    let (lo, hi) = (8e-6 - 1e-14, 8e-6 + 7e-14);
    let root = refine_root(
        linear,
        Bracket {
            lo,
            hi,
            flo: linear(lo),
            fhi: linear(hi),
        },
        o,
    )?;
    assert!(linear(root).abs() < 1e-11);
    assert!(refine_root(stiff, Bracket { fhi: -2., ..b }, o).is_err());
    assert!(
        refine_root(
            stiff,
            b,
            RootOptions {
                max_iterations: 1,
                ..o
            }
        )
        .is_err()
    );
    assert!(refine_root(|_| f64::INFINITY, b, o).is_err());
    Ok(())
}
#[test]
fn earliest_simultaneous_and_rearm() -> Result<()> {
    let p = CircuitPlan::new(vec![Element::new(R, "R", "a", "0", 1.)])?;
    let mut solver = LinearSolver::default();
    let mut stepper = Stepper::new(&p, &mut solver);
    let s = State {
        time: 2.,
        x: vec![0.],
    };
    let mut early = Indicator::new("z", |s| (s.time - 2.321) * (s.time - 2.32101));
    early.direction = Falling;
    let o = StepOptions::default();
    let r = RootOptions::default();
    let loc = locate_step(
        &mut stepper,
        &s,
        1.,
        &[
            Indicator::new("late", |s| s.time - 2.7),
            early,
            Indicator::new("a", |s| s.time - 2.321),
            Indicator::new("touch", |s| -(s.time - 2.125).powi(2)),
        ],
        o,
        r,
    )?;
    assert_eq!(loc.roots, ["a", "z"]);
    assert!((loc.trial.second_half.end.time - 2.321).abs() < 1e-13);
    let noise = || Indicator::new("noise", |s| s.time - 2. - 1e-16);
    let loc = locate_step(
        &mut stepper,
        &s,
        1.,
        &[
            noise(),
            Indicator::new("again", |s| (s.time - 2.) * (s.time - 2.45)),
        ],
        o,
        r,
    )?;
    assert_eq!(loc.roots, ["again"]);
    assert!((loc.trial.step - 0.45).abs() < 1e-13);
    let tiny = locate_step(
        &mut stepper,
        &s,
        1e-12,
        &[noise()],
        StepOptions {
            min_step: 1e-12,
            ..o
        },
        r,
    )?;
    assert!(tiny.roots.is_empty() && tiny.trial.step == 1e-12);
    assert!(locate_step(&mut stepper, &s, 1., &[noise(), noise()], o, r).is_err());
    Ok(())
}
#[test]
fn nonlinear_reintegration_and_discontinuity() -> Result<()> {
    let p = CircuitPlan::new(vec![
        Element::new(C, "C", "a", "0", 1.),
        Element::new(R, "R", "a", "0", 1.),
    ])?;
    let mut solver = LinearSolver::default();
    let mut stepper = Stepper::new(&p, &mut solver);
    let s = State {
        time: 0.,
        x: vec![1.],
    };
    let o = StepOptions {
        rtol: 0.1,
        ..Default::default()
    };
    let r = RootOptions::default();
    let threshold = stepper.trial(&s, 0.3749, o)?.second_half.end.x[0];
    let loc = locate_step(
        &mut stepper,
        &s,
        1.,
        &[Indicator::new("rc", |s| threshold - s.x[0])],
        o,
        r,
    )?;
    assert_eq!(loc.roots, ["rc"]);
    assert!((loc.trial.step - 0.3749).abs() < 1e-13);
    assert!((loc.trial.second_half.end.x[0] - threshold).abs() < 1e-13);
    let jump = [Indicator::new(
        "jump",
        |s| if s.time < 0.45 { -1. } else { 1. },
    )];
    let loc = locate_step(&mut stepper, &s, 1., &jump, o, r)?;
    assert!(loc.roots.is_empty() && loc.retries == 1 && loc.trial.step < 0.45);
    assert!(
        locate_step(
            &mut stepper,
            &s,
            1.,
            &jump,
            StepOptions {
                max_retries: 0,
                ..o
            },
            r
        )
        .is_err()
    );
    Ok(())
}
#[test]
fn hermite_prediction_and_ideal_constraint_fallback() -> Result<()> {
    let i = Element::new(Current, "I", "0", "c", 0.).with_signal(|t| 3. * t * t);
    let v = Element::new(Voltage, "V", "x", "0", 0.).with_signal(|t| t * t * t * t);
    let p = CircuitPlan::new(vec![
        i,
        Element::new(C, "C", "c", "0", 1.),
        v.clone(),
        Element::new(R, "R", "x", "0", 2.),
    ])?;
    let mut solver = LinearSolver::default();
    let stepper = Stepper::new(&p, &mut solver);
    let at = |t| from_storage(&p, &Storage::from([("C".into(), t)]), t);
    let mid = stepper.interpolate(&at(0.)?, &at(1.)?, 0.5)?;
    assert_eq!(mid.x, [0.125, 0.0625, -0.03125]);
    assert!(stepper.interpolate(&at(0.)?, &at(1.)?, -1.).is_err());
    let p = CircuitPlan::new(vec![v, Element::new(C, "Cp", "x", "0", 1.)])?;
    let mut stepper = Stepper::new(&p, &mut solver);
    let s = State {
        time: 0.,
        x: vec![0.; 2],
    };
    let end = stepper.trial(&s, 1., Default::default())?.second_half.end;
    assert!(stepper.interpolate(&s, &end, 0.5).is_err());
    let loc = locate_step(
        &mut stepper,
        &s,
        1.,
        &[Indicator::new("clamp", |s| s.x[0] - 0.08)],
        Default::default(),
        Default::default(),
    )?;
    assert_eq!(loc.roots, ["clamp"]);
    assert!((loc.trial.step - 0.08f64.powf(0.25)).abs() < 1e-12);
    Ok(())
}
#[test]
fn rejected_root_and_earlier_event_priority() -> Result<()> {
    let i = Element::new(Current, "I", "0", "a", 0.).with_signal(|t| {
        let u = (t - 0.25) / 0.01;
        if u.abs() < 1. {
            (1. - u * u).powi(2)
        } else {
            0.
        }
    });
    let p = CircuitPlan::new(vec![i, Element::new(C, "C", "a", "0", 1.)])?;
    let mut solver = LinearSolver::default();
    let mut stepper = Stepper::new(&p, &mut solver);
    let s = State {
        time: 0.,
        x: vec![0.],
    };
    let o = StepOptions::default();
    let r = RootOptions::default();
    let peak = || Indicator::new("peak", |s| s.time - 0.25);
    let strict = StepOptions {
        max_retries: 0,
        ..o
    };
    assert_eq!(stepper.trial(&s, 1., o)?.retries, 0);
    for h in [1., 0.25] {
        let cut = locate_step(&mut stepper, &s, h, &[peak()], o, r)?;
        assert!(
            cut.retries == 1
                && cut.trial.step < 0.25
                && cut.roots.is_empty()
                && cut.trial.second_half.end.x[0] == 0.
        );
    }
    assert!(locate_step(&mut stepper, &s, 1., &[peak()], strict, r).is_err());
    assert!(stepper.trial(&s, 0.25, strict).is_err());
    let step = locate_step(
        &mut stepper,
        &s,
        0.25,
        &[peak(), Indicator::new("before", |s| s.time - 0.125)],
        strict,
        r,
    )?;
    assert_eq!(step.roots, ["before"]);
    assert_eq!(
        (step.trial.step, step.trial.error, step.retries),
        (0.125, 0., 0)
    );
    Ok(())
}
