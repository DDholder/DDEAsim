use ddea_project::{prepare_project, read_json};
use ddea_runtime::WorkerProcess;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command, time::Duration};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/platform/fixtures");
const WORKER: &str = env!("CARGO_BIN_EXE_ddea_worker");
const CLI: &str = env!("CARGO_BIN_EXE_ddea");

fn cli(dir: &Path, args: &[&str], expected: i32) -> Value {
    let output = Command::new(CLI)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(expected), "{args:?}: {output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["ok"], expected == 0, "{report}");
    report
}

#[test]
fn retransmissions_and_control_boundaries_never_clock_the_pi() -> anyhow::Result<()> {
    let snapshot = prepare_project(Path::new(FIXTURES).join("pi.ddea"))?;
    let worker = WorkerProcess::new(Path::new(WORKER), "pi-test", Duration::from_secs(5))?;
    let info = worker.request(1, "start", &snapshot["model"])?;
    assert_ne!(info["pid"], std::process::id());
    assert_eq!(info["steps"], 7);
    let send = |seq, cmd| worker.request(seq, cmd, &Value::Null);
    let first = send(2, "step")?;
    assert_eq!(first["values"]["duty"], 0.5);
    assert_eq!(send(2, "step")?, first);
    assert!(send(2, "pause").is_err());
    assert_eq!(send(3, "pause")?["s"], 1);
    assert!(send(4, "step").is_err());
    assert_eq!(send(4, "resume")?["s"], 1);
    let second = send(5, "step")?;
    assert_eq!(second["time"], 1e-5);
    assert_eq!(second["events"][0]["left"], 0.5);
    assert!((second["values"]["duty"].as_f64().unwrap() - 0.5101).abs() < 1e-12);
    assert!((send(6, "step")?["values"]["duty"].as_f64().unwrap() - 0.5102).abs() < 1e-12);
    assert_eq!(send(7, "cancel")?["s"], 3);
    Ok(())
}

#[test]
fn validate_does_not_start_a_worker_and_authorization_precedes_output() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let mut input = read_json(Path::new(FIXTURES).join("pi.ddea"))?;
    input["buildCommand"] = json!("untrusted");
    fs::write(dir.join("工程.ddea"), input.to_string())?;
    fs::copy(CLI, dir.join("alone.exe"))?;
    let checked = Command::new(dir.join("alone.exe"))
        .current_dir(dir)
        .args(["validate", "工程.ddea"])
        .output()?;
    assert!(checked.status.success(), "{checked:?}");
    let denied = cli(dir, &["run", "工程.ddea", "--out", "denied"], 5);
    assert_eq!(denied["diagnostics"][0]["pointer"], "/buildCommand");
    assert!(!dir.join("denied").exists());
    Ok(())
}

#[test]
fn frozen_replay_preserves_the_original_and_rejects_gaps() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    fs::copy(Path::new(FIXTURES).join("pi.ddea"), dir.join("pi.ddea"))?;
    let first = cli(dir, &["run", "pi.ddea", "--out", "original"], 0);
    assert_eq!(first["D"], 7);
    assert_eq!(first["simulated"], false);
    fs::write(dir.join("pi.ddea"), "{}")?;
    let manifest = dir.join("original/manifest.json");
    let before = fs::read(&manifest)?;
    cli(dir, &["replay", "original", "--out", "original/child"], 4);
    assert!(!dir.join("original/child").exists());
    let copied = cli(dir, &["replay", "original", "--out", "copy"], 0);
    assert_eq!(copied["match"], true);
    assert_ne!(copied["runId"], first["runId"]);
    assert_eq!(before, fs::read(manifest)?);
    fs::write(dir.join("copy/waves/1.index.json"), "{}")?;
    assert_eq!(cli(dir, &["recover", "copy"], 0)["D"], 0);
    let bad = cli(dir, &["replay", "copy", "--out", "refused"], 3);
    assert_eq!(bad["diagnostics"][0]["code"], "record.incomplete");
    assert!(!dir.join("refused").exists());
    Ok(())
}

#[test]
#[cfg(windows)]
fn reject_nonlocal_roots() {
    for name in [
        r"\\server\share",
        r"\\?\C:\root",
        r"\\.\C:\root",
        r"C:relative",
        "C:/\0",
    ] {
        assert!(!ddea_cli::local_root(Path::new(name)), "{name:?}");
    }
    assert!(ddea_cli::local_root(Path::new("C:/普通目录")));
}

#[test]
#[cfg(windows)]
fn tampered_firmware_cannot_run_in_a_private_installation() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/g1/acceptance");
    let mut input = read_json(fixtures.join("buck.ddec"))?;
    input["experiment"]["workload"]["mode"] = json!("native");
    fs::write(dir.join("native.ddec"), input.to_string())?;
    fs::copy(fixtures.join("model.json"), dir.join("model.json"))?;
    fs::copy(CLI, dir.join("ddea.exe"))?;
    fs::copy(WORKER, dir.join("ddea_worker.exe"))?;
    let name = "ddea_g1_firmware.dll";
    let mut bytes = fs::read(Path::new(WORKER).with_file_name(name))?;
    bytes.push(1);
    fs::write(dir.join(name), bytes)?;
    let result = Command::new(dir.join("ddea.exe"))
        .current_dir(dir)
        .args(["run", "native.ddec", "--out", "failed"])
        .output()?;
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let report: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(report["diagnostics"][0]["code"], "circuit.wiring_version");
    assert!(!dir.join("failed").exists());
    // 历史快照还可能进入重放工作进程，须独立复查固件。
    let snapshot = prepare_project(dir.join("native.ddec"))?;
    let worker = WorkerProcess::new(
        &dir.join("ddea_worker.exe"),
        "firmware-check",
        Duration::from_secs(5),
    )?;
    let error = worker
        .request(
            1,
            "start",
            &json!({"format":ddea_cli::BUCK_START,
        "snapshot":snapshot,"projectRoot":dir}),
        )
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("G1 firmware rejected"),
        "{error:#}"
    );
    Ok(())
}
