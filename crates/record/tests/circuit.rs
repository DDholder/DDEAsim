//! 即便重新写入有效的块校验和，通道、时钟和量纲仍必须由冻结输入决定。
use anyhow::Result;
use ddea_project::{Diagnostics, Project, lock_project};
use ddea_record::{
    CircuitTrace, Recorder, RunResult, authorize_builtin, circuit_worker, publish_record,
    verify_record,
};
use serde_json::{Value, json};

fn fixture() -> Project {
    Project {
        source: "divider.ddec".into(),
        document: json!({
            "schemaVersion":"1.0","interfaceVersion":"1.0","projectId":"divider",
            "kind":"circuit","ports":[],
            "components":[
                {"type":"Voltage","id":"supply","p":"bus","n":"0","value":12},
                {"type":"R","id":"load","p":"bus","n":"0","value":1000}
            ],
            "experiment":{"workload":{"kind":"circuit-l1"},"samplePeriod":0.001,"endTime":0.0015}
        }),
    }
}

fn frame(s: u64, time: f64) -> Value {
    json!({"s":s,"time":time,"microstep":0,"events":[],
        "values":{"V[\"bus\",\"0\"]":12,"I[\"supply\"]":-0.012,"I[\"load\"]":0.012},
        "units":{"V[\"bus\",\"0\"]":"V","I[\"supply\"]":"A","I[\"load\"]":"A"}})
}

#[test]
fn temperature_curve_authorizes_only_bounded_numeric_operating_points() -> Result<()> {
    let mut project = fixture();
    let part = &mut project.document["components"][1];
    *part = json!({"id":"Q","type":"Diode","p":"bus","n":"0","modelLevel":"engineering",
       "temperatureC":50,"temperatureCurve":[{"temperatureC":25,"forwardVoltage":0.75},
           {"temperatureC":75,"forwardVoltage":0.65}]});
    authorize_builtin(&lock_project(&project)?)?;
    for invalid in [
        json!({"forwardVoltage":{"path":"a"}}),
        json!({"gate":1}),
        json!({"drive":"x"}),
        json!({"bodyResistance":0.1}),
        json!({"forwardVoltage":[1]}),
    ] {
        let mut fixture = project.clone();
        fixture.document["components"][1]["temperatureCurve"][0] = invalid;
        assert!(authorize_builtin(&lock_project(&fixture)?).is_err());
    }
    project.document["components"][1]["temperatureCurve"] =
        json!(vec![json!({"temperatureC":25,"forwardVoltage":0.5}); 65]);
    assert!(authorize_builtin(&lock_project(&project)?).is_err());
    Ok(())
}

#[test]
fn worker_builds_local_trace_without_trusting_external_metadata() -> Result<()> {
    let snapshot = lock_project(&fixture())?;
    let mut info = circuit_worker(&snapshot)?;
    assert!(CircuitTrace::for_worker(&snapshot, &json!("wrong")).is_err());
    let (mut trace, local) = CircuitTrace::for_worker(&snapshot, &info["planDigest"])?;
    assert_eq!(local, info);
    let mut first = frame(1, 0.);
    first["planDigest"] = info["planDigest"].clone();
    trace.observe(&first)?;
    info["channels"][0]["unit"] = json!("A");
    assert!(CircuitTrace::new(&snapshot, &info).is_err());
    Ok(())
}

#[test]
fn circuit_verified_prefix_and_full_record_share_the_frozen_clock() -> Result<()> {
    let snapshot = lock_project(&fixture())?;
    let info = circuit_worker(&snapshot)?;
    let mut trace = CircuitTrace::new(&snapshot, &info)?;
    assert_eq!(info["steps"], 3);
    let dir = tempfile::tempdir()?;
    let mut recorder = Recorder::new(dir.path(), 2, 4)?;
    let mut first = frame(1, 0.);
    first["planDigest"] = info["planDigest"].clone();
    for sample in [first.clone(), frame(2, 0.001), frame(3, 0.0015)] {
        trace.observe(&sample)?;
        recorder.push(sample)?;
    }
    recorder.flush()?;
    let result = RunResult {
        status: "completed".into(),
        last_seen: 3,
        durable: 3,
        complete: true,
        final_commit_known: true,
        ..Default::default()
    };
    let manifest = publish_record(
        dir.path(),
        "divider",
        "D:/case",
        &snapshot,
        &result,
        &info,
        &[],
    )?;
    assert_eq!(manifest["simulated"], true);
    assert_eq!(manifest["engine"], "circuit-l1/1");
    assert_eq!(verify_record(dir.path(), &manifest, &snapshot)?.len(), 3);
    let mut changed = fixture();
    changed.document["components"][1]["value"] = json!(1200);
    let different = lock_project(&changed)?;
    let mut substituted = manifest.clone();
    substituted["digest"] = different["digest"].clone();
    substituted["worker"] = circuit_worker(&different)?;
    assert!(verify_record(dir.path(), &substituted, &different).is_err());
    for (pointer, changed) in [
        ("/worker/planDigest", json!("modified")),
        ("/worker/channels/0/unit", json!("A")),
        ("/worker/channels/0/n", json!("changed")),
        ("/worker/channels/0/side", json!("left")),
        ("/worker/steps", json!(2)),
        ("/simulated", json!(false)),
        ("/engine", json!("buck-g1/1")),
    ] {
        let mut altered = manifest.clone();
        *altered.pointer_mut(pointer).unwrap() = changed;
        assert!(
            verify_record(dir.path(), &altered, &snapshot).is_err(),
            "{pointer}"
        );
    }
    for (pointer, changed) in [
        ("/values/I[\"load\"]", json!("0.012")),
        ("/units/I[\"load\"]", json!("V")),
        ("/time", json!(0.001)),
        ("/s", json!(2)),
        ("/microstep", json!(1)),
        ("/events", json!([{"source":"invalid"}])),
        (
            "/events",
            json!([{"source":"invalid","eventTime":1,"left":0,"right":1}]),
        ),
        ("/planDigest", json!("substituted")),
    ] {
        let mut sample = first.clone();
        *sample.pointer_mut(pointer).unwrap() = changed;
        assert!(
            CircuitTrace::new(&snapshot, &info)?
                .observe(&sample)
                .is_err(),
            "{pointer}"
        );
    }
    Ok(())
}

#[test]
fn ammeter_allows_only_the_two_terminals() -> Result<()> {
    let mut p = fixture();
    p.document["components"][1]["p"] = json!("tap");
    p.document["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"A1","type":"Ammeter","p":"bus","n":"tap"}));
    authorize_builtin(&lock_project(&p)?)?;
    for field in ["value", "parameter", "dll"] {
        let mut changed = p.clone();
        changed.document["components"][2][field] = json!(1);
        let error = authorize_builtin(&lock_project(&changed)?)
            .unwrap_err()
            .downcast::<Diagnostics>()?;
        assert_eq!(error.0[0].code, "trust.denied");
    }
    Ok(())
}

#[test]
fn circuit_execution_profile_accepts_a_bound_pwm_source() -> Result<()> {
    let mut p = fixture();
    p.document["components"][1]["p"] = json!("tap");
    p.document["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"Q","type":"Switch","p":"bus","n":"tap","drive":"carrier"}));
    p.document["experiment"]["drives"] = json!([{"id":"carrier","frequency":100000.,
        "dutySource":{"type":"Step","id":"command","stepTime":0.0005,"initialValue":0.3,"finalValue":0.6}}]);
    let snapshot = lock_project(&p)?;
    let info = circuit_worker(&snapshot)?;
    assert!(
        info["channels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == r#"G["carrier"]"#)
    );
    Ok(())
}

#[test]
fn circuit_execution_profile_rejects_unknown_fields_and_native_code() -> Result<()> {
    for (pointer, key, value) in [
        ("", "buildCommand", json!("build")),
        ("/components/0", "type", json!("CBlock")),
        ("/components/0", "dll", json!("native.dll")),
        ("/experiment/workload", "mode", json!("native")),
        (
            "/experiment",
            "controls",
            json!([{"id":"c","type":"CBlock"}]),
        ),
        (
            "/experiment",
            "drives",
            json!([{"id":"pwm","dll":"native.dll"}]),
        ),
        (
            "/experiment",
            "drives",
            json!([{"id":"pwm","frequency":1e5,"dutySource":{"type":"Step","id":"r","dll":"native.dll"}}]),
        ),
        (
            "/experiment",
            "observations",
            json!({"version":1,"pairs":[{"p":"bus","n":"0","code":true}]}),
        ),
    ] {
        let mut p = fixture();
        p.document.pointer_mut(pointer).unwrap()[key] = value;
        let snapshot = lock_project(&p)?;
        let error = authorize_builtin(&snapshot)
            .unwrap_err()
            .downcast::<Diagnostics>()?;
        assert_eq!(error.0[0].code, "trust.denied");
        assert!(error.0[0].pointer.starts_with(&format!("{pointer}/{key}")));
    }
    Ok(())
}
