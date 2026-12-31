//! 用解析直流值、分段恒功率和 K3 的求值次序核对器件热损耗与能量表。
use anyhow::Result;
use ddea_kernel::{Device, DeviceKind, Element, Gates, Kind, Network, SwitchOptions, Transient};

fn options() -> SwitchOptions {
    SwitchOptions {
        max_step: 1.,
        ..Default::default()
    }
}

#[test]
fn high_side_loss_preserves_the_small_drop_but_external_meter_keeps_its_wiring() -> Result<()> {
    // 500 V 母线上串入 10 mΩ 通道，恒流源强制 1 µA，解析压降只有 10 nV。
    let mut device = Device::new(DeviceKind::Mosfet, "Q", "bus", "out", "g");
    device.on_resistance = 0.01;
    let net = Network {
        linear: vec![
            Element::new(Kind::Voltage, "U", "bus", "0", 500.),
            Element::new(Kind::Current, "I", "out", "0", 1e-6),
        ],
        devices: vec![device],
        ..Default::default()
    };
    let gates = Gates::from([("g".into(), true)]);
    let mut sim = Transient::with_gates(net, options(), &gates)?;
    sim.enable_power_meter()?;
    sim.measure_port_energy("source", "Q", "bus", "0")?;
    sim.advance(1., &gates)?;
    let v = &sim.settled().voltages;
    let old = (v["bus"] - v["out"]) * sim.currents()?["Q"];
    let reference = 1e-14;
    let loss = sim.power_readings()?["Q"].dissipated;
    println!(
        "高边导通热损耗绝对误差，K3 公式 {:.12e} W，K4 {:.12e} W",
        (old - reference).abs(),
        (loss.watts - reference).abs()
    );
    assert!((old - reference).abs() > 1e-22);
    assert!((loss.watts - reference).abs() < 1e-28);
    assert!((loss.joules - reference).abs() < 1e-28);
    assert!((sim.terminal_energy("source")? - 5e-4).abs() < 1e-17);
    Ok(())
}

#[test]
fn gate_edges_split_the_energy_interval_exactly() -> Result<()> {
    // 5 V 电源，外部电阻 1 Ω，导通电阻 0.25 Ω。开通期间器件耗散 4 W。
    let mut d = Device::new(DeviceKind::Switch, "Q", "a", "0", "g");
    d.on_resistance = 0.25;
    let net = Network {
        linear: vec![
            Element::new(Kind::Voltage, "U", "bus", "0", 5.),
            Element::new(Kind::R, "R", "bus", "a", 1.),
        ],
        devices: vec![d],
        ..Default::default()
    };
    let mut sim = Transient::new(net, options())?;
    sim.enable_power_meter()?;
    sim.measure_energy("Q", "a", "0")?;
    let on = Gates::from([("g".into(), true)]);
    let off = Gates::from([("g".into(), false)]);
    sim.advance(0.25, &off)?;
    sim.advance(0.25, &on)?;
    assert_eq!(sim.terminal_energy("Q")?, 0.);
    sim.advance(0.75, &on)?;
    sim.advance(0.75, &off)?;
    sim.advance(1., &off)?;
    let heat = sim.power_readings()?["Q"].dissipated;
    assert_eq!(heat.watts, 0.);
    assert!((heat.joules - 2.).abs() < 1e-13);
    assert!((sim.terminal_energy("Q")? - 2.).abs() < 1e-13);
    Ok(())
}

#[test]
fn heat_uses_the_conducting_path_and_off_state_leakage() -> Result<()> {
    use DeviceKind::*;
    // 1 Ω 串联负载。二极管、IGBT 及体二极管均为 0.5 V + 0.125 Ω × 4 A。
    // MOS 通道反向导通则仅有 0.25 Ω。关断及正向阻断按漏电导计算。
    for (kind, bus, gate, expected) in [
        (Diode, 5., false, 4.),
        (Igbt, 5., true, 4.),
        (Mosfet, -5., false, 4.),
        (Mosfet, -5., true, 4.),
        (Switch, 5., true, 0.),
        (Switch, 5., false, 4.),
        (Igbt, 0.25, true, 0.01),
    ] {
        let mut d = Device::new(kind, "Q", "a", "0", if kind == Diode { "" } else { "g" });
        d.forward_voltage = 0.5;
        d.on_resistance = match kind {
            Mosfet => 0.25,
            Switch => 0.,
            _ => 0.125,
        };
        d.body_resistance = 0.125;
        d.off_conductance = 0.25;
        let net = Network {
            linear: vec![
                Element::new(Kind::Voltage, "U", "bus", "0", bus),
                Element::new(Kind::R, "R", "bus", "a", 1.),
            ],
            devices: vec![d],
            ..Default::default()
        };
        let gates = if kind == Diode {
            Gates::new()
        } else {
            Gates::from([("g".into(), gate)])
        };
        let mut sim = Transient::with_gates(net, options(), &gates)?;
        sim.enable_power_meter()?;
        sim.advance(0.5, &gates)?;
        let readings = sim.power_readings()?;
        let heat = readings["Q"].dissipated;
        assert!((heat.watts - expected).abs() < 1e-13, "{kind:?} {heat:?}");
        assert!((heat.joules - expected * 0.5).abs() < 1e-13);
        let balance = readings["U"].supplied.joules - readings["R"].dissipated.joules - heat.joules;
        assert!(balance.abs() < 1e-13);
    }
    Ok(())
}

#[test]
fn tiny_energy_survives_reversal_and_failed_advance() -> Result<()> {
    // 1 V 理想电压源并联恒流源。每段恰为 1 s，断点两侧独立积分。
    let net = Network {
        linear: vec![
            Element::new(Kind::Voltage, "U", "a", "0", 1.),
            Element::new(Kind::Current, "I", "a", "0", 1.),
        ],
        ..Default::default()
    };
    let gates = Gates::new();
    let mut sim = Transient::new(
        net,
        SwitchOptions {
            max_steps: 1,
            ..options()
        },
    )?;
    sim.enable_power_meter()?;
    sim.measure_energy("I", "a", "0")?;
    let tiny = 2_f64.powi(-56);
    let reference = 64. * tiny;
    let mut old = 0.;
    for i in 0..66 {
        let watts = match i {
            0 => 1.,
            65 => -1.,
            _ => tiny,
        };
        sim.set_values([("I", Kind::Current, watts)])?;
        if i == 64 {
            // 第一个子步已进行能量积分，第二个子步会因预算不足而失败。
            let before = sim.terminal_energy("I")?;
            assert!(sim.advance(66., &gates).is_err());
            assert_eq!(sim.time(), 64.);
            assert_eq!(sim.terminal_energy("I")?, before);
            assert_eq!(sim.power_readings()?["U"].supplied.joules, before);
        }
        sim.advance(f64::from(i + 1), &gates)?;
        for weight in [1. / 6., 4. / 6., 1. / 6.] {
            old += weight * watts;
        }
    }
    println!(
        "回馈抵消后净能量绝对误差，K3 公式 {:.12e} J，K4 {:.12e} J",
        (old - reference).abs(),
        (sim.terminal_energy("I")? - reference).abs()
    );
    assert!((old - reference).abs() > 0.5 * reference);
    assert!((sim.terminal_energy("I")? - reference).abs() < 1e-28);
    let readings = sim.power_readings()?;
    assert!((readings["U"].supplied.joules - reference).abs() < 1e-28);
    assert!((readings["I"].supplied.joules + reference).abs() < 1e-28);
    Ok(())
}
