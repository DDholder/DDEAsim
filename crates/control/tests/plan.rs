use ddea_control::*;

const G1: PiConfig = PiConfig {
    kp: 0.01,
    ki: 10.,
    bias: 0.5,
    lower: 0.05,
    upper: 0.95,
};
fn event(tick: u64, sequence: u64) -> Event {
    Event {
        tick,
        microstep: 0,
        priority: 0,
        id: "tick".into(),
        sequence,
    }
}
fn block(output: &str, reference: &str, measurement: &str, config: PiConfig) -> PiBlock {
    PiBlock {
        output: output.into(),
        reference: reference.into(),
        measurement: measurement.into(),
        config,
        initial_integral: 0.,
    }
}
#[test]
fn pi_limits_and_arithmetic_rollback() -> Result<(), String> {
    for (sign, duty, recovery) in [(1., 0.95, 0.9399), (-1., 0.05, 0.0601)] {
        let mut pi = DiscretePi::new(G1, sign * 0.45)?;
        let high = pi.step(12., 12. - sign, 1e-5)?;
        assert!(high.frozen && high.duty == duty && high.integral == sign * 0.45);
        let back = pi.step(12., 12. + sign, 1e-5)?;
        assert!(!back.frozen && (back.duty - recovery).abs() < 1e-14);
    }
    let mut pi = DiscretePi::new(
        PiConfig {
            kp: 0.,
            ki: 1.,
            bias: 0.5,
            lower: 0.25,
            upper: 0.75,
        },
        0.,
    )?;
    assert!(pi.step(1., 0., 0.5)?.frozen);
    assert_eq!(pi.step(1., 0., 0.25)?.duty, 0.75);
    assert_eq!(pi.step(0., 1., 0.5)?.duty, 0.25);
    let mut reverse = DiscretePi::new(
        PiConfig {
            kp: 0.,
            ki: -1.,
            bias: 0.5,
            lower: 0.,
            upper: 1.,
        },
        1.,
    )?;
    assert!(reverse.step(0., 1., 0.25)?.frozen);
    assert_eq!(reverse.step(1., 0., 0.25)?.integral, 0.75);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(DiscretePi::new(G1, bad).is_err());
        assert!(DiscretePi::new(PiConfig { kp: bad, ..G1 }, 0.).is_err());
        assert!(
            pi.step(bad, 0., 1.).is_err()
                && pi.step(1., bad, 1.).is_err()
                && pi.step(1., 0., bad).is_err()
        );
    }
    assert!(pi.step(0., 0., -1.).is_err());
    let max = f64::MAX;
    let mut huge = DiscretePi::new(
        PiConfig {
            kp: -max,
            ki: max,
            bias: 0.,
            lower: 0.,
            upper: max,
        },
        max,
    )?;
    assert!(huge.step(1., 0., 1.).is_err());
    assert_eq!(huge.step(1., 0., 0.)?.integral, max);
    Ok(())
}

#[test]
fn clock_filter_replay_and_history() -> Result<(), String> {
    assert_eq!(
        PeriodicClock::new(10, 3)?.at(1_000_000_000_000_001)?,
        10_000_000_000_000_013
    );
    assert_eq!(PeriodicClock::new(2, 1)?.at(u64::MAX / 2)?, u64::MAX);
    assert!(PeriodicClock::new(0, 0).is_err() && PeriodicClock::new(1, 1)?.at(u64::MAX).is_err());
    let mut edge = EdgeTrigger::new("tick", Edge::Rising, false)?;
    let first = edge.sample(3, true, 1, 2)?.unwrap().event;
    assert_eq!(
        first,
        Event {
            microstep: 1,
            priority: 2,
            ..event(3, 0)
        }
    );
    assert!(edge.sample(3, false, 0, 0).is_err());
    assert!(edge.sample(4, true, 0, 0)?.is_none());
    assert!(edge.sample(5, false, 0, 0)?.is_none());
    let second = edge.sample(14, true, 0, 0)?.unwrap().event;
    let mut history = TriggerHistory::default();
    assert!(
        history
            .accept(&second, 0)
            .unwrap_err()
            .contains("missing sequence 0")
    );
    assert_eq!(history.accept(&first, 10)?, 10);
    for e in [event(3, 1), event(2, 1), event(4, 0), event(4, 2)] {
        assert!(history.accept(&e, 0).is_err());
    }
    assert_eq!(history.accept(&second, 0)?, 11);
    assert_eq!(history.accept(&event(14, 2), 0)?, 0);
    let sorted = [
        event(3, 0),
        Event {
            priority: 1,
            ..event(3, 0)
        },
        first,
        second,
    ];
    let mut other = sorted.clone();
    other.reverse();
    other.sort();
    assert_eq!(sorted, other);
    Ok(())
}

fn out(id: &str, deps: &[&str]) -> Output {
    Output {
        id: id.into(),
        dependencies: deps.iter().map(|s| (*s).to_owned()).collect(),
    }
}
#[test]
fn scc_reports_real_cycle_and_stable_order() -> Result<(), String> {
    let graph = [
        out("sink.y", &["d.y", "b.y"]),
        out("a.y", &["b.y", "src.y"]),
        out("b.y", &["c.y"]),
        out("c.y", &["a.y", "d.y"]),
        out("d.y", &["c.y", "src.y"]),
        out("src.y", &[]),
    ];
    let groups = analyze_graph(&graph)?;
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].members, [5]);
    assert_eq!(groups[1].members, [1, 2, 3, 4]);
    assert_eq!(groups[1].cycle, [1, 3, 2, 1]);
    assert_eq!(groups[2].members, [0]);
    assert!(
        compile_order(&graph)
            .unwrap_err()
            .contains("a.y -> c.y -> b.y -> a.y")
    );
    assert_eq!(
        compile_order(&[
            out("plant.y", &["pi.u"]),
            out("z.out", &[]),
            out("pi.u", &["plant.old"]),
            out("plant.old", &[])
        ])?,
        [3, 2, 0, 1]
    );
    for id in ["", "out", ".out", "a.", "a..out", "a. "] {
        assert!(compile_order(&[out(id, &[])]).is_err());
    }
    assert!(
        compile_order(&[out("x.y", &["x.y"])])
            .unwrap_err()
            .contains("x.y -> x.y")
    );
    assert!(compile_order(&[out("x.y", &["x.z"])]).is_err());
    assert!(compile_order(&[out("x.y", &["x.z", "x.z"]), out("x.z", &[])]).is_err());
    assert!(compile_order(&[out("x.y", &[]), out("x.y", &[])]).is_err());
    Ok(())
}

#[test]
fn plan_failure_does_not_advance_upstream_pi() -> Result<(), String> {
    let trigger = Trigger {
        id: "tick".into(),
        tick_seconds: 1e-6,
        clock: Some(PeriodicClock::new(10, 0)?),
    };
    let blocks = vec![
        block(
            "out.y",
            "pi.duty",
            "bad.x",
            PiConfig {
                kp: 2.,
                ki: 0.,
                bias: 0.,
                lower: -5.,
                upper: 5.,
            },
        ),
        block("pi.duty", "ref.v", "adc.v", G1),
    ];
    let plan = ControlPlan::new(
        trigger,
        vec!["ref.v".into(), "adc.v".into(), "bad.x".into()],
        blocks,
        vec![],
    )?;
    let mut run = plan.start();
    let input = |x| {
        Signals::from([
            ("ref.v".into(), 12.),
            ("adc.v".into(), 11.),
            ("bad.x".into(), x),
        ])
    };
    assert!(run.accept(event(1, 0), input(0.)).is_err());
    assert!(run.accept(event(0, 0), Signals::new()).is_err());
    assert!(run.accept(event(0, 0), input(f64::MAX)).is_err());
    let f = run.accept(event(0, 0), input(0.))?;
    assert!((f.values["out.y"] - 1.0202).abs() < 1e-14);
    assert_eq!(plan.start().accept(event(0, 0), input(0.))?, f);
    assert!(run.accept(event(0, 0), input(0.)).is_err());
    assert!((run.accept(event(10, 1), input(0.))?.pi["pi.duty"].duty - 0.5102).abs() < 1e-14);
    Ok(())
}

#[test]
fn edge_driven_delay_feedback() -> Result<(), String> {
    let trigger = Trigger {
        id: "tick".into(),
        tick_seconds: 1e-6,
        clock: None,
    };
    let pi = block(
        "pi.out",
        "src.ref",
        "delay.old",
        PiConfig {
            kp: 1.,
            ki: 0.,
            bias: 0.,
            lower: -2.,
            upper: 2.,
        },
    );
    let delay = UnitDelay {
        output: "delay.old".into(),
        input: "pi.out".into(),
        initial: 0.25,
    };
    let plan = ControlPlan::new(trigger, vec!["src.ref".into()], vec![pi], vec![delay])?;
    assert_eq!(plan.order()[0].id, "delay.old");
    let mut run = plan.start();
    for (e, dt, y) in [(event(5, 0), 0., 0.75), (event(18, 1), 13. * 1e-6, 0.25)] {
        let f = run.accept(e, [("src.ref".into(), 1.)].into())?;
        assert_eq!((f.dt, f.values["pi.out"]), (dt, y));
    }
    Ok(())
}
