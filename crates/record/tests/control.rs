//! 使用手写事件而非求解器输出，独立检验控制记录和不完整前缀。
use anyhow::Result;
use ddea_project::{Diagnostics, Project, lock_project, prepare_project};
use ddea_record::{
    Recorder, RunResult, authorize_builtin,
    control::{Trace, worker},
    publish_record, verify_record, verify_record_with,
};
use serde_json::{Value, json};
use std::path::Path;

fn fixture() -> Project {
    Project {
        source: "独立控制.ddea".into(),
        document: json!({
            "schemaVersion":"1.0","interfaceVersion":"1.0","projectId":"uc08","kind":"control",
            "ports":[],
            "clocks":[
                {"clockId":"slow","period":4e-12,"phase":2e-12,"priority":-1,"microstep":1},
                {"clockId":"fast","period":2e-12,"priority":1}],
            "components":[
                {"id":"b","type":"Constant","clockId":"fast","value":2},
                {"id":"a","type":"Constant","clockId":"slow","value":1}],
            "experiment":{"workload":{"kind":"control-unified"},"samplePeriod":5e-12,"endTime":7e-12}
        }),
    }
}

fn frames(info: &Value) -> [Value; 3] {
    let event = |tick: u64, slow: bool, sequence: u64| {
        let (source, clock, right) = if slow {
            ("a.out", "slow", 1.)
        } else {
            ("b.out", "fast", 2.)
        };
        json!({"source":source,"clockId":clock,"eventTime":tick as f64 / 1e12,"tick":tick,
            "microstep":u32::from(slow),"sequence":sequence,"inputs":{},"state":{},
            "left":if sequence==0 {0.} else {right},"right":right})
    };
    let frame = |s: u64, tick: u64, events: Vec<Value>| {
        json!({"s":s,"time":tick as f64 / 1e12,
        "microstep":0,"units":{"a.out":"1","b.out":"1"},
        "values":{"a.out":if s==1 {0.} else {1.},"b.out":2.},"events":events})
    };
    let mut first = frame(1, 0, vec![event(0, false, 0)]);
    first["planDigest"] = info["planDigest"].clone();
    [
        first,
        frame(
            2,
            5,
            vec![event(2, false, 1), event(2, true, 0), event(4, false, 2)],
        ),
        frame(3, 7, vec![event(6, false, 3), event(6, true, 1)]),
    ]
}

#[test]
fn uc11_dynamic_events_require_exact_state_vectors() -> Result<()> {
    for (block, n) in [
        (json!({"type":"TransferFn","num":[1],"den":[0.001,1]}), 1),
        (
            json!({"type":"TransferFunction","domain":"discrete","numerator":[2],"denominator":[1]}),
            0,
        ),
        (
            json!({"type":"StateSpace","a":[[0,1],[-1,-2]],"b":[0,1],"c":[1,0],"d":0,
            "method":{"kind":"tustin","prewarpRadS":1000},"initialState":[0,0]}),
            2,
        ),
    ] {
        let snapshot = object(block, false)?;
        authorize_builtin(&snapshot)?;
        let mut trace = Trace::new(&snapshot, &worker(&snapshot)?)?;
        let mut first = observation(&snapshot, false)?;
        for bad in [
            json!({}),
            json!({"x":null}),
            json!({"x":[null]}),
            json!({"x":[1,2,3]}),
            json!({"x":vec![0.;n],"extra":0}),
        ] {
            first["events"][0]["state"] = bad;
            assert!(trace.observe(&first).is_err());
        }
        first["events"][0]["state"] = json!({"x":vec![0.;n]});
        trace.observe(&first)?;
    }
    Ok(())
}

fn object(mut component: Value, buck: bool) -> Result<Value> {
    component["id"] = json!("model");
    component["clockId"] = json!("sample");
    let input = if buck { "duty" } else { "in" };
    lock_project(&Project {
        source: "动态对象.ddea".into(),
        document: json!({
            "schemaVersion":"1.0","interfaceVersion":"1.0","projectId":"dynamic","kind":"control",
            "clocks":[{"clockId":"sample","period":1e-5}],
            "ports":[{"portId":"command","name":"给定","direction":"input","clockId":"sample",
                "kind":"signal","unit":"1","dtype":"double","width":1}],
            "components":[component],
            "controlLinks":[{"from":{"portId":"command"},"to":{"componentId":"model","portId":input}}],
            "experiment":{"workload":{"kind":"control-unified"},"samplePeriod":1e-5,"endTime":1e-5,
                "inputs":{"command":{"initial":if buck {0.5} else {0.}}}}
        }),
    })
}

fn observation(snapshot: &Value, buck: bool) -> Result<Value> {
    let (id, unit, input, output) = if buck {
        ("model.vout", "V", json!({"duty":0.5}), 12.)
    } else {
        ("model.out", "1", json!({"in":0.}), 0.)
    };
    Ok(
        json!({"s":1,"time":0.,"microstep":0,"planDigest":worker(snapshot)?["planDigest"],
        "units":{(id):unit},"values":{(id):output},"events":[{
            "source":id,"clockId":"sample","eventTime":0.,"tick":0,"microstep":0,"sequence":0,
            "inputs":input,"left":output,"right":output,"state":{"x":[1.,12.]}
        }]}),
    )
}

#[test]
fn uc12_dynamic_authorization_checks_nested_fields_and_c3_state() -> Result<()> {
    let block = json!({"type":"PID","realization":"c3","filterRadS":1000,
        "method":{"kind":"tustin","prewarpRadS":1000}});
    let snapshot = object(block.clone(), false)?;
    let mut trace = Trace::new(&snapshot, &worker(&snapshot)?)?;
    let mut first = observation(&snapshot, false)?;
    first["values"]["model.out"] = json!(0.5);
    first["events"][0]["left"] = json!(0.5);
    first["events"][0]["right"] = json!(0.5);
    assert!(trace.observe(&first).is_err());
    first["events"][0]["state"] = json!({"error":0,"trial":0.5,"integral":0,"unclamped":0.5,
        "enabled":true,"reset":false,"frozen":false,"filter":0,"derivative":0});
    trace.observe(&first)?;
    for bad in [
        json!({"type":"TransferFn","num":[1],"den":[1],"method":{"kind":"zoh","command":"外部"}}),
        json!({"type":"TransferFn","num":[1],"den":[1],"initialState":[{"file":"外部"}]}),
        json!({"type":"StateSpace","a":[[0]],"b":[1],"c":[1],"d":0,"script":"外部"}),
        json!({"type":"PI","method":{"kind":"tustin"}}),
        json!({"type":"PI","realization":"c3","method":{"kind":"tustin","prewarpRadS":400000}}),
    ] {
        assert!(authorize_builtin(&object(bad, false)?).is_err());
    }
    Ok(())
}

#[test]
fn uc14_buck_observation_uses_absolute_voltage_and_steady_state() -> Result<()> {
    let block = json!({"type":"BuckAveragePlant","vin":24,"l":0.0001,"c":0.00022,
        "switchingHz":100000,"rLoad":12,"duty":0.5});
    let snapshot = object(block, true)?;
    let info = worker(&snapshot)?;
    assert_eq!(info["channels"][0]["id"], "model.vout");
    assert_eq!(info["channels"][0]["unit"], "V");
    let mut trace = Trace::new(&snapshot, &info)?;
    let first = observation(&snapshot, true)?;
    for (key, value) in [
        ("source", json!("model.out")),
        ("state", json!({"x":[1]})),
        ("left", json!(0.)),
        ("inputs", json!({"in":0.5})),
    ] {
        let mut bad = first.clone();
        bad["events"][0][key] = value;
        assert!(trace.observe(&bad).is_err(), "{key}");
    }
    trace.observe(&first)?;
    Ok(())
}

#[test]
fn uc09_authorizes_only_standalone_scalar_builtins() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified");
    for (name, channels) in [
        ("independent/buck-controller.ddea", 3),
        ("independent/local-signals.ddea", 1),
        ("plan/standalone.ddea", 3),
    ] {
        let snapshot = prepare_project(root.join(name))?;
        authorize_builtin(&snapshot)?;
        let info = worker(&snapshot)?;
        assert_eq!(info["channels"].as_array().unwrap().len(), channels);
        Trace::new(&snapshot, &info)?;
    }
    for (key, value) in [
        ("buildCommand", json!("未知命令")),
        ("templates", json!({})),
        ("resources", json!([{}])),
        ("instances", json!([{}])),
        ("interfaceVersion", json!("1.1")),
        ("schemaVersion", json!("1.1")),
    ] {
        let mut snapshot = lock_project(&fixture())?;
        snapshot["model"][key] = value;
        assert!(authorize_builtin(&snapshot).is_err(), "{key}");
    }
    for (key, value) in [
        ("type", json!("CBlock")),
        ("type", json!("ISR")),
        ("type", json!("PWM")),
        ("width", json!(2)),
        ("dtype", json!("float")),
        ("value", json!([1])),
        ("cblock", json!({})),
        ("ports", json!([{"portId":"out","script":"未知"}])),
    ] {
        let mut project = fixture();
        project.document["components"][0][key] = value;
        let snapshot = lock_project(&project)?;
        assert!(worker(&snapshot).is_err(), "{key}");
    }
    Ok(())
}

#[test]
fn scope_dictionary_keeps_debug_events_and_only_accepts_complete_legacy_records() -> Result<()> {
    let all = worker(&lock_project(&fixture())?)?;
    let mut project = fixture();
    project.document["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"scope","type":"Scope","clockId":"fast","inputCount":6}));
    project.document["controlLinks"] = json!([
        {"from":{"componentId":"b","portId":"out"},"to":{"componentId":"scope","portId":"in6"}}
    ]);
    let snapshot = lock_project(&project)?;
    let info = worker(&snapshot)?;
    assert_eq!(info["channels"].as_array().unwrap().len(), 1);
    assert_eq!(info["channels"][0]["id"], "b.out");
    let mut current = Trace::new(&snapshot, &info)?;
    let mut old = info.clone();
    old["channels"] = all["channels"].clone();
    assert!(Trace::new(&snapshot, &old).is_err());
    let mut history = Trace::from_record(&snapshot, &old)?;
    old["channels"].as_array_mut().unwrap().pop();
    assert!(Trace::from_record(&snapshot, &old).is_err());
    for mut row in frames(&info) {
        history.observe(&row)?;
        assert!(current.observe(&row).is_err());
        for key in ["values", "units"] {
            row[key].as_object_mut().unwrap().remove("a.out");
        }
        current.observe(&row)?;
    }
    Ok(())
}

#[test]
fn uc08_clock_and_event_budgets_are_checked_before_allocation() -> Result<()> {
    let mut empty_clock = fixture();
    empty_clock.document["clocks"][0]["period"] = json!(0.001);
    empty_clock.document["clocks"][1]["period"] = json!(0.001);
    empty_clock.document["experiment"]["samplePeriod"] = json!(0.001);
    empty_clock.document["experiment"]["endTime"] = json!(0.001);
    empty_clock.document["clocks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"clockId":"external","period":1e-12}));
    assert!(worker(&lock_project(&empty_clock)?).is_err());
    let mut dense = fixture();
    assert_eq!(ddea_record::control::block_size(&lock_project(&dense)?), 64);
    dense.document["experiment"]["samplePeriod"] = json!(4e-9);
    dense.document["experiment"]["endTime"] = json!(2e-8);
    assert_eq!(ddea_record::control::block_size(&lock_project(&dense)?), 2);
    dense.document["experiment"]["samplePeriod"] = json!(1e-8);
    assert_eq!(ddea_record::control::block_size(&lock_project(&dense)?), 1);
    for (period, end) in [
        (0., 7e-12),
        (1.5e-12, 7e-12),
        (5e-12, 0.),
        (1e-12, 0.1),
        (0.001, 0.001),
        (1e-8, 8e-6),
    ] {
        let mut project = fixture();
        project.document["experiment"]["samplePeriod"] = json!(period);
        project.document["experiment"]["endTime"] = json!(end);
        let snapshot = lock_project(&project)?;
        assert!(worker(&snapshot).is_err(), "{period} / {end}");
    }
    Ok(())
}

#[test]
fn uc08_failed_observation_keeps_last_verified_prefix() -> Result<()> {
    let snapshot = lock_project(&fixture())?;
    let info = worker(&snapshot)?;
    assert_eq!(info["steps"], 3);
    let [first, second, last] = frames(&info);
    let mut trace = Trace::new(&snapshot, &info)?;
    trace.observe(&first)?;
    for (path, value) in [
        ("/s", json!(3)),
        ("/time", json!(4e-12)),
        ("/microstep", json!(1)),
        ("/units/a.out", json!("V")),
        ("/values/a.out", json!(2)),
        ("/events", json!([])),
        ("/events/1/tick", json!(1)),
        ("/events/1/clockId", json!("fast")),
        ("/events/1/sequence", json!(1)),
        ("/events/1/microstep", json!(0)),
        ("/events/1/eventTime", json!(1e-12)),
        ("/events/1/left", json!(1)),
        ("/events/1/source", json!("b.out")),
        ("/events/1/state", json!({"unused":0})),
        ("/events/1/inputs", json!({"in":0})),
        ("/events/0/right", json!(1)),
    ] {
        let mut bad = second.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(trace.observe(&bad).is_err(), "{path}");
    }
    let mut bad = second.clone();
    bad["events"].as_array_mut().unwrap().swap(0, 1);
    assert!(trace.observe(&bad).is_err());
    let mut bad = second.clone();
    bad["planDigest"] = info["planDigest"].clone();
    assert!(trace.observe(&bad).is_err());
    trace.observe(&second)?;
    trace.observe(&last)?;
    assert!(trace.observe(&last).is_err());
    Ok(())
}

#[test]
fn uc09_replay_checks_complete_evidence_even_for_early_decoder_exit() -> Result<()> {
    let snapshot = lock_project(&fixture())?;
    let mut info = worker(&snapshot)?;
    info["pid"] = json!(123);
    let dir = tempfile::tempdir()?;
    let mut writer = Recorder::new(dir.path(), 1, 4)?;
    for frame in frames(&info) {
        writer.push(frame)?;
    }
    writer.flush()?;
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
        "uc09",
        "D:/case",
        &snapshot,
        &result,
        &info,
        &[],
    )?;
    assert_eq!(manifest["engine"], "control-unified/1");
    assert_eq!(manifest["simulated"], true);
    assert_eq!(
        verify_record(dir.path(), &manifest, &snapshot)?,
        frames(&info)
    );
    let events = std::fs::read_to_string(dir.path().join("events.jsonl"))?;
    let event: Value = serde_json::from_str(events.lines().nth(2).unwrap())?;
    assert_eq!(event["microstep"], 1);
    assert_eq!(event["s"], 2);
    for (path, value) in [
        ("/worker/pid", json!(0)),
        ("/worker/planDigest", json!("其他图")),
        ("/worker/channels/0/side", json!("left")),
        ("/worker/samples", json!(2)),
        ("/engine", json!("sample-worker/1")),
        ("/simulated", json!(false)),
    ] {
        let mut bad = manifest.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(
            verify_record(dir.path(), &bad, &snapshot).is_err(),
            "{path}"
        );
    }
    std::fs::write(dir.path().join("waves/3.json"), "{}")?;
    let err =
        verify_record_with(dir.path(), &manifest, &snapshot, |frames| frames.next()).unwrap_err();
    assert_eq!(
        err.downcast::<Diagnostics>()?.0[0].code,
        "record.incomplete"
    );
    Ok(())
}

#[test]
fn uc08_priorities_do_not_add_an_event_at_the_terminal_frame() -> Result<()> {
    let mut project = fixture();
    project.document["clocks"][0]["microstep"] = json!(0);
    project.document["experiment"]["endTime"] = json!(6e-12);
    let snapshot = lock_project(&project)?;
    let info = worker(&snapshot)?;
    let [first, mut second, mut last] = frames(&info);
    let mut trace = Trace::new(&snapshot, &info)?;
    trace.observe(&first)?;
    second["events"][1]["microstep"] = json!(0);
    assert!(trace.observe(&second).is_err());
    second["events"].as_array_mut().unwrap().swap(0, 1);
    trace.observe(&second)?;
    last["time"] = json!(6e-12);
    last["events"][1]["microstep"] = json!(0);
    last["events"].as_array_mut().unwrap().swap(0, 1);
    assert!(trace.observe(&last).is_err());
    last["events"] = json!([]);
    trace.observe(&last)?;
    Ok(())
}

#[test]
fn uc09_cancelled_prefix_rejects_wrong_event_even_with_valid_block_checksum() -> Result<()> {
    let snapshot = lock_project(&fixture())?;
    let info = worker(&snapshot)?;
    let cancelled = RunResult {
        status: "cancelled".into(),
        last_seen: 2,
        durable: 2,
        final_commit_known: true,
        ..Default::default()
    };
    for alter in [true, false] {
        let dir = tempfile::tempdir()?;
        let mut writer = Recorder::new(dir.path(), 2, 4)?;
        let [first, mut second, _] = frames(&info);
        if alter {
            second["events"][1]["sequence"] = json!(999);
        }
        writer.push(first)?;
        writer.push(second)?;
        writer.flush()?;
        assert_eq!(Recorder::recover(dir.path()), 2);
        let published = publish_record(
            dir.path(),
            "uc09",
            "D:/case",
            &snapshot,
            &cancelled,
            &info,
            &[],
        );
        if alter {
            assert!(published.is_err());
            assert!(!dir.path().join("manifest.json").exists());
        } else {
            let manifest = published?;
            assert_eq!(manifest["simulated"], false);
            assert_eq!(manifest["D"], 2);
            assert!(verify_record(dir.path(), &manifest, &snapshot).is_err());
        }
    }
    Ok(())
}
