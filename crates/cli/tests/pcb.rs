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
fn v61_eka_analyses_export_and_reject_mixed_definitions() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let run = |args: &[&str], code| invoke(path, args, code);
    let go = |name: &str| run(&["analyze", "eka", "--preset", name, "--out", name], 0);
    for name in [
        "buck",
        "closed-loop",
        "load",
        "parasitics-quick",
        "relocated-quick",
        "pdn-quick",
        "pdn-removed-quick",
    ] {
        let result = go(name);
        assert_eq!(result["record"]["converged"], true);
        assert_eq!(result["record"], run(&["verify", name], 0)["record"]);
    }
    let get = |name: &str| std::fs::read_to_string(path.join(name)).unwrap();
    assert_eq!(get("load/load.csv").lines().count(), 22);
    assert_eq!(get("buck/buck.csv").lines().count(), 8001);
    assert!(get("pdn-quick/branches.csv").contains("电流实部"));
    assert!(get("pdn-quick/impedance.csv").contains("展开相位"));
    let pair = run(
        &[
            "compare",
            "parasitics-quick",
            "relocated-quick",
            "--out",
            "对照.md",
        ],
        0,
    );
    assert_eq!(pair["comparison"]["comparable"], true);
    assert_eq!(pair["comparison"]["rows"][0]["verdict"], "增大");
    assert!(get("对照.md").contains("两版末档"));
    run(
        &[
            "compare",
            "parasitics-quick",
            "relocated-quick",
            "--out",
            "对照.md",
        ],
        4,
    );
    let again = run(&["compare", "parasitics-quick", "parasitics-quick"], 0);
    assert_eq!(
        again["comparison"]["rows"][0]["verdict"],
        "当前分辨率下差异未分辨"
    );
    assert_eq!(
        run(&["compare", "buck", "load"], 0)["comparison"]["comparable"],
        false
    );
    for name in ["emi", "emi-filtered"] {
        let v = run(
            &[
                "analyze",
                "eka",
                "--preset",
                name,
                "--source-from",
                "buck",
                "--out",
                name,
            ],
            0,
        );
        assert_eq!(v["record"], run(&["verify", name], 0)["record"]);
    }
    let ab = run(&["compare", "emi", "emi-filtered", "--out", "接收机.md"], 0);
    assert_eq!(ab["comparison"]["comparable"], true);
    assert_eq!(ab["comparison"]["bands"].as_array().unwrap().len(), 12);
    assert!(get("接收机.md").contains("同频衰减"));
    assert!(get("emi/spectrum.csv").contains("差模实部"));
    let mut changed: Value = serde_json::from_str(&get("emi/experiment.json")).unwrap();
    changed["settings"]["receiver"]["rbwHz"] = serde_json::json!(40000.);
    std::fs::write(
        path.join("接收机.json"),
        serde_json::to_vec(&changed).unwrap(),
    )
    .unwrap();
    run(
        &[
            "analyze",
            "eka",
            "--settings",
            "接收机.json",
            "--out",
            "不同带宽",
        ],
        0,
    );
    assert_eq!(
        run(&["compare", "emi", "不同带宽"], 0)["comparison"]["comparable"],
        false
    );
    run(
        &[
            "analyze",
            "eka",
            "--preset",
            "emi",
            "--source-from",
            "load",
            "--out",
            "错误来源",
        ],
        2,
    );
    run(
        &[
            "plan",
            "eka",
            "--preset",
            "pdn-quick",
            "--temperature-from",
            "buck",
        ],
        2,
    );
}
#[test]
fn v27_convection_and_hot_reference() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let run = |args: &[&str], code| invoke(path, args, code);
    run(
        &["analyze", "eka", "--preset", "thermal", "--out", "基准"],
        0,
    );
    let mut t = run(&["plan", "eka", "--preset", "thermal"], 0)["experiment"].clone();
    let old = t["settings"]["topHWpm2k"].as_f64().unwrap();
    t["settings"]["topHWpm2k"] = serde_json::json!(old * 2.);
    let alt = path.join("参数.json");
    std::fs::write(&alt, serde_json::to_vec(&t).unwrap()).unwrap();
    run(
        &["analyze", "eka", "--settings", "参数.json", "--out", "对流"],
        0,
    );
    let pair = run(&["compare", "基准", "对流"], 0);
    assert_eq!(pair["comparison"]["comparable"], true);
    assert!(pair["comparison"]["rows"][0]["delta"].as_f64().unwrap() < 0.);
    t["settings"]["ambientC"] = serde_json::json!(40.);
    std::fs::write(&alt, serde_json::to_vec(&t).unwrap()).unwrap();
    run(
        &[
            "analyze",
            "eka",
            "--settings",
            "参数.json",
            "--out",
            "改变环境",
        ],
        0,
    );
    assert_eq!(
        run(&["compare", "基准", "改变环境"], 0)["comparison"]["comparable"],
        false
    );
    let hot = run(
        &[
            "analyze",
            "eka",
            "--preset",
            "pdn-quick",
            "--temperature-from",
            "基准",
            "--out",
            "热态",
        ],
        0,
    );
    let warm = run(
        &[
            "analyze",
            "热态/study.json",
            "--settings",
            "热态/experiment.json",
            "--out",
            "异地复算",
        ],
        0,
    );
    assert_eq!(hot["record"]["metrics"], warm["record"]["metrics"]);
    assert_eq!(hot["record"]["inputDigest"], warm["record"]["inputDigest"]);
    let mut p = run(
        &[
            "plan",
            "eka",
            "--preset",
            "pdn-quick",
            "--temperature-from",
            "基准",
        ],
        0,
    )["experiment"]
        .clone();
    p["settings"]["temperature"]["meanC"] = serde_json::json!(60.);
    std::fs::write(&alt, serde_json::to_vec(&p).unwrap()).unwrap();
    run(&["plan", "eka", "--settings", "参数.json"], 2);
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
