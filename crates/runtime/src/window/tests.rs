use super::*;

#[test]
fn selection_checks_pre_run_and_clock_limits() -> Result<()> {
    let origin = |start_tick, end_tick, pre_run_ticks| {
        Request {
            start_tick,
            end_tick,
            pre_run_ticks,
        }
        .origin()
    };
    assert_eq!(origin(20, 90, 20)?, 0);
    assert_eq!(origin(50_010, 50_011, 10)?, 50_000);
    assert_eq!(origin(199_990, 200_001, 0)?, 199_990);
    for (start, end, pre) in [
        (0, 1, 1),
        (3, 3, 0),
        (9, 8, 0),
        (199_999, BuckTiming::MAX_TICK + 1, 0),
        (0, 1, u64::MAX),
    ] {
        assert!(origin(start, end, pre).is_err());
    }
    Ok(())
}

#[test]
fn request_cannot_supply_excitation_or_states() -> Result<()> {
    let request = json!({"startTick":7, "endTick":97});
    assert_eq!(Request::deserialize(&request)?.origin()?, 7);
    for field in [
        "initial",
        "duty",
        "gates",
        "openLoop",
        "side",
        "tolerances",
        "loads",
        "loadOhm",
    ] {
        let mut altered = request.clone();
        altered[field] = json!(false);
        assert!(Request::deserialize(&altered).is_err());
    }
    Ok(())
}

fn buck() -> Result<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/g1/acceptance/buck.ddec");
    read_json(path)
}

#[test]
fn frozen_profile_requires_correct_polarity_storage_and_clock() -> Result<()> {
    let model = buck()?;
    assert_eq!(circuit(&model, 0, 49_999)?.load_ohm, 12.);
    assert_eq!(circuit(&model, 50_000, 50_100)?.load_ohm, 6.);
    assert!(circuit(&model, 0, 50_000).is_err());
    assert!(circuit(&model, 49_999, 50_001).is_err());
    assert!(circuit(&model, 50_000, 200_001).is_err());
    for (pointer, value) in [
        ("/clocks/0/period", json!(2e-5)),
        ("/components/0/value", json!(0)),
        ("/components/1/p", json!("sw")),
        ("/components/2/n", json!("0")),
        ("/components/3/initialCurrent", Value::Null),
        ("/components/4/initialVoltage", Value::Null),
        ("/experiment/step/time", json!(0.00000015)),
        ("/experiment/step/component", json!("missing")),
        ("/experiment/workload/kind", json!("stimulus")),
    ] {
        let mut changed = model.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        assert!(circuit(&changed, 0, 1).is_err(), "{pointer}");
    }
    Ok(())
}

#[test]
fn constant_and_legacy_loads_follow_frozen_values() -> Result<()> {
    let mut model = buck()?;
    model["experiment"].as_object_mut().unwrap().remove("step");
    model["experiment"]["endTime"] = json!(0.03);
    model["experiment"]["switchFrequency"] = json!(50_000);
    model["components"][5]["id"] = json!("R2");
    model["components"][5]["value"] = json!(9.5);
    assert_eq!(circuit(&model, 0, 300_000)?.load_ohm, 9.5);
    model["experiment"]["step"] = json!({"component":"R2","time":0.003,"value":4});
    assert!(circuit(&model, 29_999, 30_000).is_err());
    assert_eq!(circuit(&model, 30_000, 300_000)?.load_ohm, 4.);
    Ok(())
}

#[test]
fn parallel_loads_storage_and_event_sides_are_checked_against_the_model() -> Result<()> {
    let mut model = buck()?;
    model["experiment"].as_object_mut().unwrap().remove("step");
    model["experiment"]["endTime"] = json!(4e-7);
    model["experiment"]["signals"] = json!([
        {"id":"s","type":"Step","stepTime":2e-7,"initialValue":16,"finalValue":8},
        {"id":"k","type":"Constant","value":4}
    ]);
    let parts = model["components"].as_array_mut().unwrap();
    parts[0]["value"] = json!(36);
    parts[1]["id"] = json!("high");
    parts[3]["initialCurrent"] = json!(0.5);
    parts[4]["initialVoltage"] = json!(15);
    parts[5] =
        json!({"id":"r1", "type":"VariableResistor", "p":"out", "n":"0", "resistanceSource":"s"});
    parts.extend([
        json!({"id":"r2", "type":"VariableResistor", "p":"0", "n":"out", "resistanceSource":"s"}),
        json!({"id":"r3", "type":"VariableResistor", "p":"out", "n":"0", "resistanceSource":"k"}),
        json!({"id":"L2", "type":"L", "p":"sw", "n":"out", "value":1e-4,"initialCurrent":2}),
        json!({"id":"C2", "type":"C", "p":"out", "n":"0", "value":220e-6,"initialVoltage":15}),
    ]);
    assert!(circuit(&model, 1, 4).is_err());
    let profile = circuit(&model, 2, 4)?;
    assert_eq!(profile.switch_id, "high");
    let request = Request {
        start_tick: 3,
        end_tick: 4,
        pre_run_ticks: 1,
    };
    let rows: Vec<_> = (0..=4).map(|t| json!([seconds(t), 15, 2.5, 0])).collect();
    let mut frame = json!({
        "microstep":0,"units":{"gate":"1","iL":"A","vout":"V"},"time":seconds(4),
        "events":[{"source":"r1","tick":2,"left":16,"right":8},{"source":"r2","tick":2,"left":16,"right":8}],
        "trace":rows,"values":{"gate":0,"iL":2.5,"vout":15}
    });
    let check = |f: &Value| signals(std::slice::from_ref(f), 2, &request, &profile);
    let (initial, _, _) = check(&frame)?;
    assert_eq!(initial["busV"], 36.);
    assert_eq!(initial["loadOhm"], 2.);
    assert_eq!(initial["inductanceH"], 5e-5);
    assert_eq!(initial["capacitanceF"], 440e-6);
    for (path, bad) in [
        ("/events/0/source", json!("r2")),
        ("/events/0/left", json!(12)),
        ("/events/0/right", json!(6)),
        ("/events/0/tick", json!(3)),
        ("/trace/0/1", json!(12)),
        ("/trace/0/2", json!(1)),
    ] {
        let mut changed = frame.clone();
        *changed.pointer_mut(path).unwrap() = bad;
        assert!(check(&changed).is_err(), "{path}");
    }
    frame["events"].as_array_mut().unwrap().pop();
    assert!(check(&frame).is_err());
    Ok(())
}

#[test]
#[ignore = "请将 DDEA_WINDOW_RUN 指向已完成的 tests/g1/acceptance/buck.ddec PI 记录"]
fn verified_pi_record_and_inconsistent_sides() -> Result<()> {
    let run = std::path::PathBuf::from(std::env::var("DDEA_WINDOW_RUN")?);
    let request = json!({"startTick":99990,"endTick":100085,"preRunTicks":20});
    let result = extract(&run, &request)?;
    assert_eq!(result["openLoop"], true);
    assert_eq!(result["side"], "right");
    assert_eq!(result["source"]["S"], 2001);
    assert_eq!(result["source"]["D"], 2001);
    assert_eq!(result["tolerances"], json!({"iLA":0.1,"voutV":0.1}));
    assert_eq!(result["preRunSeconds"], seconds(20));
    assert_eq!(result["initial"]["gate"], 0);
    assert_eq!(result["initial"]["loadOhm"], 6.);
    assert_eq!(result["originTick"], 99970);
    assert_eq!(result["durationSeconds"], seconds(115));
    assert_eq!(
        result["gates"],
        json!([
            {"tick":100000,"time":seconds(30),"left":0,"right":1},
            {"tick":100052,"time":seconds(82),"left":1,"right":0}
        ])
    );
    // Reference the committed rows directly. Tamper only in memory, never on disk.
    let mut frames = ddea_record::Recorder::read_verified(&run);
    assert_eq!(result["initial"]["iL"], frames[1000]["trace"][69][2]);
    assert_eq!(result["startState"]["vout"], frames[1000]["trace"][89][1]);
    let selection = Request::deserialize(&request)?;
    let origin = selection.origin()?;
    let model = buck()?;
    let profile = circuit(&model, origin, selection.end_tick)?;
    for (pointer, value) in [
        ("/events/4/left", json!(1.0)),
        ("/events/4/tick", json!(1)),
        ("/trace/0/3", Value::Null),
        ("/trace/0/2", Value::Null),
        ("/trace/0/0", json!(1e-7)),
        ("/values/gate", json!(0)),
        ("/units/iL", json!("mA")),
        ("/events", json!([])),
    ] {
        let saved = frames[0].clone();
        *frames[0].pointer_mut(pointer).unwrap() = value;
        assert!(
            signals(&frames, origin, &selection, &profile).is_err(),
            "{pointer}"
        );
        frames[0] = saved;
    }
    // An origin on an edge takes its right side; it must not switch twice.
    let at_edge = Request {
        start_tick: 50,
        end_tick: 100,
        pre_run_ticks: 0,
    };
    let (initial, _, gates) = signals(&frames, 50, &at_edge, &circuit(&model, 50, 100)?)?;
    assert_eq!(initial["gateLeft"], 1);
    assert_eq!(initial["gate"], 0);
    assert_eq!(gates.len(), 1);
    assert_eq!(gates[0]["tick"], 100);
    Ok(())
}
