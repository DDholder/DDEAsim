use super::*;

fn base() -> &'static Path {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/platform/p4"
    ))
}

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../../tests/platform/p4/double.json")).unwrap()
}

fn buck() -> Value {
    json!({
        "openLoop":true, "tickSeconds":1e-7, "preRunTicks":20, "durationSeconds":11.5e-6,
        "initial":{"busV":24., "gate":0, "vout":12., "iL":1.25, "inductanceH":1e-4,
            "capacitanceF":2.2e-4, "loadOhm":6.},
        "gates":[{"time":3e-6,"left":0,"right":1},{"time":8.2e-6,"left":1,"right":0}]
    })
}

#[test]
fn double_pulse_locks_model_and_measures_loaded_turns_only() {
    let cfg = fixture();
    let result = prepare(&cfg, base(), None).unwrap();
    assert_eq!(result, prepare(&cfg, base(), None).unwrap());
    let net = result["netlist"].as_str().unwrap();
    assert!(net.contains("Dfree sw bus fly\nLload bus sw 1e-4 ic=0"));
    assert!(net.contains("Vgate drv 0 PWL(0 0e0"));
    assert_eq!(net.matches("\n+ ").count(), 4);
    assert!(net.contains("Ldrain sw lead 5e-9 ic=0e0"));
    assert!(net.contains("Vsense lead d 0\nXq d g 0 DemoNMOS"));
    assert!(!net.contains("Cshunt"));
    assert!(net.contains(".save v(vds) i(vsense) v(vgs)\n"));
    assert!(!net.contains(".include"));
    assert_eq!(result["model"]["sha256"], cfg["model"]["sha256"]);
    assert_eq!(result["model"]["syntax"], "validated");
    assert_eq!(result["model"]["convergence"], "notRun");
    assert_eq!(result["model"]["calibration"], "unverified");
    assert_eq!(result["diff"]["parasitics"], cfg["parasitics"]);
    let windows = result["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["kind"], "off");
    assert_eq!(windows[1]["kind"], "on");
    assert!((windows[0]["startS"].as_f64().unwrap() - 8.8e-6).abs() < 1e-18);
    assert!((windows[1]["endS"].as_f64().unwrap() - 13e-6).abs() < 1e-18);
    assert!((result["stopS"].as_f64().unwrap() - 17e-6).abs() < 1e-18);
}

#[test]
fn errors_locate_failed_component_and_binding() {
    for (path, value, reason) in [
        ("/model/path", json!("missing.lib"), "unreadable"),
        ("/model/path", json!("../demo.lib"), "relative"),
        ("/model/version", json!("2.0"), "version"),
        ("/model/sha256", json!("bad"), "sha256"),
        ("/model/pins", json!(["G", "D", "S"]), "pins"),
        ("/model/subcircuit", json!("x\n.control"), "subcircuit"),
        ("/model/compatibility", json!("ltpsa"), "compatibility"),
        ("/temperatureC", json!(-300), "temperatureC"),
        ("/drive/reference", json!("GND"), "reference"),
        ("/drive/highV", json!(2), "highV"),
        ("/drive/resistanceOhm", json!(0), "resistanceOhm"),
        ("/drive/fallS", json!(-1), "fallS"),
        ("/parasitics/drainL/valueH", json!(0), "valueH"),
        ("/parasitics/drainL/policy", json!("open"), "disconnected"),
        ("/parasitics/shuntC/policy", json!("short"), "D/S conflict"),
        ("/probes/0", json!("Ids"), "probes"),
        ("/doublePulse/afterS", json!(3e-6), "overlap"),
    ] {
        let mut cfg = fixture();
        *cfg.pointer_mut(path).unwrap() = value;
        let error = prepare(&cfg, base(), None).unwrap_err().to_string();
        assert!(
            error.starts_with("Q1:") && error.contains(reason),
            "{path}: {error}"
        );
    }
    let mut cfg = fixture();
    cfg.as_object_mut().unwrap().remove("drive");
    let error = prepare(&cfg, base(), None).unwrap_err().to_string();
    assert!(error.starts_with("Q1:") && error.contains("drive"));
}

#[test]
fn buck_preserves_orientation_storage_gate_timing_and_folded_probes() {
    let mut cfg = fixture();
    cfg["parasitics"]["drainL"]["policy"] = json!("short");
    cfg["parasitics"]["shuntC"]["policy"] = json!("keep");
    let mut w = buck();
    let result = prepare(&cfg, base(), Some(&w)).unwrap();
    let net = result["netlist"].as_str().unwrap();
    assert!(net.contains(
        "Dfree 0 sw fly\nLload sw out 1e-4 ic=1.25e0\nCout out 0 2.2e-4 ic=1.2e1\nRload out 0 6e0"
    ));
    assert!(net.contains("Vgate drv sw PWL(0 0e0\n+ 3e-6 0e0"));
    assert!(!net.contains("Ldrain"));
    assert!(net.contains("Cshunt bus sw 5e-11"));
    assert!(net.contains("Vsense bus d 0\nXq d g sw DemoNMOS"));
    assert!(net.contains("Evds vds 0 d sw 1\nEvgs vgs 0 g sw 1"));
    assert!(net.contains(".save v(vds) i(vsense) v(vgs) i(lload) v(out)"));
    assert_eq!(result["diff"]["initial"]["mappedL1"], w["initial"]);
    assert_eq!(result["diff"]["initial"]["packageApproximation"], true);
    assert_eq!(result["windows"][0]["kind"], "on");
    assert_eq!(result["windows"][1]["kind"], "off");
    w["gates"][0]["left"] = json!(1);
    assert!(prepare(&cfg, base(), Some(&w)).is_err());
}

#[test]
fn replay_requires_prerun_and_caps_total_nominal_steps() {
    let cfg = fixture();
    let mut w = buck();
    w["preRunTicks"] = json!(0);
    let error = prepare(&cfg, base(), Some(&w)).unwrap_err().to_string();
    assert!(error.contains("preRunTicks"));

    w["preRunTicks"] = json!(20);
    let step = cfg["stepS"].as_f64().unwrap();
    w["durationSeconds"] = json!(1_000_000. * step);
    let error = prepare(&cfg, base(), Some(&w)).unwrap_err().to_string();
    assert!(error.contains("1000000"));
    w["durationSeconds"] = json!(999_999. * step);
    assert!(prepare(&cfg, base(), Some(&w)).is_ok());
}

#[test]
fn replay_excludes_prerun_and_handles_constant_high_gate() {
    let mut w = buck();
    w["preRunTicks"] = json!(40);
    let result = prepare(&fixture(), base(), Some(&w)).unwrap();
    assert_eq!(result["windows"].as_array().unwrap().len(), 1);
    assert_eq!(result["windows"][0]["kind"], "off");
    w["initial"]["gate"] = json!(1);
    w["gates"] = json!([]);
    let result = prepare(&fixture(), base(), Some(&w)).unwrap();
    assert_eq!(result["windows"], json!([]));
    let net = result["netlist"].as_str().unwrap();
    assert!(net.contains("Vgate drv sw PWL(0 1e1"));
    assert!(net.contains("Ldrain bus lead 5e-9 ic=1.25e0"));
}
