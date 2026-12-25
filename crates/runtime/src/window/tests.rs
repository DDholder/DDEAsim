use super::*;

#[test]
fn selection_checks_pre_run_and_load_boundary() -> Result<()> {
    let origin = |start_tick, end_tick, pre_run_ticks| {
        Request {
            start_tick,
            end_tick,
            pre_run_ticks,
        }
        .origin()
    };
    assert_eq!(origin(20, 90, 20)?, 0);
    assert_eq!(origin(50_010, 50_011, 10)?, LOAD_TICK);
    assert_eq!(origin(199_990, 200_000, 0)?, 199_990);
    for (start, end, pre) in [
        (0, 1, 1),
        (3, 3, 0),
        (9, 8, 0),
        (0, 50_000, 0),
        (50_000, 50_010, 1),
        (199_999, 200_001, 0),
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
    for field in ["initial", "duty", "gates", "openLoop", "side", "tolerances"] {
        let mut altered = request.clone();
        altered[field] = json!(false);
        assert!(Request::deserialize(&altered).is_err());
    }
    Ok(())
}

#[test]
fn frozen_profile_requires_correct_polarity_storage_and_clock() -> Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/g1/acceptance/buck.ddec");
    let model = read_json(path)?;
    assert_eq!(circuit(&model, 0)?["loadOhm"], 12);
    assert_eq!(circuit(&model, LOAD_TICK)?["loadOhm"], 6);
    for (pointer, value) in [
        ("/clocks/0/period", json!(2e-5)),
        ("/components/0/value", json!(48)),
        ("/components/1/p", json!("sw")),
        ("/components/2/n", json!("0")),
        ("/components/3/initialCurrent", json!(0)),
        ("/components/4/initialVoltage", json!(1)),
        ("/experiment/step/time", json!(0.003)),
        ("/experiment/workload/kind", json!("stimulus")),
    ] {
        let mut changed = model.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        assert!(circuit(&changed, 0).is_err(), "{pointer}");
    }
    Ok(())
}

#[test]
#[ignore = "set DDEA_WINDOW_RUN to a completed tests/g1/acceptance/buck.ddec PI record"]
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
    assert_eq!(result["initial"]["loadOhm"], 6);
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
            signals(&frames, origin, &selection, json!({})).is_err(),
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
    let (initial, _, gates) = signals(&frames, 50, &at_edge, json!({}))?;
    assert_eq!(initial["gateLeft"], 1);
    assert_eq!(initial["gate"], 0);
    assert_eq!(gates.len(), 1);
    assert_eq!(gates[0]["tick"], 100);
    Ok(())
}
