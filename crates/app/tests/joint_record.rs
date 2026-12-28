//! UC18 双实例联合记录必须能按物理时刻查看，损坏的控制拍不得推进已验证前缀。
use anyhow::Result;
use ddea_app::{WaveformDataset, load_live_run_prefix, load_run_directory};
use ddea_compiler::CircuitRun;
use ddea_project::{prepare_entry, read_json};
use ddea_record::{
    CircuitTrace, Recorder, RunResult, circuit_worker, publish_record, verify_record,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

struct Dual {
    root: PathBuf,
    snapshot: Value,
    worker: Value,
    frames: Vec<Value>,
}

impl Dual {
    fn run() -> Result<Self> {
        let (root, snapshot) = prepare_entry(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/control/unified/joint/dual.ddec"),
        )?;
        let worker = circuit_worker(&snapshot)?;
        let mut trace = CircuitTrace::new(&snapshot, &worker)?;
        let (mut run, plan) = CircuitRun::start(&snapshot, &root)?;
        assert_eq!(plan["planDigest"], worker["planDigest"]);
        assert_eq!(worker["steps"], 21);
        let frames = (0..21)
            .map(|_| trace.observe_sample(run.step()?))
            .collect::<Result<_>>()?;
        Ok(Self {
            root,
            snapshot,
            worker,
            frames,
        })
    }

    fn publish(&self, dir: &Path) -> Result<()> {
        fs::create_dir(dir.join("snapshot"))?;
        fs::write(
            dir.join("snapshot/input.json"),
            serde_json::to_vec(&self.snapshot)?,
        )?;
        let mut recorder = Recorder::new(dir, 4, 2)?;
        for frame in &self.frames {
            recorder.push(frame.clone())?;
        }
        recorder.flush()?;
        let terminal = RunResult {
            status: "completed".into(),
            last_seen: 21,
            durable: recorder.durable(),
            final_commit_known: true,
            complete: true,
            ..Default::default()
        };
        publish_record(
            dir,
            "uc18-dual",
            &self.root.to_string_lossy(),
            &self.snapshot,
            &terminal,
            &self.worker,
            &[],
        )?;
        Ok(())
    }

    fn check_dataset(&self, data: &WaveformDataset, n: usize) {
        assert_eq!(data.timescale.tick_seconds, 1e-12);
        let channels = self.worker["channels"].as_array().unwrap();
        assert_eq!(data.signals.len(), channels.len());
        for (series, channel) in data.signals.iter().zip(channels) {
            let id = &series.descriptor.id;
            assert_eq!(channel["id"], *id);
            assert_eq!(channel["unit"], series.descriptor.unit);
            assert_eq!(series.samples.len(), n);
            for (i, sample) in series.samples.iter().enumerate() {
                assert_eq!(channel["side"], sample.side.as_str());
                assert_eq!(sample.time, self.frames[i]["time"].as_f64().unwrap());
                assert_eq!(sample.value, self.frames[i]["values"][id].as_f64().unwrap());
            }
        }
        let raw = self.frames[..n]
            .iter()
            .flat_map(|f| f["events"].as_array().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(data.events.len(), raw.len());
        let mut priority = 0;
        let mut previous = None;
        for (i, (event, source)) in data.events.iter().zip(raw).enumerate() {
            let time = source["eventTime"].as_f64().unwrap();
            let tick = (time * 1e12).round() as u64;
            assert!((event.key.time_s - time).abs() < 1e-15);
            assert_eq!(event.key.tick, tick);
            assert_eq!(event.key.sequence, i as u64);
            assert_eq!(
                event.key.microstep as u64,
                source["microstep"].as_u64().unwrap_or(0)
            );
            assert_eq!(event.source, source["source"]);
            assert_eq!(event.key.stable_id, event.source);
            priority = if previous == Some(tick) {
                priority + 1
            } else {
                0
            };
            assert_eq!(event.key.priority, priority);
            previous = Some(tick);
            let mut fields = source.as_object().unwrap().clone();
            fields.remove("source");
            fields.remove("eventTime");
            assert_eq!(json!(event.state_changes), Value::Object(fields));
            if let Some(drive) = event.source.strip_prefix("gate.") {
                let gate = event.circuit_gate.as_ref().unwrap();
                assert_eq!(gate.signal, format!("G{}", json!([drive])));
                assert_eq!(
                    gate.component.as_deref(),
                    Some(if drive == "dutyA" { "QA" } else { "QB" })
                );
            } else {
                assert!(event.circuit_gate.is_none());
            }
        }
    }
}

#[test]
fn uc18_dual_record_directory_and_live_prefix() -> Result<()> {
    let dual = Dual::run()?;
    let generated;
    let dir = if let Some(path) = std::env::var_os("DDEA_U4_RECORD") {
        PathBuf::from(path)
    } else {
        // 常规测试使用真实双实例求解结果，专项验收读取工作进程发布的同一工况。
        generated = tempfile::tempdir()?;
        dual.publish(generated.path())?;
        generated.path().to_owned()
    };
    let snapshot = read_json(dir.join("snapshot/input.json"))?;
    let manifest = read_json(dir.join("manifest.json"))?;
    assert_eq!(snapshot["digest"], dual.snapshot["digest"]);
    assert_eq!(manifest["engine"], "circuit-l1/1");
    assert_eq!(manifest["worker"]["planDigest"], dual.worker["planDigest"]);
    assert_eq!(verify_record(&dir, &manifest, &snapshot)?, dual.frames);
    let live = load_live_run_prefix(&dir, &snapshot, "uc18-live", "paused", Some(11), 8);
    assert!(live.ok && !live.is_complete, "{:?}", live.diagnostics);
    assert_eq!(live.verified_prefix_d, 8);
    assert_eq!(live.last_commit_s, Some(11));
    dual.check_dataset(&live.dataset, 8);
    let view = load_run_directory(&dir);
    assert!(
        view.ok && view.simulated && view.is_complete && view.snapshot_valid,
        "{:?}",
        view.diagnostics
    );
    assert_eq!(view.last_commit_s, Some(21));
    assert_eq!(view.verified_prefix_d, 21);
    assert_eq!(view.verified_event_seq, 21);
    assert_eq!(view.indexed_seq, 21);
    assert!(view.verified_block_count > 0);
    assert_eq!(view.waves_dir, Some(dir.join("waves")));
    assert_eq!(view.events_path, Some(dir.join("events.jsonl")));
    dual.check_dataset(&view.dataset, 21);
    for (instance, tick) in [("ctrlA", 30_000_000), ("ctrlB", 60_000_000)] {
        let controller = view
            .dataset
            .events
            .iter()
            .filter(|e| {
                e.source == "controller.out" && e.state_changes["path"] == json!([instance])
            })
            .collect::<Vec<_>>();
        assert_eq!(controller.len(), 10);
        for (k, event) in controller.iter().enumerate() {
            assert_eq!(event.key.tick, k as u64 * 10_000_000);
            assert_eq!(event.state_changes["sequence"], k);
            assert_eq!(event.state_changes["clockId"], "sample");
            assert_eq!(
                event.state_changes["state"]["reset"],
                event.key.tick == tick
            );
        }
    }
    Ok(())
}

#[test]
fn uc18_rejected_joint_events_do_not_consume_the_frame() -> Result<()> {
    let dual = Dual::run()?;
    // 第二次触发时已有非零积分和待装载命令，末个实例或驱动失败也须整体回滚。
    let candidate = &dual.frames[2];
    let events = candidate["events"].as_array().unwrap();
    let index = |name: &str| {
        events
            .iter()
            .position(|e| {
                e["source"] == name && (e["path"] == json!(["ctrlB"]) || e["drive"] == "dutyB")
            })
            .unwrap()
    };
    let sample = index("control.sample");
    let controller = index("controller.out");
    let sense = index("sense.out");
    let load = index("pwm.load");
    let write = index("isr.write");
    assert!(load < sample && sample < write);
    let reject = |name: &str, broken: Value| -> Result<()> {
        let mut trace = CircuitTrace::new(&dual.snapshot, &dual.worker)?;
        for frame in &dual.frames[..2] {
            trace.observe(frame)?;
        }
        assert!(trace.observe(&broken).is_err(), "错误接受了{name}");
        for frame in &dual.frames[2..] {
            trace.observe(frame)?;
        }
        Ok(())
    };
    let mut missing = candidate.clone();
    missing["events"].as_array_mut().unwrap().remove(sample);
    reject("漏采样", missing)?;
    let mut skipped = candidate.clone();
    skipped["events"].as_array_mut().unwrap().remove(controller);
    reject("漏更新", skipped)?;
    let mut unknown = candidate.clone();
    unknown["events"][controller]["path"] = json!(["ctrlA"]);
    reject("错误的实例路径", unknown)?;
    let mut renamed = candidate.clone();
    let inputs = renamed["events"][sample]["inputs"].as_object_mut().unwrap();
    let current = inputs.remove("current").unwrap();
    inputs.insert("currentB".into(), current);
    reject("同长度的错误输入字典", renamed)?;
    let mut swapped = candidate.clone();
    swapped["events"].as_array_mut().unwrap().swap(load, write);
    reject("同步驱动先写再装载", swapped)?;
    let mut early = candidate.clone();
    let list = early["events"].as_array_mut().unwrap();
    let command = list.remove(write);
    list.insert(sample, command);
    reject("提前到控制拍之前的写入", early)?;
    let mut wrong_command = candidate.clone();
    wrong_command["events"][write]["right"] = json!(0.35);
    reject("范围合法但与控制器不符的占空比", wrong_command)?;
    let mut wrong_sample = candidate.clone();
    wrong_sample["events"][sample]["inputs"]["current"] = json!(-5.);
    reject("错误的输入采样值", wrong_sample)?;
    let mut wrong_consumer = candidate.clone();
    wrong_consumer["events"][sense]["inputs"]["in"] = json!(-5.);
    reject("与采样不符的块输入", wrong_consumer)?;
    let mut wrong_hold = candidate.clone();
    wrong_hold["values"][r#"Y["currentB"]"#] = json!(-5.);
    reject("错误的电流保持通道", wrong_hold)?;
    Ok(())
}
