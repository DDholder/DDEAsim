//! 用固定的 G1 验收夹具生成历史 P2 记录，供发布版重放和独立数值参考交叉核对。
//! 仅测试程序可以生成这些记录。没有工程路径、运行模式或固件输入参数。
#![cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]

use anyhow::{Context, Result};
use ddea_g1::{BuckRun, COMMITS, END_TICK};
use ddea_project::{Project, check_wiring_version, prepare_input, read_json};
use ddea_record::{Recorder, RunResult, publish_record, verify_record};
use serde_json::Value;
use std::{env, fs, path::PathBuf};

const CIRCUIT: &str = include_str!("../../../tests/g1/acceptance/buck.ddec");
const MODEL: &[u8] = include_bytes!("../../../tests/g1/acceptance/model.json");

#[test]
fn fixed_g1_archives() -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = env::var_os("DDEA_G1_TEST_ARCHIVES")
        .map(PathBuf::from)
        .unwrap_or_else(|| scratch.path().join("archives"));
    // 只写全新目录，不覆盖原始工程、其他验收证据或已有运行记录。
    fs::create_dir(&root)?;
    fs::write(root.join("model.json"), MODEL)?;
    for mode in ["open", "pi", "native", "hardware", "native-hardware"] {
        let mut document: Value = serde_json::from_str(CIRCUIT)?;
        document["experiment"]["workload"]["mode"] = mode.into();
        assert!(check_wiring_version(&document).is_err());
        let (base, snapshot) = prepare_input(&Project {
            source: root.join(format!("{mode}.ddec")),
            document,
        })?;
        let (mut run, info) = BuckRun::start(&snapshot, &base)?;
        assert_eq!(info["steps"], COMMITS);
        assert_eq!(info["mode"], mode);
        let record = root.join(mode);
        fs::create_dir(&record)?;
        fs::create_dir(record.join("snapshot"))?;
        fs::write(record.join("snapshot/input.json"), snapshot.to_string())?;
        {
            let mut recorder = Recorder::new(&record, 64, 4)?;
            for _ in 0..COMMITS {
                recorder.push(run.step()?)?;
            }
            recorder.flush()?;
        }
        publish_record(
            &record,
            &format!("g1-fixture-{mode}"),
            base.to_str().context("历史测试资源目录需要有效路径。")?,
            &snapshot,
            &RunResult {
                status: "completed".into(),
                last_seen: COMMITS,
                durable: COMMITS,
                final_commit_known: true,
                complete: true,
                ..Default::default()
            },
            &info,
            &["accepted".into(), "completed".into()],
        )?;
        let saved = read_json(record.join("snapshot/input.json"))?;
        assert_eq!(saved, snapshot);
        let manifest = read_json(record.join("manifest.json"))?;
        let frames = verify_record(&record, &manifest, &saved)?;
        assert_eq!(frames.len() as u64, COMMITS);
        let samples: usize = frames
            .iter()
            .map(|frame| frame["trace"].as_array().unwrap().len())
            .sum();
        assert_eq!(samples as u64, END_TICK + 1);
    }
    Ok(())
}
