//! 从外部进程验证命令行参数、JSON 结果和进度分流。
use serde_json::Value;
use std::{path::Path, process::Command};

fn invoke(dir: &Path, args: &[&str], code: i32) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ddea"))
        .current_dir(dir)
        .arg("pcb")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    if args.contains(&"--progress") {
        let events: Vec<Value> = std::str::from_utf8(&out.stderr)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            events.last().unwrap()["stage"],
            if code == 0 { "completed" } else { "cancelled" }
        );
    }
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["ok"], code == 0);
    result
}

#[test]
fn experiment_roundtrip_and_failures() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let run = |args: &[&str], code| invoke(dir, args, code);
    let plan = run(&["plan", "eka", "--preset", "thermal"], 0);
    assert_eq!(plan["preview"]["kind"], "thermal");
    assert_eq!(plan["preview"]["estimate"].as_array().unwrap().len(), 3);
    let a = run(
        &[
            "analyze",
            "eka",
            "--preset",
            "thermal",
            "--out",
            "热场",
            "--progress",
        ],
        0,
    );
    let record = &a["record"];
    assert_eq!(record["format"], "ddea.pcb.experiment/1");
    assert_eq!(record["converged"], true);
    assert_eq!(run(&["verify", "热场"], 0)["record"], *record);
    let repeat = run(
        &[
            "analyze",
            "热场/study.json",
            "--settings",
            "热场/experiment.json",
            "--out",
            "复算",
        ],
        0,
    );
    assert_eq!(repeat["record"]["metrics"], record["metrics"]);
    assert_eq!(repeat["record"]["inputDigest"], record["inputDigest"]);
    run(
        &[
            "analyze",
            "eka",
            "--preset",
            "thermal",
            "--out",
            "取消",
            "--cancel-file",
            "热场/study.json",
            "--progress",
        ],
        130,
    );
    assert!(!dir.join("取消/manifest.json").is_file());
    run(
        &["analyze", "eka", "--preset", "thermal", "--out", "热场"],
        4,
    );
    run(
        &["analyze", "eka", "--preset", "不存在", "--out", "无效"],
        2,
    );
    run(
        &[
            "analyze", "eka", "--preset", "thermal", "--out", "无效", "--preset", "pdn",
        ],
        1,
    );
    assert!(!dir.join("无效").exists());
    std::fs::write(dir.join("热场/result.json"), b"{}").unwrap();
    run(&["verify", "热场"], 3);
    assert_eq!(run(&["verify", "复算"], 0)["record"], repeat["record"]);
}

#[test]
fn command_roundtrip_and_cancel() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let run = |args: &[&str], code| invoke(dir, args, code);
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/pcb/");
    let study = format!("{root}studies/t01.json");
    let input = format!("{root}analytical/strip_50mm.json");
    let board = run(&["inspect", &input], 0);
    assert_eq!(board["board"]["version"], "PCB-T01");
    let preview = run(&["preview", &study], 0);
    let receipt = run(&["run", &study, "--out", "first", "--progress"], 0);
    assert_eq!(
        receipt["record"]["inputDigest"],
        preview["preview"]["inputDigest"]
    );
    let reopened = run(&["verify", "first"], 0);
    assert_eq!(receipt["record"], reopened["record"]);
    let repeated = run(&["run", "first/study.json", "--out", "second"], 0);
    assert_eq!(
        receipt["record"]["inputDigest"],
        repeated["record"]["inputDigest"]
    );
    let same = run(&["compare", "first", "second", "--out", "compare.md"], 0);
    assert_eq!(same["comparison"]["comparable"], true);
    assert_eq!(same["comparison"]["voltageDropV"]["resolved"], false);
    assert!(dir.join("compare.md").is_file());
    run(&["run", &study, "--out", "first"], 4);
    run(
        &[
            "run",
            &study,
            "--out",
            "cancelled",
            "--cancel-file",
            "compare.md",
            "--progress",
        ],
        130,
    );
    run(&["verify", "cancelled"], 3);
    run(&["run", &study, "--out", "invalid", "--unknown"], 1);
    assert!(!dir.join("invalid").exists());
    assert_eq!(run(&["verify", "first"], 0)["record"], reopened["record"]);
}
