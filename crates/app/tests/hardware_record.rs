//! U5 的 ADC、ISR、PWM 和异步保护必须按原始物理时间保留到可见前缀。
use anyhow::Result;
use ddea_app::{WaveformDataset, load_live_run_prefix, load_run_directory};
use ddea_compiler::CircuitRun;
use ddea_project::{prepare_input, read_json, read_project};
use ddea_record::{
    CircuitTrace, Recorder, RunResult, circuit_worker, publish_record, verify_record,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

struct Capture {
    root: PathBuf,
    snapshot: Value,
    worker: Value,
    frames: Vec<Value>,
}

impl Capture {
    fn run(period: f64, trip: bool) -> Result<Self> {
        let mut project = read_project(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/joint/m3.ddec"),
        )?;
        let exp = &mut project.document["experiment"];
        exp.as_object_mut().unwrap().remove("step");
        exp["samplePeriod"] = json!(period);
        exp["endTime"] = json!(30e-6);
        if trip {
            exp["coupling"]["drivers"][0]["protection"] = json!({
                "kind":"current","component":"L1","sign":1,"direction":"rising",
                "threshold":1.25,"release":0.5,"latched":true
            });
        }
        let (root, snapshot) = prepare_input(&project)?;
        let worker = circuit_worker(&snapshot)?;
        let mut trace = CircuitTrace::new(&snapshot, &worker)?;
        let (mut run, plan) = CircuitRun::start(&snapshot, &root)?;
        assert_eq!(plan["planDigest"], worker["planDigest"]);
        let frames = (0..worker["steps"].as_u64().unwrap())
            .map(|_| trace.observe_sample(run.step()?))
            .collect::<Result<_>>()?;
        Ok(Self {
            root,
            snapshot,
            worker,
            frames,
        })
    }

    fn write(&self, dir: &Path, n: usize) -> Result<()> {
        fs::create_dir(dir.join("snapshot"))?;
        fs::write(
            dir.join("snapshot/input.json"),
            serde_json::to_vec(&self.snapshot)?,
        )?;
        let mut recorder = Recorder::new(dir, 2, 2)?;
        for frame in &self.frames[..n] {
            recorder.push(frame.clone())?;
        }
        recorder.flush()?;
        assert_eq!(recorder.durable(), n as u64);
        Ok(())
    }

    fn finish(&self, dir: &Path, n: usize) -> Result<()> {
        let complete = n == self.frames.len();
        let terminal = RunResult {
            status: if complete { "completed" } else { "cancelled" }.into(),
            last_seen: n as u64 + u64::from(!complete),
            durable: n as u64,
            final_commit_known: complete,
            complete,
            ..Default::default()
        };
        publish_record(
            dir,
            "uc21-m3",
            &self.root.to_string_lossy(),
            &self.snapshot,
            &terminal,
            &self.worker,
            &[],
        )?;
        Ok(())
    }
}

fn check_dataset(data: &WaveformDataset, frames: &[Value]) {
    assert_eq!(data.timescale.tick_seconds, 1e-12);
    assert!(!data.signals.is_empty());
    for signal in &data.signals {
        assert_eq!(signal.samples.len(), frames.len());
        for (sample, frame) in signal.samples.iter().zip(frames) {
            assert_eq!(sample.time, frame["time"].as_f64().unwrap());
            assert_eq!(
                sample.value,
                frame["values"][&signal.descriptor.id].as_f64().unwrap()
            );
        }
    }
    let mut events = data.events.iter().enumerate();
    for src in frames.iter().flat_map(|f| f["events"].as_array().unwrap()) {
        let (i, event) = events.next().unwrap();
        let time = src["eventTime"].as_f64().unwrap();
        assert_eq!(event.key.time_s, time);
        assert_eq!(event.key.tick, (time * 1e12).round() as u64);
        assert_eq!(event.source, src["source"]);
        assert_eq!(event.key.sequence, i as u64);
        let mut fields = src.as_object().unwrap().clone();
        fields.remove("eventTime");
        fields.remove("source");
        assert_eq!(json!(event.state_changes), Value::Object(fields));
    }
    assert!(events.next().is_none());
}

#[test]
fn uc21_hardware_record_preserves_event_payloads() -> Result<()> {
    let generated;
    let dir = if let Some(path) = std::env::var_os("DDEA_U5_RECORD") {
        PathBuf::from(path)
    } else {
        let capture = Capture::run(10e-6, false)?;
        generated = tempfile::tempdir()?;
        capture.write(generated.path(), capture.frames.len())?;
        capture.finish(generated.path(), capture.frames.len())?;
        generated.path().to_owned()
    };
    let snapshot = read_json(dir.join("snapshot/input.json"))?;
    let manifest = read_json(dir.join("manifest.json"))?;
    let frames = verify_record(&dir, &manifest, &snapshot)?;
    assert_eq!(frames.len() as u64, manifest["worker"]["steps"]);
    let view = load_run_directory(&dir);
    assert!(
        view.ok && view.simulated && view.is_complete && view.snapshot_valid,
        "{:?}",
        view.diagnostics
    );
    assert_eq!(view.verified_prefix_d, frames.len() as u64);
    assert_eq!(view.verified_event_seq, view.verified_prefix_d);
    check_dataset(&view.dataset, &frames);
    let events = &view.dataset.events;
    for (id, tick) in [
        ("adc.trigger", 0),
        ("adc.latch", 1),
        ("adc.ready", 3),
        ("isr.start", 3),
        ("isr.write", 11),
        ("pwm.compare", 50),
        ("pwm.load", 0),
    ] {
        let rows = events
            .iter()
            .filter(|event| event.source == id)
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), frames.len() - 1);
        assert_eq!(rows[0].state_changes["hardwareTick"], tick);
        assert_eq!(rows[0].key.tick, tick * 100_000);
    }
    Ok(())
}

#[test]
fn uc21_live_adc_and_cancelled_isr_keep_only_the_durable_prefix() -> Result<()> {
    let capture = Capture::run(0.5e-6, false)?;
    let dir = tempfile::tempdir()?;
    capture.write(dir.path(), 2)?;
    // D 在触发后、锁存前。磁盘上已有下一帧也不能提前展现转换结果。
    let live = load_live_run_prefix(
        dir.path(),
        &capture.snapshot,
        "uc21-live",
        "paused",
        Some(2),
        1,
    );
    assert!(live.ok && !live.is_complete, "{:?}", live.diagnostics);
    assert_eq!(live.verified_prefix_d, 1);
    assert_eq!(live.last_commit_s, Some(2));
    check_dataset(&live.dataset, &capture.frames[..1]);
    assert_eq!(live.dataset.events.last().unwrap().source, "adc.trigger");
    // 第二帧已开始 ISR，尚未写回。取消后不能补写、不应读出第三帧。
    capture.finish(dir.path(), 2)?;
    let view = load_run_directory(dir.path());
    assert!(
        view.ok && !view.is_complete && !view.simulated && !view.s_known,
        "{:?}",
        view.diagnostics
    );
    assert_eq!(view.manifest.status, "cancelled");
    assert_eq!(view.verified_prefix_d, 2);
    check_dataset(&view.dataset, &capture.frames[..2]);
    let events = &view.dataset.events;
    assert!(events.iter().any(|e| e.source == "isr.start"));
    assert!(events.iter().all(|e| e.source != "isr.write"));
    assert!(
        capture.frames[3]["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["source"] == "isr.write")
    );
    Ok(())
}

#[test]
fn uc21_trip_between_hardware_ticks_keeps_physical_seconds_and_gate_order() -> Result<()> {
    let capture = Capture::run(10e-6, true)?;
    let dir = tempfile::tempdir()?;
    capture.write(dir.path(), capture.frames.len())?;
    capture.finish(dir.path(), capture.frames.len())?;
    let view = load_run_directory(dir.path());
    assert!(view.ok && view.is_complete, "{:?}", view.diagnostics);
    check_dataset(&view.dataset, &capture.frames);
    let events = &view.dataset.events;
    let i = events
        .iter()
        .position(|e| e.source == "protection.duty")
        .unwrap();
    let trip = &events[i];
    assert_ne!(trip.key.time_s, trip.key.tick as f64 / 1e12);
    assert!(!trip.state_changes.contains_key("tick"));
    assert_eq!(trip.state_changes["threshold"], 1.25);
    let gate = &events[i + 1];
    assert_eq!(gate.source, "gate.duty");
    assert_eq!(gate.key.time_s, trip.key.time_s);
    assert_eq!(gate.key.priority, trip.key.priority + 1);
    assert_eq!(gate.state_changes["right"], 0.);
    Ok(())
}

#[test]
fn uc21_corrupt_hardware_events_are_rejected_without_advancing_the_prefix() -> Result<()> {
    let capture = Capture::run(10e-6, false)?;
    let frame = &capture.frames[1];
    let index = |name: &str| {
        frame["events"]
            .as_array()
            .unwrap()
            .iter()
            .position(|e| e["source"] == name)
            .unwrap()
    };
    let mut trace = CircuitTrace::new(&capture.snapshot, &capture.worker)?;
    trace.observe(&capture.frames[0])?;
    for (src, key, value) in [
        ("adc.ready", "code", json!(2047)),
        ("adc.ready", "saturated", json!(true)),
        ("isr.start", "readyTick", json!(4)),
        ("isr.start", "writeTick", json!(10)),
        ("isr.write", "hardwareTick", json!(12)),
        ("isr.write", "shadow", json!(49)),
        ("pwm.compare", "right", json!(51)),
        ("pwm.load", "right", json!(49)),
    ] {
        let mut broken = frame.clone();
        broken["events"][index(src)][key] = value;
        assert!(trace.observe(&broken).is_err(), "错误接受了 {src}.{key}");
    }
    let mut swapped = frame.clone();
    swapped["events"]
        .as_array_mut()
        .unwrap()
        .swap(index("adc.ready"), index("isr.start"));
    assert!(trace.observe(&swapped).is_err(), "同刻先启动中断再转换就绪");
    let mut missing = frame.clone();
    missing["events"]
        .as_array_mut()
        .unwrap()
        .remove(index("isr.write"));
    assert!(trace.observe(&missing).is_err(), "漏写影子寄存器");
    for frame in &capture.frames[1..] {
        trace.observe(frame)?;
    }
    Ok(())
}
