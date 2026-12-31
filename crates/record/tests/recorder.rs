use anyhow::Result;
use ddea_project::{canonical_json, read_json};
use ddea_record::Recorder;
use serde_json::{Value, json};
use std::{fs, path::Path, sync::atomic::AtomicBool};
use tempfile::tempdir;

fn frame(s: u64) -> Value {
    json!({"s": s, "time": ((s - 1)/2) as f64 * 1e-6, "microstep": (s-1)%2,
           "values": {"y": s as f64 * 0.25}, "units": {"y":"V"}, "events": []})
}

fn transition(s: u64) -> Value {
    let mut value = frame(s);
    value["events"] = json!([{"left":0.1,"right":0.5,"source":"pi","priority":7},
                             {"left":0.5,"right":0.9,"source":"pwm"}]);
    value
}

fn prefix(dir: &Path, expected: &[Value]) {
    assert_eq!(Recorder::recover(dir), expected.len() as u64);
    assert_eq!(Recorder::read_verified(dir), expected);
}

#[test]
fn pause_resume_and_empty_event_coverage() -> Result<()> {
    let temp = tempdir()?;
    let dir = temp.path();
    let expected = [
        frame(1),
        transition(2),
        frame(3),
        frame(4),
        frame(5),
        transition(6),
    ];
    {
        let mut recorder = Recorder::new(dir, 3, 1)?;
        recorder.flush()?;
        prefix(dir, &[]);
        recorder.push(frame(1))?;
        recorder.push(transition(2))?;
        assert_eq!(recorder.durable(), 0);
        recorder.flush()?;
        recorder.flush()?;
        assert_eq!(recorder.durable(), 2);
        prefix(dir, &expected[..2]);
        let wave = read_json(dir.join("waves/1.json"))?;
        assert_eq!(wave["timeUnit"], "s");
        assert_eq!(wave["signals"]["y"], "V");
        let log = fs::read_to_string(dir.join("events.jsonl"))?;
        let events = log
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<serde_json::Result<Vec<_>>>()?;
        assert_eq!(
            events,
            [
                json!({"s":2,"time":0.0,"microstep":1,"eventIndex":0,"left":0.1,"right":0.5,"source":"pi","priority":7}),
                json!({"s":2,"time":0.0,"microstep":1,"eventIndex":1,"left":0.5,"right":0.9,"source":"pwm"})
            ]
        );
        for i in 3..=5 {
            recorder.push(frame(i))?;
        }
        recorder.flush()?;
        let index = read_json(dir.join("waves/2.index.json"))?;
        assert_eq!(
            index["events"],
            json!({"first":3,"last":5,"count":0,"bytes":0,"offset":log.len(),"fnv1a64":14695981039346656037_u64})
        );
        recorder.push(transition(6))?; // drop flushes the partial block
    }
    prefix(dir, &expected);
    assert!(Recorder::new(dir, 64, 4).is_err());
    prefix(dir, &expected);
    Ok(())
}

#[test]
fn canonical_wire_bytes_and_independent_fnv() -> Result<()> {
    let temp = tempdir()?;
    let dir = temp.path();
    let mut recorder = Recorder::new(dir, 1, 1)?;
    recorder.push(json!({"s":1,"time":1e-7,"microstep":0,"values":{"y":0.25},
        "events":[{"left":0.5,"right":0.9,"source":"pwm"}]}))?;
    recorder.flush()?;
    assert_eq!(
        fs::read_to_string(dir.join("waves/1.json"))?,
        r#"{"block":1,"dictionaryVersion":1,"frames":[{"events":[{"left":0.5,"right":0.9,"source":"pwm"}],"microstep":0,"s":1,"time":1e-07,"values":{"y":0.25}}],"signals":{"y":null},"timeUnit":"s","version":1}"#
    );
    // Independently calculated over compact UTF-8 bytes, including the log's LF.
    assert_eq!(
        fs::read_to_string(dir.join("waves/1.index.json"))?,
        r#"{"block":1,"events":{"bytes":88,"count":1,"first":1,"fnv1a64":12848063142145851858,"last":1,"offset":0},"first":1,"last":1,"version":1,"waveBytes":198,"waveFnv1a64":14372090994888314658}"#
    );
    Ok(())
}

#[test]
fn signal_dictionary_and_event_overrides_keep_canonical_order() -> Result<()> {
    let temp = tempdir()?;
    let dir = temp.path();
    let mut recorder = Recorder::new(dir, 3, 1)?;
    let mut frames = [frame(1), frame(2), frame(3)];
    frames[0]["values"] = json!({"y":1.0,"a":0.0,"z":1.0});
    frames[0]["units"] = json!({"y":"V","z":"A","unrecorded":"J"});
    frames[1]["values"] = json!({"y":2.0,"b":0.0,"z":2.0});
    frames[1]["units"] = json!({"y":"mV","z":null});
    frames[2]["units"] = json!({});
    frames[2]["events"] = json!([
        {"source":"gate","left":1,"right":0,"s":9,"time":99,"eventIndex":8,"microstep":9},
        {"source":"task","left":0,"right":1,"tick":3,"sequence":7,"clockId":"clk",
         "microstep":5,"inputs":{"a":1},"state":{"v":[1,2]}}
    ]);
    for item in &frames {
        recorder.push(item.clone())?;
    }
    recorder.flush()?;
    let expected = json!({
        "block":1,"dictionaryVersion":1,"frames":frames,"signals":{"a":null,"b":null,"y":"mV","z":null},
        "timeUnit":"s","version":1
    });
    assert_eq!(
        fs::read_to_string(dir.join("waves/1.json"))?,
        canonical_json(&expected)
    );
    let events = [
        json!({"source":"gate","left":1,"right":0,"s":3,"time":1e-6,"eventIndex":0,"microstep":0}),
        json!({"source":"task","left":0,"right":1,"s":3,"time":1e-6,"eventIndex":1,
               "tick":3,"sequence":7,"clockId":"clk","microstep":5,"inputs":{"a":1},"state":{"v":[1,2]}}),
    ];
    let expected = events.map(|row| canonical_json(&row) + "\n").concat();
    assert_eq!(fs::read_to_string(dir.join("events.jsonl"))?, expected);
    prefix(dir, &frames);
    Ok(())
}

#[test]
fn empty_event_block_rejects_a_changed_log() -> Result<()> {
    let temp = tempdir()?;
    let dir = temp.path();
    let mut recorder = Recorder::new(dir, 1, 1)?;
    recorder.push(frame(1))?;
    recorder.flush()?;
    fs::write(dir.join("events.jsonl"), b"unexpected")?;
    recorder.push(frame(2))?;
    assert!(recorder.flush().is_err());
    assert_eq!(recorder.durable(), 1);
    assert!(!dir.join("waves/2.index.json").exists());
    prefix(dir, &[frame(1)]);
    Ok(())
}

#[test]
fn backpressure_and_retry_after_cancellation() -> Result<()> {
    let temp = tempdir()?;
    let mut recorder = Recorder::new(temp.path(), 2, 1)?;
    let stop = AtomicBool::new(true);
    let mut expected = Vec::new();
    for i in 1..=65 {
        let item = if i % 3 == 0 { transition(i) } else { frame(i) };
        if i == 4 {
            assert!(recorder.push_until(item.clone(), &stop).is_err());
        }
        recorder.push(item.clone())?;
        expected.push(item);
        if i % 2 == 0 {
            assert!(recorder.durable() >= i - 2);
        }
    }
    assert!(recorder.flush_until(&stop).is_err());
    recorder.flush()?;
    assert_eq!(recorder.durable(), 65);
    prefix(temp.path(), &expected);
    Ok(())
}

#[test]
fn corruption_never_skips_a_block_or_reads_unindexed_suffixes() -> Result<()> {
    let temp = tempdir()?;
    let dir = temp.path();
    let wave = dir.join("waves/2.json");
    let index = dir.join("waves/2.index.json");
    let events = dir.join("events.jsonl");
    let frames = [transition(1), transition(2), transition(3)];
    let mut recorder = Recorder::new(dir, 1, 1)?;
    for item in &frames {
        recorder.push(item.clone())?;
    }
    recorder.flush()?;
    prefix(dir, &frames);
    let original_wave = fs::read(&wave)?;
    let mut changed = read_json(&wave)?;
    changed["frames"][0]["values"]["y"] = 0.6.into();
    let bytes = canonical_json(&changed);
    assert_eq!(bytes.len(), original_wave.len());
    fs::write(&wave, bytes)?;
    prefix(dir, &frames[..1]);
    fs::write(&wave, original_wave)?;
    prefix(dir, &frames);
    let original_index = fs::read(&index)?;
    let mut broken = read_json(&index)?;
    let offset = broken["events"]["offset"].as_u64().unwrap() as usize;
    broken["events"]["offset"] = u64::MAX.into();
    fs::write(&index, canonical_json(&broken))?;
    prefix(dir, &frames[..1]);
    fs::rename(&index, dir.join("waves/2.index.json.tmp"))?;
    prefix(dir, &frames[..1]);
    fs::write(&index, original_index)?;
    let mut log = fs::read(&events)?;
    log.extend_from_slice(b"{unfinished");
    fs::write(&events, &log)?;
    prefix(dir, &frames);
    log[offset] = b'!';
    fs::write(&events, &log)?;
    prefix(dir, &frames[..1]);
    fs::write(&events, &log[..offset - 1])?;
    prefix(dir, &[]);
    Ok(())
}

#[test]
fn invalid_frames_and_sticky_writer_failures() -> Result<()> {
    let temp = tempdir()?;
    let dir = temp.path();
    assert!(Recorder::new(dir, 0, 1).is_err());
    assert!(Recorder::new(dir, 1, 0).is_err());
    assert!(Recorder::new(&dir.join("missing"), 1, 1).is_err());
    {
        let mut recorder = Recorder::new(dir, 1, 1)?;
        assert!(recorder.push(frame(2)).is_err());
        let mut invalid = transition(1);
        invalid["events"][0].as_object_mut().unwrap().remove("left");
        assert!(recorder.push(invalid).is_err());
        let mut invalid = frame(1);
        invalid["values"]["y"] = f64::NAN.into();
        assert!(recorder.push(invalid).is_err());
        recorder.push(frame(1))?;
        recorder.flush()?;
        assert!(recorder.push(frame(1)).is_err());
        fs::create_dir(dir.join("waves/2.index.json.tmp"))?;
        recorder.push(transition(2))?;
        let failure = recorder.push(frame(3)).unwrap_err();
        assert_eq!(
            failure.to_string(),
            recorder.flush().unwrap_err().to_string()
        );
        assert_eq!(recorder.durable(), 1);
    }
    assert!(dir.join("waves/2.json").exists());
    assert!(fs::metadata(dir.join("events.jsonl"))?.len() > 0);
    prefix(dir, &[frame(1)]);
    fs::remove_file(dir.join("events.jsonl"))?;
    prefix(dir, &[]);
    let temp = tempdir()?;
    let mut recorder = Recorder::new(temp.path(), 1, 1)?;
    fs::remove_dir(temp.path().join("waves"))?;
    recorder.push(frame(1))?;
    assert!(recorder.flush().is_err());
    assert_eq!(recorder.durable(), 0);
    prefix(temp.path(), &[]);
    Ok(())
}
