//! 用始终搜索自然换流的固定门极表，对照增量求解器的提前排除逻辑。
use anyhow::Result;
use ddea_kernel::{
    Device, DeviceKind, Element, GateEdge, Gates,
    Kind::{C, Current, L, R, Voltage},
    Mode, Network, Storage, SwitchOptions, Transient, run_switching,
};

fn buck(load: f64, current: f64) -> Network {
    Network {
        linear: vec![
            Element::new(Voltage, "Vin", "src", "0", 24.),
            Element::new(R, "Ri", "src", "in", 1.),
            Element::new(R, "ESRin", "in", "cin", 0.1),
            Element::new(C, "Cin", "cin", "0", 220e-6),
            Element::new(R, "DCR", "sw", "l", 0.1),
            Element::new(L, "L1", "l", "out", 500e-6),
            Element::new(R, "ESR", "out", "c", 0.1),
            Element::new(C, "C1", "c", "0", 30e-6),
            Element::new(R, "load", "out", "0", load),
        ],
        devices: vec![
            Device::new(DeviceKind::Igbt, "Q1", "in", "sw", "gate"),
            Device {
                on_resistance: 0.01,
                forward_voltage: 0.7,
                ..Device::new(DeviceKind::Diode, "D1", "0", "sw", "")
            },
        ],
        initial: Storage::from([
            ("Cin".into(), 24.),
            ("C1".into(), 12.),
            ("L1".into(), current),
        ]),
    }
}

fn compare_cycle(net: Network, off_tick: u64, discontinuous: bool) -> Result<()> {
    let options = SwitchOptions {
        tick_seconds: 1e-7,
        max_step: 1e-7,
        ..Default::default()
    };
    let edges = vec![
        GateEdge::new(0, "on", "gate", true),
        GateEdge::new(off_tick, "off", "gate", false),
    ];
    let mut trace = Vec::new();
    let reference = run_switching(&net, edges, 100, |frame| trace.push(frame.clone()), options)?;
    let high = Gates::from([("gate".into(), true)]);
    let low = Gates::new();
    let mut sim = Transient::with_gates(net, options, &high)?;
    assert_eq!(sim.sample(), trace[0].right);
    let edge = trace
        .iter()
        .find(|f| f.sequence > 1 && !f.edges.is_empty())
        .unwrap();
    let off = off_tick as f64 * options.tick_seconds;
    sim.advance(off, &high)?;
    assert_eq!(sim.sample().modes, [Mode::Channel, Mode::Off]);
    assert_eq!(&sim.sample(), edge.left.as_ref().unwrap());
    sim.advance(off, &low)?;
    assert_eq!(sim.sample().modes, [Mode::Off, Mode::Diode]);
    assert_eq!(sim.sample(), edge.right);

    // 只提供门极边沿和周期终点，不能用参考根时刻切分被测路径。
    sim.advance(100. * options.tick_seconds, &low)?;
    assert_eq!(sim.sample(), trace.last().unwrap().right);
    // 初始高电平在增量路径中由构造函数设置。
    assert_eq!(sim.stats().edges + 1, reference.edges);
    assert!(
        sim.stats().solver.requests < reference.solver.requests,
        "增量求解和全查求解请求数分别为 {} 和 {}",
        sim.stats().solver.requests,
        reference.solver.requests
    );
    assert_eq!(sim.stats().roots, reference.roots);
    assert_eq!(sim.roots().len(), usize::from(discontinuous));
    if discontinuous {
        let expected = trace.iter().find(|f| !f.roots.is_empty()).unwrap();
        let root = &sim.roots()[0];
        assert_eq!(expected.roots, ["D1"]);
        assert_eq!(root.id, "D1");
        assert_eq!((root.before, root.after), (Mode::Diode, Mode::Off));
        assert!((root.time - expected.time).abs() <= options.roots.time_tolerance);
        assert_eq!(
            root.left,
            expected.left.as_ref().unwrap().devices["D1"].current
        );
        assert_eq!(root.right, expected.right.devices["D1"].current);
        assert_eq!(sim.sample().modes, [Mode::Off, Mode::Off]);
        assert!(sim.currents()?["L1"].abs() < 1e-10);
    } else {
        assert_eq!(sim.sample().modes, [Mode::Off, Mode::Diode]);
        assert!(sim.currents()?["L1"] > 1.);
    }
    Ok(())
}

#[test]
fn igbt_buck_matches_full_search_in_dcm_and_ccm() -> Result<()> {
    compare_cycle(buck(240., 0.), 46, true)?;
    compare_cycle(buck(10., 1.2), 54, false)
}

#[test]
fn floating_inductor_does_not_hide_diode_turn_on() -> Result<()> {
    // 全关断时电感电流恒为零，开关节点跟随输出。恒流负载使输出越过二极管阈值。
    let mut net = buck(240., 0.);
    net.initial.insert("C1".into(), -0.55);
    net.linear
        .push(Element::new(Current, "sink", "out", "0", 1.));
    let mut sim = Transient::new(net, Default::default())?;
    let low = Gates::new();
    assert_eq!(sim.sample().modes, [Mode::Off, Mode::Off]);
    let tau = (240. + 0.1) * 30e-6;
    let v0 = (-0.55 - 0.1) * 240. / 240.1;
    let expected = tau * f64::ln((v0 + 240.) / (240. - 0.7));
    sim.advance(1e-7, &low)?;
    // 首段仍远离导通阈值。一个整步加两个半步，无需额外寻根试探。
    assert_eq!(sim.stats().solver.requests, 6);
    let voltage = (v0 + 240.) * f64::exp(-1e-7 / tau) - 240.;
    assert!((sim.sample().voltages["sw"] - voltage).abs() < 1e-10);
    sim.advance(3e-6, &low)?;
    assert_eq!(sim.roots().len(), 1);
    let root = &sim.roots()[0];
    assert_eq!((root.before, root.after), (Mode::Off, Mode::Diode));
    assert!((root.time - expected).abs() < 1e-12);
    assert!(sim.currents()?["D1"] > 0.);
    Ok(())
}

#[test]
fn boost_with_body_diode_matches_full_search() -> Result<()> {
    let net = Network {
        linear: vec![
            Element::new(Voltage, "Vin", "in", "0", 12.),
            Element::new(L, "L1", "in", "sw", 100e-6),
            Element::new(Voltage, "Vout", "out", "0", 24.),
        ],
        devices: vec![
            Device {
                on_resistance: 0.02,
                forward_voltage: 0.7,
                ..Device::new(DeviceKind::Mosfet, "Q1", "sw", "0", "gate")
            },
            Device::new(DeviceKind::Diode, "D1", "sw", "out", ""),
        ],
        initial: Storage::from([("L1".into(), 0.)]),
    };
    compare_cycle(net, 37, true)
}

#[test]
fn varying_source_finds_both_interior_crossings() -> Result<()> {
    // 两端电压均低于阈值，只有步内的 3.5～6.5 µs 导通。
    let net = Network {
        linear: vec![
            Element::new(Voltage, "V", "in", "0", 0.)
                .with_signal(|t| 2. - ((t * 1e6 - 5.) / 1.5).powi(2)),
            Element::new(R, "R", "in", "a", 10.),
        ],
        devices: vec![Device {
            forward_voltage: 1.,
            ..Device::new(DeviceKind::Diode, "D1", "a", "0", "")
        }],
        ..Default::default()
    };
    let mut sim = Transient::new(net, Default::default())?;
    sim.advance(10e-6, &Gates::new())?;
    assert_eq!(sim.roots().len(), 2);
    for (root, (time, after)) in sim
        .roots()
        .iter()
        .zip([(3.5e-6, Mode::Diode), (6.5e-6, Mode::Off)])
    {
        assert_eq!(root.after, after);
        assert!((root.time - time).abs() < 1e-12);
    }
    Ok(())
}
