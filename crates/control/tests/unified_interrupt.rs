//! 以本地 PI 根核对中断调用时刻、间隔、拒绝和状态。
use ddea_control::unified::Machine;
use serde_json::json;
use std::{collections::BTreeMap, path::Path};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn machine() -> Result<Machine> {
    let mut project = ddea_project::read_project(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/control/unified/independent/buck-controller.ddea"),
    )?;
    let blocks = project.document["components"].as_array_mut().unwrap();
    blocks.iter_mut().find(|b| b["id"] == "controller").unwrap()["initialIntegral"] = json!(0.);
    blocks.push(json!({"id":"now","type":"Clock","clockId":"sample"}));
    let (_, s) = ddea_project::prepare_input(&project)?;
    Ok(Machine::compile(&ddea_project::control_plan(&s)?)?)
}

#[test]
fn uc20_interrupt_uses_real_start_and_elapsed_time() -> Result<()> {
    let mut m = machine()?;
    let inputs = BTreeMap::from([("reference".into(), 12.), ("measurement".into(), 10.)]);
    let cycle = 10_000_000;
    assert!(m.fire_interrupt(300_000, 300_000, &inputs).is_err());
    assert!(m.fire_interrupt(300_000, cycle, &BTreeMap::new()).is_err());
    assert_eq!(m.next_tick(), Some(0));
    for (sequence, (tick, dt, integral)) in
        [(300_000, cycle, 0.0002), (25_300_000, 25_000_000, 0.0007)]
            .into_iter()
            .enumerate()
    {
        let events = m.fire_interrupt(tick, dt, &inputs)?;
        assert!(
            events
                .iter()
                .all(|e| e["tick"] == tick && e["sequence"] == sequence)
        );
        assert_eq!(m.values()["now.out"], tick as f64 / 1e12);
        assert!((m.values()["controller.out"] - 0.52 - integral).abs() < 1e-14);
        assert!(m.next_tick().is_none());
        assert!(m.fire_interrupt(tick, dt, &inputs).is_err());
        assert!(m.fire_interrupt(tick + 1, 2, &inputs).is_err());
        assert!(m.fire(0, &inputs).is_err());
    }
    let mut periodic = machine()?;
    periodic.fire(0, &inputs)?;
    assert!(periodic.fire_interrupt(cycle, cycle, &inputs).is_err());
    Ok(())
}
