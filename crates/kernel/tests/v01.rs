use anyhow::Result;
use ddea_kernel::{Kind::*, *};
use std::f64::consts::TAU;
const T: f64 = 1e-3;
fn rc(r: f64) -> Vec<Element> {
    vec![
        Element::new(C, "C", "v", "0", 1e-6),
        Element::new(R, "R", "v", "0", r),
    ]
}
#[test]
fn v01_rc_rl_second_order() -> Result<()> {
    let rc = CircuitPlan::new(rc(1000.))?;
    let rl = CircuitPlan::new(vec![
        Element::new(Voltage, "Vs", "in", "0", 10.),
        Element::new(R, "R", "in", "out", 10.),
        Element::new(L, "L", "out", "0", 0.01),
    ])?;
    let decay = (-1f64).exp();
    for (p, id, value, probe, reference) in [
        (&rc, "C", 1., 0, decay),
        (&rl, "L", 0., rl.branch("L")?, 1. - decay),
    ] {
        let mut prev = 0.;
        for n in [20, 40, 80] {
            let mut solver = LinearSolver::default();
            let mut stepper = Stepper::new(p, &mut solver);
            let mut state = from_storage(p, &Storage::from([(id.into(), value)]), 0.)?;
            for _ in 0..n {
                state = stepper.fixed(&state, T / n as f64)?.end;
            }
            assert!((state.time - T).abs() < 1e-16);
            assert_eq!(solver.stats().factorizations, 1);
            let err = (state.x[probe] - reference).abs();
            assert!(err > 0.);
            if prev != 0. {
                assert!((3.5..=4.5).contains(&(prev / err)));
            }
            println!(
                "R{id} tau/{n} value={:.12} abs_error={err:e} ratio={}",
                state.x[probe],
                prev / err
            );
            prev = err;
        }
        assert!(prev <= 1e-6 + 1e-5 * reference.abs());
    }
    Ok(())
}
#[test]
fn v01_lc_100_periods() -> Result<()> {
    let (l, c) = (1e-3f64, 1e-6);
    let z = (l / c).sqrt();
    let plan = CircuitPlan::new(vec![
        Element::new(C, "C", "v", "0", c),
        Element::new(L, "L", "v", "0", l),
    ])?;
    for (steps, loss_ref, phase_ref) in [
        (20, 6.806315, -142.540560),
        (50, 0.456508, -22.960186),
        (100, 0.057294, -5.745591),
        (200, 0.007167, -1.436745),
    ] {
        let mut solver = LinearSolver::default();
        let mut stepper = Stepper::new(&plan, &mut solver);
        let mut s = from_storage(
            &plan,
            &Storage::from([("C".into(), 1.), ("L".into(), 0.)]),
            0.,
        )?;
        let h = TAU * (l * c).sqrt() / steps as f64;
        let mut phase = 0.;
        for _ in 0..100 * steps {
            let (a, b) = (s.x[0], z * s.x[1]);
            s = stepper.fixed(&s, h)?.end;
            let (x, y) = (s.x[0], z * s.x[1]);
            phase += (a * y - b * x).atan2(a * x + b * y) - TAU / steps as f64;
        }
        let loss = 100. * (1. - s.x[0].hypot(z * s.x[1]));
        let phase = phase.to_degrees();
        println!("LC {steps} loss={loss:.6}% phase={phase:.6} deg");
        assert!((loss - loss_ref).abs() < 1e-6);
        assert!((phase - phase_ref).abs() < 1e-6);
    }
    Ok(())
}
#[test]
fn v01_cache_trajectory_and_rejection() -> Result<()> {
    let p = CircuitPlan::new(rc(1000.))?;
    let changed = CircuitPlan::new(rc(2000.))?;
    let mut source = rc(2000.);
    source.push(Element::new(Current, "I", "0", "v", 1e-3));
    let driven = CircuitPlan::new(source)?;
    let mut cached = LinearSolver::default();
    let mut baseline = LinearSolver::new(0);
    let initial = from_storage(&p, &Storage::from([("C".into(), 1.)]), 0.)?;
    let mut s = initial.clone();
    for (plan, h, count) in [
        (&p, 0.1, 1),
        (&p, 0.01, 2),
        (&p, 0.1, 2),
        (&changed, 0.1, 3),
        (&driven, 0.1, 3),
    ] {
        let a = Stepper::new(plan, &mut cached).fixed(&s, h * T)?;
        let b = Stepper::new(plan, &mut baseline).fixed(&s, h * T)?;
        assert_eq!(a.stage, b.stage);
        assert_eq!(a.end, b.end);
        assert_eq!(cached.stats().factorizations, count);
        s = a.end;
        if h == 0.01 {
            assert!((s.x[0] - 0.895797512).abs() < 1e-9);
        }
    }
    assert_eq!(
        (cached.stats().hits, baseline.stats().factorizations),
        (7, 10)
    );
    let o = StepOptions {
        rtol: 1e-9,
        voltage_atol: 1e-11,
        ..Default::default()
    };
    s = initial;
    let mut next = T;
    let (mut accepted, mut rejected) = (0, 0);
    for boundary in [0.43 * T, T] {
        while s.time < boundary {
            accepted += 1;
            assert!(accepted < 1000);
            let h = next.min(boundary - s.time);
            let a = Stepper::new(&p, &mut cached).trial(&s, h, o)?;
            let b = Stepper::new(&p, &mut baseline).trial(&s, h, o)?;
            assert_eq!(
                (a.retries, a.step, a.error, a.suggested_step),
                (b.retries, b.step, b.error, b.suggested_step)
            );
            assert_eq!(a.second_half.end, b.second_half.end);
            s = a.second_half.end;
            assert!(s.time <= boundary);
            assert!((s.x[0] - (-s.time / T).exp()).abs() < 1e-6);
            next = a.suggested_step;
            rejected += a.retries;
        }
    }
    println!("adaptive RC accepted={accepted} rejected={rejected}");
    assert_eq!((accepted, rejected), (239, 3));
    assert_eq!(s.time, T);
    Ok(())
}
