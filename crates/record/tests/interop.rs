//! Optional compatibility check against a complete, 64-frame-block P2 run
//! made by the original C++ worker. No files in the supplied run are changed.
use anyhow::{Result, ensure};
use ddea_project::read_json;
use ddea_record::{Recorder, RunResult, publish_record, verify_record};
use std::{fs, path::PathBuf};

#[test]
#[ignore = "set DDEA_CPP_RECORD to a C++ P2 run directory"]
fn cpp_round_trip() -> Result<()> {
    let dir = PathBuf::from(std::env::var_os("DDEA_CPP_RECORD").expect("set DDEA_CPP_RECORD"));
    let manifest = read_json(dir.join("manifest.json"))?;
    let snapshot = read_json(dir.join("snapshot/input.json"))?;
    let count = manifest["D"].as_u64().unwrap();
    assert_eq!(Recorder::recover(&dir), count);
    let frames = verify_record(&dir, &manifest, &snapshot)?;
    let output = tempfile::tempdir()?;
    let mut recorder = Recorder::new(output.path(), 64, 4)?;
    for frame in frames {
        recorder.push(frame)?;
    }
    recorder.flush()?;
    assert_eq!(recorder.durable(), count);
    let result = RunResult {
        status: "completed".into(),
        error: String::new(),
        durable: count,
        last_seen: count,
        final_commit_known: true,
        complete: true,
    };
    let transitions: Vec<String> = serde_json::from_value(manifest["transitions"].clone())?;
    let rebuilt = publish_record(
        output.path(),
        manifest["runId"].as_str().unwrap(),
        manifest["projectRoot"].as_str().unwrap(),
        &snapshot,
        &result,
        &manifest["worker"],
        &transitions,
    )?;
    assert_eq!(rebuilt, manifest);
    let compare = |file: &str| -> Result<()> {
        ensure!(
            fs::read(dir.join(file))? == fs::read(output.path().join(file))?,
            "different bytes: {file}"
        );
        Ok(())
    };
    for file in [
        "events.jsonl",
        "manifest.json",
        "metrics.json",
        "diagnostics.jsonl",
    ] {
        compare(file)?;
    }
    for block in 1..=count.div_ceil(64) {
        compare(&format!("waves/{block}.json"))?;
        compare(&format!("waves/{block}.index.json"))?;
    }
    println!("Rebuilt {count} commits: all P2 evidence bytes match C++");
    Ok(())
}
