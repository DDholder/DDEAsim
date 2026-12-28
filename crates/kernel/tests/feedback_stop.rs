//! UC21 用真实门极、方向和监视器检查截停后的下一段轨迹。
use anyhow::Result;
use ddea_kernel::{
    Direction, Element, Gates, Kind, Mode, Monitor, Network, Threshold, Transient,
    network_from_snapshot,
};
use ddea_project::prepare_project;
use std::path::Path;

#[test]
fn uc23_resolve_off_diode_preserves_inductor_under_leakage() -> Result<()> {
    use ddea_kernel::{Device, DeviceKind, resolve};
    let mut high = Device::new(DeviceKind::Switch, "Q1", "in", "sw", "duty");
    high.on_resistance = 0.01;
    high.off_conductance = 1e-9;
    let mut free = Device::new(DeviceKind::Diode, "D1", "0", "sw", "");
    free.on_resistance = 0.01;
    free.forward_voltage = 0.7;
    let net = Network {
        linear: vec![
            Element::new(Kind::L, "L1", "sw", "out", 1e-4),
            Element::new(Kind::Voltage, "Vin", "in", "0", 24.),
            Element::new(Kind::Voltage, "clamp", "out", "0", 12.),
            Element::new(Kind::R, "load", "out", "0", 12.),
        ],
        devices: vec![free, high],
        ..Default::default()
    };
    let current = 2.4699999997147146e-8;
    let values = std::collections::BTreeMap::from([("L1".to_owned(), current)]);
    let modes = vec![Mode::Off, Mode::Off];
    let plan = ddea_kernel::assemble(&net, &modes)?;
    let state = ddea_kernel::from_storage(&plan, &values, 0.)?;
    near(state.x[plan.branch("L1")?], current, 1e-22);
    near(
        state.x[plan.node("sw")?.unwrap()],
        24. - current / 1e-9,
        1e-12,
    );
    let point = resolve(
        &net,
        &values,
        0.,
        &Gates::new(),
        modes.clone(),
        Default::default(),
    )?;
    assert_eq!(point.modes, modes);
    Ok(())
}

fn buck() -> Result<Transient> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/kernel/fixtures");
    let snapshot = prepare_project(root.join("v02.ddec"))?;
    let net = network_from_snapshot(&snapshot, &root)?;
    Transient::new(net, Default::default())
}

fn drive(hi: bool, lo: bool) -> Gates {
    Gates::from([("hi".into(), hi), ("lo".into(), lo)])
}

fn near(x: f64, v: f64, eps: f64) {
    assert!((x - v).abs() <= eps, "实测 {x} 与参考 {v} 相差超过 {eps}");
}

#[test]
fn uc21_first_natural_root_and_bidirectional_buck() -> Result<()> {
    for synchronous in [false, true] {
        let mut plant = buck()?;
        let peak = plant.advance_until(4e-6, &drive(true, false), &[])?;
        assert!(peak.left.is_none() && peak.hits.is_empty());
        near(plant.sample().storage["L1"], 0.48, 1e-10);
        let off = drive(false, synchronous);
        let stop = plant.advance_until(10e-6, &off, &[])?;
        if synchronous {
            assert!(stop.left.is_none() && plant.roots().is_empty());
            near(plant.sample().storage["L1"], -0.24, 1e-10);
        } else {
            near(stop.time, 8e-6, 1e-9);
            near(stop.left_currents.unwrap()["L1"], 0., 1e-10);
            let left = stop.left.unwrap();
            assert_eq!(left.modes[1], Mode::Diode);
            assert_eq!(plant.sample().modes[1], Mode::Off);
            assert_eq!(plant.roots()[0].id, "QL");
            near(left.voltages["sw"], 0., 1e-9);
            near(plant.sample().voltages["sw"], 12., 1e-9);
            let end = plant.advance_until(10e-6, &off, &[])?;
            assert!(end.left.is_none() && plant.roots().is_empty());
            near(plant.sample().storage["L1"], 0., 1e-10);
        }
        assert_eq!(plant.time(), 10e-6);
    }
    Ok(())
}

fn current(id: &str, threshold: f64) -> Threshold {
    Threshold {
        id: id.into(),
        quantity: Monitor::Current {
            component: "L1".into(),
            sign: 1.,
        },
        threshold,
        direction: Direction::Rising,
    }
}

#[test]
fn uc21_earliest_threshold_changes_the_subsequent_interval() -> Result<()> {
    let mut plant = buck()?;
    plant.enable_power_meter()?;
    let trip = plant.advance_until(
        4e-6,
        &drive(true, false),
        &[current("late", 0.4), current("limit", 0.25)],
    )?;
    near(trip.time, 0.25 / 120000., trip.time_tolerance);
    assert_eq!(trip.hits.len(), 1);
    assert_eq!(trip.hits[0].id, "limit");
    near(trip.hits[0].left, 0.25, 1e-10);
    near(trip.left_currents.unwrap()["Vin"], -0.25, 1e-10);
    near(trip.left.unwrap().storage["L1"], 0.25, 1e-10);
    assert!(plant.roots().is_empty());
    // 不到原定的 4 µs 就封波。之后只剩续流，实际过零落在 4.167 µs 左右。
    let off = drive(false, false);
    let zero = Threshold {
        direction: Direction::Falling,
        ..current("zero", 0.)
    };
    let stop = plant.advance_until(10e-6, &off, &[zero])?;
    near(stop.time, 0.5 / 120000., 1e-12);
    assert_eq!(stop.hits[0].id, "zero");
    assert_eq!(plant.roots()[0].id, "QL");
    assert_eq!(plant.stats().roots, 1);
    plant.advance_until(10e-6, &off, &[])?;
    near(plant.sample().storage["L1"], 0., 1e-10);
    near(
        plant.power_readings()?["Vin"].supplied.joules,
        24. * 0.125 * trip.time,
        1e-14,
    );
    Ok(())
}

#[test]
fn uc21_one_step_double_crossing_and_reverse_current() -> Result<()> {
    // 两端值均为负，中间高于阈值。驱动与自然换流排除界都不能跳过独立比较器。
    let net = Network {
        linear: vec![
            Element::new(Kind::Voltage, "s", "a", "0", 0.)
                .with_signal(|t| 4. - (t / 1e-6 - 5.).powi(2)),
            Element::new(Kind::R, "r", "a", "0", 2.),
        ],
        ..Default::default()
    };
    let mut plant = Transient::new(net, Default::default())?;
    let gates = Gates::new();
    let voltage = Threshold {
        id: "trip".into(),
        quantity: Monitor::Voltage {
            p: "a".into(),
            n: "0".into(),
        },
        direction: Direction::Rising,
        threshold: 0.,
    };
    let first = plant.advance_until(10e-6, &gates, &[voltage])?;
    near(first.time, 3e-6, first.time_tolerance);
    assert_eq!(first.hits.len(), 1);
    let current = Threshold {
        id: "release".into(),
        quantity: Monitor::Current {
            component: "r".into(),
            sign: -1.,
        },
        direction: Direction::Rising,
        threshold: 0.5,
    };
    let second = plant.advance_until(10e-6, &gates, &[current])?;
    near(
        second.time,
        (5. + 5_f64.sqrt()) * 1e-6,
        second.time_tolerance,
    );
    near(second.hits[0].left, 0.5, 1e-10);
    near(second.left_currents.unwrap()["r"], -0.5, 1e-10);
    assert!(plant.advance_until(10e-6, &gates, &[])?.hits.is_empty());
    Ok(())
}

#[test]
fn uc21_left_current_comes_from_the_same_stage_as_the_voltage_trip() -> Result<()> {
    let net = Network {
        linear: vec![
            Element::new(Kind::Voltage, "ref", "in", "0", 1.),
            Element::new(Kind::R, "load", "in", "out", 1.),
            Element::new(Kind::C, "storage", "out", "0", 1e-6),
        ],
        initial: [("storage".into(), 0.)].into(),
        ..Default::default()
    };
    let mut plant = Transient::new(net, Default::default())?;
    let limit = Threshold {
        id: "half".into(),
        quantity: Monitor::Voltage {
            p: "out".into(),
            n: "0".into(),
        },
        direction: Direction::Rising,
        threshold: 0.5,
    };
    let stop = plant.advance_until(2e-6, &Gates::new(), &[limit])?;
    near(stop.time, 1e-6 * std::f64::consts::LN_2, 2e-10);
    near(stop.left.unwrap().storage["storage"], 0.5, 1e-10);
    let currents = stop.left_currents.unwrap();
    near(currents["load"], 0.5, 1e-10);
    near(currents["storage"], currents["load"], 1e-12);
    Ok(())
}

#[test]
fn uc21_near_threshold_at_a_substep_is_still_armed() -> Result<()> {
    // 前一子步结束时距阈值仅 5e-11 V，尚未触发，不能按已经消费的自然根处理。
    let crossing = 0.50000000005;
    let net = Network {
        linear: vec![Element::new(Kind::Voltage, "ramp", "a", "0", 0.).with_signal(|t| t)],
        ..Default::default()
    };
    let mut plant = Transient::new(
        net,
        ddea_kernel::SwitchOptions {
            max_step: 0.5,
            ..Default::default()
        },
    )?;
    let threshold = Threshold {
        id: "ramp".into(),
        quantity: Monitor::Voltage {
            p: "a".into(),
            n: "0".into(),
        },
        threshold: crossing,
        direction: Direction::Rising,
    };
    let stop = plant.advance_until(1., &Gates::new(), &[threshold])?;
    assert_eq!(stop.hits.len(), 1);
    near(stop.time, crossing, stop.time_tolerance);
    Ok(())
}

#[test]
fn uc21_invalid_binding_or_incomplete_gate_vector_rolls_back() -> Result<()> {
    let mut plant = buck()?;
    let before = plant.sample();
    assert!(
        plant
            .advance_until(5e-6, &Gates::from([("hi".into(), true)]), &[])
            .is_err()
    );
    let on = drive(true, false);
    let invalid = Threshold {
        quantity: Monitor::Current {
            component: "QH".into(),
            sign: 1.,
        },
        ..current("bad", 1.)
    };
    assert!(plant.advance_until(4e-6, &on, &[invalid]).is_err());
    assert!(
        plant
            .advance_until(4e-6, &on, &[current("a", 1.), current("a", 2.)])
            .is_err()
    );
    assert_eq!(plant.sample(), before);
    assert_eq!(plant.stats().edges, 0);
    let hit = plant.advance_until(4e-6, &on, &[current("initial", 0.)])?;
    assert_eq!(hit.time, 0.);
    assert_eq!(hit.hits[0].left, 0.);
    Ok(())
}
