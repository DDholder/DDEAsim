use anyhow::Result;
use ddea_kernel::{Kind::*, Mode::*, *};
use ddea_project::{Project, lock_project, prepare_project};
use serde_json::json;
use std::path::Path;

#[test]
fn igbt_only_conducts_when_enabled_and_forward_biased() -> Result<()> {
    let q = Device::new(DeviceKind::Igbt, "Q", "c", "0", "gate");
    for (high, voltage, expected_mode, expected_current) in [
        (false, 20., Off, 0.),
        (false, -20., Off, 0.),
        (true, 20., Channel, 2.),
        (true, -20., Blocking, 0.),
    ] {
        let net = Network {
            linear: vec![
                Element::new(Voltage, "V", "bus", "0", voltage),
                Element::new(R, "R", "bus", "c", 10.),
            ],
            devices: vec![q.clone()],
            ..Default::default()
        };
        let gates = Gates::from([("gate".into(), high)]);
        for seed in [Off, Blocking, Channel] {
            let state = resolve(
                &net,
                &net.initial,
                0.,
                &gates,
                vec![seed],
                ModeOptions::default(),
            )?;
            assert_eq!(state.modes, [expected_mode]);
            let observation = observe(&state.plan, &state.state, &q, expected_mode)?;
            assert!((observation.current - expected_current).abs() < 1e-12);
        }
        assert!(assemble(&net, &[Diode]).is_err());
    }
    Ok(())
}

#[test]
fn igbt_engineering_drop_and_slope_follow_the_frozen_component() -> Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/fixtures");
    let source = dir.join("buck.ddec");
    let mut document = prepare_project(&source)?["model"].clone();
    // 保留旧模型卡引用，确认它的 MOS 导通电阻与漏电不会混入 IGBT。
    document["components"] = json!([
        {"id":"Vin","type":"Voltage","p":"in","n":"0","value":12},
        {"id":"Q","type":"IGBT","p":"in","n":"out","drive":"duty",
            "model":"buck-model.json","modelLevel":"engineering",
            "saturationVoltage":1.5,"onResistance":0.25},
        {"id":"load","type":"R","p":"out","n":"0","value":5}
    ]);
    let compile = |document| {
        let snapshot = lock_project(&Project {
            source: source.clone(),
            document,
        })?;
        network_from_snapshot(&snapshot, &dir)
    };
    let high = Gates::from([("duty".into(), true)]);
    let net = compile(document.clone())?;
    let sim = Transient::with_gates(net.clone(), Default::default(), &high)?;
    let sample = sim.sample();
    assert_eq!(sample.modes, [Channel]);
    // 12 V = 1.5 V + (0.25 Ω + 5 Ω) × 2 A，IGBT 自身耗散 4 W。
    let current = sim.currents()?["Q"];
    let vce = sample.voltages["in"] - sample.voltages["out"];
    assert!((current - 2.).abs() < 1e-12);
    assert!((vce * current - 4.).abs() < 1e-12);
    let off = Transient::new(net, Default::default())?;
    assert_eq!(off.sample().modes, [Off]);
    assert_eq!(off.currents()?["Q"], 0.);
    document["components"][0]["value"] = json!(1.);
    let below = Transient::with_gates(compile(document.clone())?, Default::default(), &high)?;
    assert_eq!(below.sample().modes, [Blocking]);
    assert_eq!(below.currents()?["Q"], 0.);
    document["components"][1]["modelLevel"] = json!("ideal");
    let ideal = Transient::with_gates(compile(document.clone())?, Default::default(), &high)?;
    assert!((ideal.currents()?["Q"] - 0.2).abs() < 1e-12);
    document["components"][1]["modelLevel"] = json!("engineering");
    for key in ["saturationVoltage", "onResistance"] {
        let mut invalid = document.clone();
        invalid["components"][1][key] = json!(-1.);
        assert!(compile(invalid).is_err());
    }
    Ok(())
}

#[test]
fn igbt_releases_on_current_reversal_with_gate_still_enabled() -> Result<()> {
    let high = Gates::from([("gate".into(), true)]);
    for (forward_voltage, on_resistance) in [(0., 0.), (1.5, 0.), (1.5, 0.25)] {
        let net = Network {
            linear: vec![
                Element::new(Voltage, "V", "in", "0", 0.)
                    .with_signal(|t| 4. - (t / 1e-6 - 5.).powi(2)),
                Element::new(R, "R", "in", "a", 10.),
            ],
            devices: vec![Device {
                forward_voltage,
                on_resistance,
                ..Device::new(DeviceKind::Igbt, "Q", "a", "0", "gate")
            }],
            ..Default::default()
        };
        let mut sim = Transient::new(net, Default::default())?;
        sim.advance(5e-6, &high)?;
        assert_eq!(sim.sample().modes, [Channel]);
        let peak = (4. - forward_voltage) / (10. + on_resistance);
        assert!((sim.sample().devices["Q"].current - peak).abs() < 1e-10);
        let offset = (4. - forward_voltage).sqrt();
        assert!((sim.roots()[0].time - (5. - offset) * 1e-6).abs() < 1e-9);
        sim.advance(1e-5, &high)?;
        assert_eq!(sim.stats().roots, 2);
        assert!((sim.roots()[0].time - (5. + offset) * 1e-6).abs() < 1e-9);
        assert_eq!(sim.sample().modes, [Blocking]);
        assert_eq!(sim.sample().devices["Q"].current, 0.);
    }
    Ok(())
}

#[test]
fn device_signs_drops_and_leakage() -> Result<()> {
    let sw = Device::new(DeviceKind::Switch, "S", "x", "0", "g");
    let q = Device {
        on_resistance: 0.02,
        off_conductance: 1e-7,
        forward_voltage: 0.7,
        body_resistance: 0.05,
        ..Device::new(DeviceKind::Mosfet, "Q", "x", "0", "g")
    };
    let d = Device {
        on_resistance: 0.1,
        off_conductance: 1e-8,
        forward_voltage: 0.6,
        ..Device::new(DeviceKind::Diode, "D", "x", "0", "")
    };
    for (dev, mode, i, v, margin) in [
        (&sw, Channel, -2., 0., 0.),
        (&q, Channel, -2., -0.04, 0.),
        (&q, Channel, 2., 0.04, 0.),
        (&q, Diode, -2., -0.8, -2.),
        (&q, Diode, 1., -0.65, 1.),
        (&d, Diode, 2., 0.8, -2.),
        (&d, Diode, -1., 0.5, 1.),
    ] {
        let net = Network {
            linear: vec![Element::new(Current, "I", "0", "x", i)],
            devices: vec![dev.clone()],
            ..Default::default()
        };
        let plan = assemble(&net, &[mode])?;
        let state = from_storage(&plan, &net.initial, 0.)?;
        let obs = observe(&plan, &state, dev, mode)?;
        assert!(
            (state.x[0] - v).abs() < 1e-12
                && (obs.current - i).abs() < 1e-12
                && (obs.margin - margin).abs() < 1e-12
        );
    }
    for (dev, v, margin) in [
        (&sw, 12., 0.),
        (&q, 12., -12.7),
        (&q, -1., 0.3),
        (&d, 1., 0.4),
        (&d, -1., -1.6),
    ] {
        let net = Network {
            linear: vec![Element::new(Voltage, "V", "x", "0", v)],
            devices: vec![dev.clone()],
            ..Default::default()
        };
        let plan = assemble(&net, &[Off])?;
        let state = operating_point(&plan, 0.)?;
        let obs = observe(&plan, &state, dev, Off)?;
        assert!(
            (obs.current - v * dev.off_conductance).abs() < 1e-12
                && (state.x[plan.branch("V")?] + obs.current).abs() < 1e-12
                && (obs.margin - margin).abs() < 1e-12
        );
    }
    let net = Network {
        linear: vec![
            Element::new(Voltage, "D:Vf", "D:Vf", "0", 5.),
            Element::new(C, "C", "D:Vf", "cap", 1e-6),
            Element::new(L, "L", "cap", "x", 1e-4),
        ],
        devices: vec![d],
        initial: Storage::from([("C".into(), -2.), ("L".into(), 2.)]),
    };
    let plan = assemble(&net, &[Diode])?;
    let s = from_storage(&plan, &net.initial, 0.)?;
    assert_eq!(storage_at(&plan, &s)?, net.initial);
    assert!((s.x[plan.node("x")?.unwrap()] - 0.8).abs() < 1e-12);
    assert!(assemble(&net, &[Channel]).is_err());
    Ok(())
}
#[test]
fn cutset_recovery_and_iteration_limit() -> Result<()> {
    let mut net = Network {
        linear: vec![
            Element::new(Voltage, "Vin", "in", "0", 24.),
            Element::new(Voltage, "Vout", "out", "0", 12.),
            Element::new(L, "L", "sw", "out", 1e-4),
        ],
        devices: vec![
            Device::new(DeviceKind::Mosfet, "QH", "in", "sw", "high"),
            Device::new(DeviceKind::Mosfet, "QL", "sw", "0", "low"),
        ],
        initial: Storage::from([("L".into(), 0.)]),
    };
    let peak = Storage::from([("L".into(), 0.48)]);
    let off = Gates::new();
    let o = ModeOptions::default();
    let left = resolve(
        &net,
        &peak,
        4e-6,
        &Gates::from([("high".into(), true)]),
        vec![],
        o,
    )?;
    let right = resolve(&net, &peak, 4e-6, &off, left.modes, o)?;
    assert_eq!(right.trace[0], [Off, Off]);
    assert_eq!(right.modes, [Off, Diode]);
    assert_eq!(right.state.x[right.plan.branch("QL")?], -0.48);
    let zero = resolve(&net, &net.initial, 8e-6, &off, vec![], o)?;
    assert_eq!(zero.modes, [Off, Off]);
    assert_eq!(zero.state.x[zero.plan.node("sw")?.unwrap()], 12.);
    let reverse = resolve(
        &net,
        &Storage::from([("L".into(), -0.24)]),
        1e-5,
        &off,
        vec![Off, Channel],
        o,
    )?;
    assert_eq!(reverse.modes, [Diode, Off]);
    let short = Gates::from([("high".into(), true), ("low".into(), true)]);
    let err = resolve(&net, &net.initial, 0., &short, vec![], o)
        .err()
        .unwrap()
        .to_string();
    assert!(
        [
            "no consistent mode",
            "trace",
            "high",
            "QH",
            "QL",
            "Vin",
            "residual"
        ]
        .iter()
        .all(|s| err.contains(s))
    );
    assert!(
        resolve(
            &net,
            &peak,
            0.,
            &off,
            vec![],
            ModeOptions {
                max_iterations: 1,
                ..o
            }
        )
        .err()
        .unwrap()
        .to_string()
        .contains("limit")
    );
    for d in &mut net.devices {
        d.on_resistance = 0.02;
        d.off_conductance = 1e-7;
        d.body_resistance = 0.04;
        d.forward_voltage = 0.7;
    }
    let r = resolve(&net, &peak, 4e-6, &off, vec![], o)?;
    assert_eq!(r.modes, [Off, Diode]);
    let sw = (-0.7 + 0.04 * (24e-7 - 0.48)) / (1. + 0.04e-7);
    assert!((r.state.x[r.plan.node("sw")?.unwrap()] - sw).abs() < 1e-11);
    Ok(())
}
#[test]
fn mode_cycles_and_tolerance() -> Result<()> {
    let mut net = Network {
        linear: vec![
            Element::new(VCCS, "G", "x", "0", -1.).voltage_control("x", "0"),
            Element::new(Current, "I", "x", "0", 1.),
        ],
        devices: vec![Device::new(DeviceKind::Diode, "D1", "x", "0", "")],
        ..Default::default()
    };
    let off = Gates::new();
    let o = ModeOptions::default();
    let err = resolve(&net, &net.initial, 3., &off, vec![], o)
        .err()
        .unwrap()
        .to_string();
    assert!(
        ["cycle", "trace", "D1=Off", "D1=Diode", "residual", "t=3"]
            .iter()
            .all(|s| err.contains(s))
    );
    net.linear[0].value = 1.;
    net.linear[1].value = -5e-10;
    assert_eq!(
        resolve(&net, &net.initial, 0., &off, vec![], o)?.modes,
        [Off]
    );
    assert_eq!(
        resolve(
            &net,
            &net.initial,
            0.,
            &off,
            vec![],
            ModeOptions {
                voltage_tolerance: 0.,
                current_tolerance: 0.,
                max_iterations: 2
            }
        )?
        .modes,
        [Diode]
    );
    Ok(())
}
#[test]
fn pulse_must_conduct_and_release_inside_one_appointment() -> Result<()> {
    let net = Network {
        linear: vec![
            Element::new(Voltage, "V", "in", "0", 0.).with_signal(|t| 4. - (t / 1e-6 - 5.).powi(2)),
            Element::new(R, "R", "in", "a", 10.),
        ],
        devices: vec![Device::new(DeviceKind::Diode, "D", "a", "0", "")],
        ..Default::default()
    };
    let mut sim = Transient::new(net, Default::default())?;
    sim.advance(1e-5, &Gates::new())?;
    assert_eq!(sim.stats().roots, 2);
    assert_eq!(sim.sample().modes, [Off]);
    Ok(())
}
#[test]
fn stable_delivery_retries_and_priority() -> Result<()> {
    let net = Network {
        linear: vec![
            Element::new(R, "R", "a", "0", 1000.),
            Element::new(C, "C", "a", "0", 1e-6),
            Element::new(R, "load", "a", "b", 1000.),
        ],
        devices: vec![Device::new(DeviceKind::Switch, "S", "b", "0", "gate")],
        initial: Storage::from([("C".into(), 1.)]),
    };
    let edge = GateEdge::new(1000, "on", "gate", true);
    let mut o = SwitchOptions {
        tick_seconds: 1e-6,
        max_step: 1e-3,
        ..Default::default()
    };
    let mut frames = vec![];
    let stats = run_switching(
        &net,
        vec![edge.clone(), edge.clone()],
        1000,
        |f| frames.push(f.clone()),
        o,
    )?;
    assert!(stats.retries > 0 && stats.edges == 1 && stats.frames == frames.len());
    let last = frames.pop().unwrap();
    assert!(
        frames
            .iter()
            .all(|f| f.left.is_none() && f.edges.is_empty())
    );
    assert_eq!(last.time, 1e-3);
    assert!(last.left.unwrap().voltages["b"] > 0.36);
    assert_eq!(last.right.voltages["b"], 0.);
    o.step.max_retries = 0;
    frames.clear();
    assert!(run_switching(&net, vec![edge], 1000, |f| frames.push(f.clone()), o).is_err());
    assert_eq!(frames.len(), 1);
    let table = vec![
        GateEdge {
            priority: 1,
            ..GateEdge::new(1, "a", "gate", false)
        },
        GateEdge::new(1, "z", "gate", true),
    ];
    let stats = run_switching(
        &net,
        table,
        1,
        |f| {
            if f.sequence == 2 {
                assert_eq!(f.edges[0].id, "z");
                assert_eq!(f.microsteps, [vec![Channel], vec![Off]]);
                assert_eq!(f.right.modes, [Off]);
            }
        },
        Default::default(),
    )?;
    assert_eq!((stats.frames, stats.edges), (2, 2));
    for bad in [
        vec![
            GateEdge::new(1, "x", "gate", false),
            GateEdge::new(1, "x", "gate", true),
        ],
        vec![GateEdge::new(1, "x", "unknown", true)],
        vec![GateEdge::new(2, "x", "gate", true)],
    ] {
        assert!(run_switching(&net, bad, 1, |_| panic!("speculative frame"), o).is_err());
    }
    let mut sim = Transient::new(net, o)?;
    let start = sim.sample();
    assert!(sim.advance(1e-3, &Gates::new()).is_err());
    assert!(sim.set_resistance("R", 0.).is_err());
    assert!(sim.set_resistance("C", 1.).is_err());
    assert!(sim.advance(-1., &Gates::new()).is_err());
    assert_eq!(sim.sample(), start);
    Ok(())
}
#[test]
fn verified_project_and_invalid_network_inputs() -> Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/fixtures");
    let source = dir.join("buck.ddec");
    let snapshot = prepare_project(&source)?;
    let net = network_from_snapshot(&snapshot, &dir)?;
    assert_eq!((net.linear.len(), net.devices.len()), (4, 2));
    assert_eq!(net.initial["C1"], 12.);
    assert_eq!(net.devices[0].off_conductance, 1e-9);
    let mut tampered = snapshot.clone();
    tampered["model"]["components"][0]["value"] = json!(48);
    assert!(network_from_snapshot(&tampered, &dir).is_err());
    for (pointer, value) in [
        ("/components/1/drive", json!("unknown")),
        ("/ports/0/width", json!(2)),
        ("/ports/0/unit", json!("V")),
        ("/components/3/p", json!("  ")),
        ("/components/3/initialCurrent", json!(false)),
        ("/components/4/value", json!(0)),
        ("/components/5/value", json!(-1)),
        ("/components/5/type", json!("unknown")),
        ("/components", json!([])),
    ] {
        let mut document = snapshot["model"].clone();
        *document.pointer_mut(pointer).unwrap() = value;
        let frozen = lock_project(&Project {
            source: source.clone(),
            document,
        })?;
        assert!(network_from_snapshot(&frozen, &dir).is_err(), "{pointer}");
    }
    Ok(())
}
