//! Replay the original V02 gate vectors. Roots are expected output only.
use anyhow::Result;
use ddea_kernel::*;
use ddea_project::{prepare_project, read_json};
use std::path::Path;

fn run(net: &Network, edges: Vec<GateEdge>, stop: u64, o: SwitchOptions) -> Result<Vec<Frame>> {
    let mut trace = Vec::<Frame>::new();
    let count = edges.len();
    let stats = run_switching(
        net,
        edges,
        stop,
        |f| {
            assert_eq!(f.sequence, trace.len() + 1);
            assert!(trace.last().is_none_or(|last| last.time < f.time));
            if let Some(left) = &f.left {
                assert!((left.storage["L1"] - f.right.storage["L1"]).abs() < 1e-10);
                assert_eq!(f.microsteps.last(), Some(&f.right.modes));
            }
            trace.push(f.clone());
        },
        o,
    )?;
    assert_eq!((stats.edges, stats.frames), (count, trace.len()));
    let end = stop as f64 * o.tick_seconds;
    assert_eq!(trace.last().unwrap().time, end);
    let mut sim = Transient::new(net.clone(), o)?;
    let mut gates = Gates::new();
    for f in &trace {
        if f.edges.is_empty() && f.time != end {
            continue;
        }
        sim.advance(f.time, &gates)?;
        for e in &f.edges {
            gates.insert(e.drive.clone(), e.high);
        }
        if !f.edges.is_empty() {
            sim.advance(f.time, &gates)?;
        }
        let actual = sim.sample();
        assert_eq!(actual.modes, f.right.modes);
        for (id, v) in &f.right.storage {
            assert!((actual.storage[id] - v).abs() < 1e-10);
        }
        for (id, v) in &f.right.voltages {
            assert!((actual.voltages[id] - v).abs() < 1e-9);
        }
    }
    assert_eq!(
        (sim.stats().roots, sim.stats().retries),
        (stats.roots, stats.retries)
    );
    Ok(trace)
}
#[test]
fn v02_ideal_finite_cache_and_simultaneous_root() -> Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/kernel/fixtures");
    let vectors = read_json(dir.join("v02-vectors.json"))?;
    let snapshot = prepare_project(dir.join(vectors["project"].as_str().unwrap()))?;
    let net = network_from_snapshot(&snapshot, &dir)?;
    let stop = vectors["stopTick"].as_u64().unwrap();
    for case in vectors["cases"].as_array().unwrap() {
        let sync = case["name"] == "synchronous";
        let edges: Vec<_> = case["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                GateEdge::new(
                    e["tick"].as_u64().unwrap(),
                    e["id"].as_str().unwrap(),
                    e["drive"].as_str().unwrap(),
                    e["high"].as_bool().unwrap(),
                )
            })
            .collect();
        let o = SwitchOptions {
            tick_seconds: vectors["tickSeconds"].as_f64().unwrap(),
            ..Default::default()
        };
        let trace = run(&net, edges.clone(), stop, o)?;
        let expected = case["samples"].as_array().unwrap();
        assert_eq!(trace.len(), expected.len());
        for (f, r) in trace.iter().zip(expected) {
            let tick = r["tick"].as_u64().unwrap();
            let time = tick as f64 * o.tick_seconds;
            if let Some(id) = r["root"].as_str() {
                assert_eq!(f.roots, [id]);
                assert!(f.edges.is_empty() && (f.time - time).abs() <= 1e-9);
                assert_eq!(f.left.as_ref().unwrap().modes[1], Mode::Diode);
                assert_eq!(f.right.modes[1], Mode::Off);
            } else {
                assert_eq!(f.time, time);
                assert!(f.roots.is_empty());
            }
            assert!(f.edges.iter().all(|e| e.tick == tick));
            assert!((f.right.storage["L1"] - r["L1"].as_f64().unwrap()).abs() < 1e-10);
            assert!((f.right.voltages["sw"] - r["swRight"].as_f64().unwrap()).abs() < 1e-9);
            assert_eq!(f.left.is_some(), r.get("swLeft").is_some());
            if let Some(left) = &f.left {
                assert!((left.voltages["sw"] - r["swLeft"].as_f64().unwrap()).abs() < 1e-9);
            }
        }
        println!(
            "V02 {} peak={} end={} t2={}",
            case["name"],
            trace[1].right.storage["L1"],
            trace.last().unwrap().right.storage["L1"],
            trace[2].time
        );
        if !sync {
            let mut same = edges.clone();
            same.push(GateEdge::new(8000, "low-on", "lo", true));
            let same = run(&net, same, stop, o)?;
            assert_eq!(same.len(), 4);
            assert_eq!(same[2].time, 8000. * o.tick_seconds);
            assert_eq!(same[2].roots, ["QL"]);
            assert_eq!(same[2].edges.len(), 1);
            assert_eq!(same[2].right.modes[1], Mode::Channel);
            assert!((same[3].right.storage["L1"] + 0.24).abs() < 1e-10);
        }
        let mut finite = net.clone();
        let (r, vf, l) = (0.01f64, 0.7, 100e-6);
        for d in &mut finite.devices {
            d.on_resistance = r;
        }
        finite.devices[1].body_resistance = r;
        finite.devices[1].forward_voltage = vf;
        let peak = -12. / r * (-r * 4e-6 / l).exp_m1();
        let zero = 4e-6 + l / r * (peak * r / (12. + vf)).ln_1p();
        let end = peak * (-r * 6e-6 / l).exp() + 12. / r * (-r * 6e-6 / l).exp_m1();
        let actual = run(&finite, edges.clone(), stop, o)?;
        assert_eq!(actual.len(), trace.len());
        assert!((actual[1].right.storage["L1"] - peak).abs() < 1e-7);
        if !sync {
            assert_eq!(actual[2].roots, ["QL"]);
            assert!((actual[2].time - zero).abs() < 1e-9);
        }
        assert!(
            (actual.last().unwrap().right.storage["L1"] - if sync { end } else { 0. }).abs() < 1e-7
        );
        println!(
            "V02 finite {} peak={} end={} t2={}",
            case["name"],
            actual[1].right.storage["L1"],
            actual.last().unwrap().right.storage["L1"],
            actual[2].time
        );
        finite.devices[1].off_conductance = 1e-9;
        let on = resolve(
            &finite,
            &finite.initial,
            0.,
            &Gates::from([("hi".into(), true)]),
            vec![],
            Default::default(),
        )?;
        let leakage = observe(&on.plan, &on.state, &finite.devices[1], Mode::Off)?.current;
        assert!((leakage - 24e-9 / (1. + r * 1e-9)).abs() < 1e-18);
        let uncached = SwitchOptions {
            cache_capacity: 0,
            ..o
        };
        assert_eq!(trace, run(&net, edges.clone(), stop, uncached)?);
        for max_step in [1e-6, 1.3e-6] {
            let split = run(
                &net,
                edges.clone(),
                stop,
                SwitchOptions {
                    max_step,
                    ..uncached
                },
            )?;
            assert_eq!(
                split.iter().map(|f| f.roots.len()).sum::<usize>(),
                usize::from(!sync)
            );
            for f in split {
                if !f.roots.is_empty() {
                    assert!((f.time - 8e-6).abs() < 1e-9);
                }
                let i = if f.time <= 4e-6 {
                    f.time
                } else {
                    8e-6 - f.time
                } * 120000.;
                assert!((f.right.storage["L1"] - if sync { i } else { i.max(0.) }).abs() < 1e-10);
            }
        }
    }
    Ok(())
}
fn loaded() -> Result<Network> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/fixtures");
    network_from_snapshot(&prepare_project(dir.join("buck.ddec"))?, &dir)
}
#[test]
fn v02_loaded_buck() -> Result<()> {
    let net = loaded()?;
    let trace = run(
        &net,
        vec![
            GateEdge::new(0, "on", "duty", true),
            GateEdge::new(4000, "off", "duty", false),
        ],
        10000,
        Default::default(),
    )?;
    let last = &trace.last().unwrap().right;
    assert_eq!(trace[0].right.storage["L1"], 1.);
    assert_eq!(last.modes[1], Mode::Diode);
    assert!((last.storage["C1"] - 12.).abs() < 0.025);
    assert!((last.storage["L1"] - 0.717).abs() < 0.005);
    assert!((last.devices["Q1"].current - (24. - last.voltages["sw"]) * 1e-9).abs() < 1e-17);
    println!("P1 loaded Buck: {:?}", last.storage);
    Ok(())
}
#[test]
fn intermittent_conduction() -> Result<()> {
    let mut sim = Transient::new(loaded()?, Default::default())?;
    let off = Gates::new();
    let on = Gates::from([("duty".into(), true)]);
    for i in 1..=100 {
        sim.advance(i as f64 * 1e-7, &off)?;
    }
    assert_eq!(sim.stats().roots, 1);
    assert_eq!(sim.sample().modes[1], Mode::Off);
    for i in (100..300).step_by(10) {
        let t = (i + 1) as f64 * 1e-7;
        sim.advance(t, &on)?;
        assert!(sim.sample().storage["L1"] > 0.01);
        sim.advance(t, &off)?;
        assert_eq!(sim.sample().modes[1], Mode::Diode);
        sim.advance((i + 10) as f64 * 1e-7, &off)?;
        assert_eq!(sim.sample().modes[1], Mode::Off);
        assert!(sim.sample().storage["L1"].abs() < 1e-7);
    }
    assert_eq!(sim.stats().roots, 21);
    Ok(())
}
#[test]
fn loaded_ticks_and_transaction_rollback() -> Result<()> {
    let net = loaded()?;
    let on = Gates::from([("duty".into(), true)]);
    let off = Gates::new();
    let mut limited = Transient::new(
        net.clone(),
        SwitchOptions {
            max_step: 1e-7,
            max_steps: 1,
            ..Default::default()
        },
    )?;
    let before = limited.sample();
    assert!(limited.advance(2e-7, &on).is_err());
    assert_eq!(limited.sample(), before);
    assert_eq!((limited.stats().frames, limited.stats().edges), (1, 0));
    assert!(limited.stats().solver.requests > 0);
    limited.advance(1e-7, &off)?;
    assert!(limited.sample().storage["L1"] < 1.);
    let ticks = |count: usize, cache_capacity| -> Result<Sample> {
        let mut sim = Transient::new(
            net.clone(),
            SwitchOptions {
                cache_capacity,
                max_steps: 2,
                ..Default::default()
            },
        )?;
        for i in 0..count {
            if i == count / 4 {
                let before = sim.sample();
                sim.set_resistance("load", 6.)?;
                for (id, v) in before.storage {
                    assert!((sim.sample().storage[&id] - v).abs() < 1e-12);
                }
            }
            sim.advance((i + 1) as f64 * 1e-7, if i % 100 < 52 { &on } else { &off })?;
        }
        let s = sim.stats();
        assert_eq!((s.frames, s.edges, s.roots), (count + 1, count / 50, 0));
        assert_eq!(s.solver.hits > 0, cache_capacity > 0);
        assert_eq!(s.solver.requests, 6 * count);
        println!("{count} ticks: {s:?}");
        Ok(sim.sample())
    };
    assert_eq!(ticks(400, 4)?, ticks(400, 0)?);
    ticks(200000, 4)?;
    Ok(())
}
