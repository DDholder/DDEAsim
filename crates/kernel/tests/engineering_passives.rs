use anyhow::Result;
use ddea_kernel::{Gates, Kind, Network, Transient, circuit_network};
use ddea_project::{Project, prepare_input};
use serde_json::{Value, json};

fn network(parts: Value) -> Result<Network> {
    let (root, snapshot) = prepare_input(&Project {
        source: "engineering.ddec".into(),
        document: json!({
            "schemaVersion":"1.0", "interfaceVersion":"1.0", "kind":"circuit",
            "projectId":"passives", "ports":[], "components":parts,
            "experiment":{"workload":{"kind":"circuit-l1"}, "seed":1,
                "toolchain":"DDEAsim","endTime":1e-3,"samplePeriod":1e-5,"maxStep":1e-6}
        }),
    })?;
    circuit_network(&snapshot, &root)
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-8, "{a} 与预期 {b} 不符");
}

#[test]
fn winding_and_source_resistance_keep_ids_and_signs() -> Result<()> {
    // 稳态支路 2 A，源和绕组分别承担 2 V、1 V 压降。
    let mut sim = Transient::new(
        network(json!([
            {"id":"U","type":"Voltage","p":"a","n":"0","value":12,
                "modelLevel":"engineering","internalResistance":1},
            {"id":"L","type":"L","p":"a","n":"b","value":1e-3,"initialCurrent":2,
                "modelLevel":"engineering","dcr":0.5},
            {"id":"R","type":"R","p":"b","n":"0","value":4.5}
        ]))?,
        Default::default(),
    )?;
    sim.advance(1e-5, &Gates::new())?;
    let state = sim.sample();
    near(state.voltages["a"], 10.);
    near(state.voltages["b"], 9.);
    near(state.storage["L"], 2.);
    let currents = sim.currents()?;
    near(currents["U"], -2.);
    near(currents["/internalResistance/U"], -2.);
    near(currents["L"], 2.);
    near(currents["/dcr/L"], 2.);
    sim.set_values([("U", Kind::Voltage, 6.)])?;
    near(sim.sample().voltages["a"], 4.);
    near(sim.currents()?["L"], 2.);
    Ok(())
}

#[test]
fn capacitor_probe_includes_leakage_but_storage_does_not() -> Result<()> {
    let sim = Transient::new(
        network(json!([
            {"id":"U","type":"Voltage","p":"a","n":"0","value":10},
            {"id":"C","type":"C","p":"a","n":"0","value":1e-4,"initialVoltage":8,
                "modelLevel":"engineering","esr":2,"leakageResistance":16}
        ]))?,
        Default::default(),
    )?;
    near(sim.sample().storage["C"], 8.);
    let currents = sim.currents()?;
    near(currents["/esr/C"], 1.);
    near(currents["/leakage/C"], 0.5);
    near(currents["C"], 1.);
    near(currents["U"], -1.);
    Ok(())
}

#[test]
fn open_capacitor_leaks_internally_with_no_terminal_current() -> Result<()> {
    let mut sim = Transient::new(
        network(json!([
            {"id":"C","type":"C","p":"a","n":"0","value":1e-4,"initialVoltage":8,
                "modelLevel":"engineering","leakageResistance":10}
        ]))?,
        Default::default(),
    )?;
    sim.advance(1e-3, &Gates::new())?;
    let voltage = sim.sample().storage["C"];
    assert!((voltage - 8. / std::f64::consts::E).abs() < 1e-5);
    near(sim.currents()?["C"], 0.);
    near(sim.currents()?["/leakage/C"], voltage / 10.);
    Ok(())
}

#[test]
fn mutual_inductance_still_targets_the_winding_with_dcr() -> Result<()> {
    // 两绕组自感、阻值相同，电流和与差的时间常数分别是 (L±M)/R。
    let mut sim = Transient::new(
        network(json!([
            {"id":"U","type":"Voltage","p":"a","n":"0","value":1},
            {"id":"L1","type":"L","p":"a","n":"0","value":1e-3,"modelLevel":"engineering","dcr":1},
            {"id":"L2","type":"L","p":"b","n":"0","value":1e-3,"modelLevel":"engineering","dcr":0.5},
            {"id":"R","type":"R","p":"b","n":"0","value":0.5},
            {"id":"M","type":"Mutual","p":"L1","n":"L2","value":5e-4}
        ]))?,
        Default::default(),
    )?;
    sim.advance(5e-4, &Gates::new())?;
    let i = sim.currents()?;
    assert!((i["L1"] + i["L2"] - (1. - (-1_f64 / 3.).exp())).abs() < 1e-5);
    assert!((i["L1"] - i["L2"] - (1. - (-1_f64).exp())).abs() < 1e-5);
    Ok(())
}

#[test]
fn esl_carries_terminal_current_and_starts_at_zero() -> Result<()> {
    let mut sim = Transient::new(
        network(json!([
            {"id":"U","type":"Voltage","p":"bus","n":"0","value":12},
            {"id":"R","type":"R","p":"bus","n":"a","value":1},
            {"id":"C","type":"C","p":"a","n":"0","value":1e-4,"initialVoltage":4,
                "modelLevel":"engineering","esr":0.5,"esl":1e-6,"leakageResistance":100}
        ]))?,
        Default::default(),
    )?;
    near(sim.currents()?["C"], 0.);
    near(sim.sample().storage["C"], 4.);
    sim.advance(1e-6, &Gates::new())?;
    let currents = sim.currents()?;
    assert!(currents["C"] > 1.);
    near(currents["C"], currents["/esl/C"]);
    near(currents["C"], currents["R"]);
    near(currents["C"], currents["/esr/C"]);
    Ok(())
}

#[test]
fn ideal_and_zero_parasitics_leave_no_hidden_nodes() -> Result<()> {
    let mut parts = json!([
        {"id":"U","type":"Voltage","p":"a","n":"0","value":12,
            "modelLevel":"ideal","internalResistance":2},
        {"id":"L","type":"L","p":"a","n":"b","value":1e-3,
            "modelLevel":"engineering","dcr":0},
        {"id":"C","type":"C","p":"b","n":"0","value":1e-4,"modelLevel":"ideal",
            "esr":1,"esl":1e-6,"leakageResistance":500}
    ]);
    let net = network(parts.clone())?;
    assert_eq!(net.linear.len(), 3);
    assert_eq!(net.initial.len(), 2);
    parts[2]["modelLevel"] = json!("engineering");
    for (index, key, value) in [
        (0, "modelLevel", json!("invalid")),
        (1, "dcr", json!(-1)),
        (2, "esr", json!("1")),
        (2, "esl", json!(-1)),
        (2, "leakageResistance", json!(0)),
    ] {
        let mut bad = parts.clone();
        bad[index][key] = value;
        assert!(network(bad).is_err(), "应拒绝无效参数 {key}");
    }
    Ok(())
}
