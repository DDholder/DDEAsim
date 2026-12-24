use anyhow::Result;
use ddea_kernel::{BridgeGate::*, Kind::*, *};

const TICK: f64 = 1. / 1_048_576.;

#[test]
fn variable_periods_preserve_dead_time_and_stop_before_final_edge() -> Result<()> {
    assert!(pfm_edges(&[])?.is_empty());
    let edges = pfm_edges(&[(131072., TICK), (65536., 2. * TICK), (262144., 0.)])?;
    assert_eq!(edges.len(), 12);
    let ticks = [0., 1., 4., 5., 8., 10., 16., 18., 24., 24., 26., 26.];
    for (i, e) in edges.iter().enumerate() {
        assert_eq!(e.time, ticks[i] * TICK);
        assert_eq!(e.gate, [Off, High, Off, Low][i % 4]);
        assert_eq!(e.version, (1 + i / 4) as u64);
        assert_eq!(e.cycle_end, [8., 24., 28.][i / 4] * TICK);
        assert_eq!(e.dead_time_start, (i % 2 == 1).then(|| edges[i - 1].time));
    }
    Ok(())
}

#[test]
fn replacing_a_load_cancels_even_coincident_edges_without_advancing_time() -> Result<()> {
    let mut timer = PfmSchedule::default();
    timer.load(2., 0.0625)?;
    for edge in timer.pending().to_vec() {
        assert!(timer.commit(edge, edge.time)?);
    }
    timer.load(1., 0.125)?;
    let obsolete = timer.pending().to_vec();
    timer.load(4., 0.03125)?;
    let coincident = timer.pending().to_vec();
    timer.load(4., 0.03125)?;
    let current = timer.pending().to_vec();
    assert_eq!((current[0].time, current[0].cycle_end), (0.5, 0.75));
    assert!(timer.load(4., 0.125).is_err());
    assert_eq!(timer.pending(), current);
    for stale in obsolete {
        assert!(!timer.commit(stale, stale.time)?);
    }
    for (old, new) in coincident.into_iter().zip(current) {
        assert_eq!(old.time, new.time);
        assert_ne!(old.version, new.version);
        assert!(!timer.commit(old, old.time)?);
        assert_eq!(timer.pending().first(), Some(&new));
        assert!(timer.commit(new, new.time)?);
        assert!(timer.commit(new, new.time).is_err());
    }
    assert!(timer.pending().is_empty());
    timer.load(8., 0.)?;
    assert_eq!(timer.pending()[0].time, 0.75);
    Ok(())
}

#[test]
fn retries_and_earlier_acceptance_do_not_consume_the_next_gate() -> Result<()> {
    let mut timer = PfmSchedule::default();
    timer.load(1., 0.25)?;
    let off = timer.pending()[0];
    assert!(timer.commit(off, 0.)?);
    assert!(timer.load(2., 0.125).is_err());
    let high = timer.pending()[0];
    let plan = CircuitPlan::new(vec![
        Element::new(C, "C", "x", "0", 1.),
        Element::new(R, "R", "x", "0", 1.),
    ])?;
    let initial = from_storage(&plan, &Storage::from([("C".into(), 1.)]), 0.)?;
    let mut solver = LinearSolver::default();
    let mut stepper = Stepper::new(&plan, &mut solver);
    let step = StepOptions {
        rtol: 1e-6,
        ..Default::default()
    };
    assert!(
        stepper
            .trial(
                &initial,
                high.time,
                StepOptions {
                    max_retries: 0,
                    ..step
                }
            )
            .is_err()
    );
    assert_eq!(timer.pending()[0], high);
    let trial = stepper.trial(&initial, high.time, step)?;
    assert!(trial.retries > 0 && trial.second_half.end.time < high.time);
    assert!(!timer.commit(high, trial.second_half.end.time)?);
    assert!(!timer.commit(high, high.time.next_down())?);
    assert!(timer.commit(high, high.time.next_up()).is_err());
    assert!(timer.commit(high, f64::NAN).is_err());
    let later = timer.pending()[1];
    assert!(timer.commit(later, later.time).is_err());
    assert_eq!(timer.pending()[0], high);
    assert!(timer.commit(high, high.time)?);
    assert_eq!(timer.pending()[0], later);
    Ok(())
}

#[test]
fn turn_on_uses_physical_left_not_the_driven_voltage_or_a_dead_time_microstep() -> Result<()> {
    // Divider biases the undriven node at 6 V. Either ideal switch forces its
    // own Vds to zero on the right, a false positive for soft switching.
    let net = Network {
        linear: vec![
            Element::new(Voltage, "V", "bus", "0", 12.),
            Element::new(R, "Rh", "bus", "sw", 10.),
            Element::new(R, "Rl", "sw", "0", 10.),
        ],
        devices: vec![
            Device::new(DeviceKind::Switch, "H", "bus", "sw", "high"),
            Device::new(DeviceKind::Switch, "L", "sw", "0", "low"),
        ],
        ..Default::default()
    };
    let edges = pfm_edges(&[(131072., TICK), (131072., 0.)])?;
    let gates = edges
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let drive = if matches!(i % 4, 1 | 2) {
                "high"
            } else {
                "low"
            };
            let mut g = GateEdge::new(
                (e.time / TICK) as u64,
                &format!("edge{i}"),
                drive,
                e.gate != Off,
            );
            g.priority = i as u32;
            g
        })
        .collect();
    let mut frames = vec![];
    run_switching(
        &net,
        gates,
        16,
        |f| frames.push(f.clone()),
        SwitchOptions {
            tick_seconds: TICK,
            ..Default::default()
        },
    )?;
    for (i, e) in edges.iter().enumerate() {
        let frame = frames.iter().find(|f| f.time == e.time).unwrap();
        if e.gate == Off {
            assert!(e.pre_turn_on(frame)?.is_none());
            continue;
        }
        let vds = |s: &Sample| {
            if e.gate == High {
                12. - s.voltages["sw"]
            } else {
                s.voltages["sw"]
            }
        };
        let left = e.pre_turn_on(frame)?.unwrap();
        assert_eq!(vds(left), if i < 4 { 6. } else { 12. });
        assert_eq!(vds(&frame.right), 0.);
        assert!(e.pre_turn_on(&frames[0]).is_err());
        assert!(
            e.pre_turn_on(&Frame {
                time: e.time,
                ..Default::default()
            })
            .is_err()
        );
    }
    Ok(())
}

#[test]
fn invalid_or_unresolvable_times_are_not_silently_coalesced() {
    for f in [f64::NAN, f64::INFINITY, -1., 0., f64::from_bits(1)] {
        assert!(pfm_edges(&[(f, 0.)]).is_err());
    }
    for td in [f64::NAN, f64::INFINITY, -0.1, 0.5, 0.51, 1e-30] {
        assert!(pfm_edges(&[(1., td)]).is_err());
    }
    assert!(pfm_edges(&[(1., 0.), (1e20, 0.)]).is_err());
    assert!(pfm_edges(&[(1e-308, 0.); 2]).is_err());
}

#[test]
fn repeated_clock_does_not_drift() -> Result<()> {
    let table = vec![(100_000., 100e-9); 10_000];
    let edges = pfm_edges(&table)?;
    for (i, cycle) in edges.chunks_exact(4).enumerate() {
        assert_eq!(cycle[0].time, i as f64 * 1e-5);
        assert_eq!(cycle[3].cycle_end, (i + 1) as f64 * 1e-5);
    }
    Ok(())
}
