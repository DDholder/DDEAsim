use anyhow::Result;
use ddea_kernel::pfc::{Checkpoint, Frame, Options, WINDOW, advance, settle};
use ddea_kernel::pfc_plant::{CYCLES_PER_LINE, Plant, State, cycle_time};
use ddea_kernel::{LinearSolver, StepOptions};

#[test]
fn checkpoint_on_zero_owns_next_edge_once() -> Result<()> {
    let p = Plant::default();
    let start = Checkpoint::cold(p)?;
    let run = |cp, n, capacity, frames: &mut Vec<Frame>| {
        advance(
            p,
            cp,
            n,
            Options::default(),
            &mut LinearSolver::new(capacity),
            |f| {
                frames.push(f);
                Ok(())
            },
        )
    };
    let (mut all, mut split) = (vec![], vec![]);
    let full = run(start, 1001, 4, &mut all)?;
    let a = run(start, 500, 4, &mut split)?;
    assert_eq!(a.counts.reversals, 0);
    let b = run(a.end, 501, 0, &mut split)?;
    assert_eq!(b.counts.reversals, 2);
    assert_eq!(full.end, b.end);
    assert_eq!(all, split);
    assert!((full.energy.input_j - a.energy.input_j - b.energy.input_j).abs() < 1e-10);
    let first = all[a.counts.accepted as usize];
    assert_eq!(first.interval.start_s, 0.01);
    assert_eq!(first.left_mode.unwrap().polarity, 1);
    assert_eq!(first.interval.polarity, -1);
    assert_eq!(first.start, a.end.state());
    let changed = Plant { load_ohm: 150. };
    assert!(
        advance(
            changed,
            a.end,
            1,
            Options::default(),
            &mut LinearSolver::default(),
            |_| panic!()
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn rejection_never_publishes_or_repeats_an_edge() -> Result<()> {
    let p = Plant::default();
    let mut options = Options {
        tolerances: StepOptions {
            rtol: 0.,
            current_atol: 1e-10,
            voltage_atol: 1e-10,
            ..Default::default()
        },
        max_step_s: 20e-6,
    };
    let mut solver = LinearSolver::default();
    let mut last = (0, 0., State::default());
    let cp = Checkpoint::cold(p)?;
    let run = advance(p, cp, 8, options, &mut solver, |f| {
        assert_eq!((f.sequence - 1, f.interval.start_s, f.start), last);
        last = (f.sequence, f.interval.end_s, f.end);
        Ok(())
    })?;
    assert!(run.counts.rejected > 0);
    assert_eq!(run.counts.switches, 17);
    assert_eq!(last, (run.counts.accepted, cycle_time(8), run.end.state()));
    options.tolerances.max_retries = 0;
    let err = advance(p, cp, 8, options, &mut solver, |_| panic!()).unwrap_err();
    assert!(err.to_string().contains("retries exhausted"));
    assert!(settle(p, 1).is_err());
    Ok(())
}

#[test]
fn v10_steady_ten_periods() -> Result<()> {
    let p = Plant::default();
    let cp = settle(p, 60)?;
    let mut solver = LinearSolver::default();
    let mut reversals = Vec::new();
    let run = advance(p, cp, WINDOW, Options::default(), &mut solver, |f| {
        let s = f.interval;
        if s.polarity != f.left_mode.unwrap().polarity {
            assert_eq!(cycle_time(f.cycle), s.start_s);
            assert!(p.line_v(s.start_s).abs() < 1e-9);
            reversals.push(f.cycle - cp.cycle());
        }
        assert!((390.0..410.0).contains(&f.end.bus_v));
        assert!(f.end.current_a.abs() < 10.);
        Ok(())
    })?;
    assert!(reversals.into_iter().eq((0..WINDOW).step_by(500)));
    assert_eq!(run.counts.switches, 20_020);
    assert_eq!(run.end.cycle(), cp.cycle() + WINDOW);
    assert!((run.end.state().bus_v - cp.state().bus_v).abs() < 1e-6);
    assert!((run.end.state().current_a - cp.state().current_a).abs() < 1e-6);
    let e = run.energy;
    assert!((e.output_j - 200.).abs() < 0.02 && (1.3..1.4).contains(&e.loss_j));
    assert!(e.stored_delta_j.abs() < 1e-6);
    assert!(e.imbalance_j().abs() < 1e-5 * e.input_j);
    assert_eq!(
        solver.stats().requests as u64,
        6 * (run.counts.accepted + run.counts.rejected)
    );
    Ok(())
}

// Continuous ODE reference with the same gate appointments and initial state,
// no TR-BDF2 stamps, stage solver, or controller. Check every accepted endpoint.
fn rk4(f: Frame, mut y: [f64; 2]) -> [f64; 2] {
    let s = f.interval;
    let q = if s.transfer {
        f64::from(s.polarity)
    } else {
        0.
    };
    let rate = |t: f64, [i, v]: [f64; 2]| {
        let u = 230. * 2_f64.sqrt() * (100. * std::f64::consts::PI * t).sin();
        [(u - 0.35 * i - q * v) / 1e-3, (q * i - v / 160.) / 680e-6]
    };
    let h = (s.end_s - s.start_s) / 4.;
    for j in 0..4 {
        let t = s.start_s + f64::from(j) * h;
        let moved = |k: [f64; 2], dt: f64| [y[0] + dt * k[0], y[1] + dt * k[1]];
        let a = rate(t, y);
        let b = rate(t + h / 2., moved(a, h / 2.));
        let c = rate(t + h / 2., moved(b, h / 2.));
        let d = rate(t + h, moved(c, h));
        for k in 0..2 {
            y[k] += h / 6. * (a[k] + 2. * b[k] + 2. * c[k] + d[k]);
        }
    }
    y
}

#[test]
fn steady_line_matches_independent_integration() -> Result<()> {
    let p = Plant::default();
    let cp = settle(p, 60)?;
    let mut previous = f64::INFINITY;
    for factor in [1., 0.5, 0.25] {
        let mut options = Options::default();
        options.max_step_s *= factor;
        options.tolerances.rtol *= factor * factor;
        options.tolerances.current_atol *= factor * factor;
        options.tolerances.voltage_atol *= factor * factor;
        let mut y = [cp.state().current_a, cp.state().bus_v];
        let mut max = [0_f64; 3];
        let run = advance(
            p,
            cp,
            CYCLES_PER_LINE,
            options,
            &mut LinearSolver::default(),
            |f| {
                y = rk4(f, y);
                for (k, x) in [f.end.current_a, f.end.bus_v].into_iter().enumerate() {
                    let diff = (x - y[k]).abs();
                    max[k] = max[k].max(diff);
                    max[2] = max[2].max(diff / (1e-6 + 1e-5 * y[k].abs()));
                }
                Ok(())
            },
        )?;
        eprintln!(
            "h={}, max [A,V,scaled]={max:?}, balance={} J",
            options.max_step_s,
            run.energy.imbalance_j()
        );
        assert!(max[0] < previous);
        previous = max[0];
        assert!(max[2] <= 1.);
    }
    Ok(())
}
