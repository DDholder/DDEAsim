use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

const RESISTOR: &str = "Known 5 V / 10 ohm transient
Vd in 0 5
Vsense in vds 0
Rload vds 0 10
Vgate vgs 0 3
.save v(vds) i(vsense) v(vgs)
.tran 1e-9 1e-7 0 1e-9 uic
.end
";

fn sha(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn worker(root: &Path, lib: &Path, hash: &str, deck: &str) -> Command {
    fs::write(root.join("input.cir"), deck).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_ddea_spice"));
    command.current_dir(root).env_clear();
    if let Some(system) = env::var_os("SystemRoot") {
        command.env("SystemRoot", system);
    }
    for name in [
        "SPICE_SCRIPTS",
        "SPICE_USERINIT_DIR",
        "SPICE_LIB_DIR",
        "HOME",
        "USERPROFILE",
    ] {
        command.env(name, ".");
    }
    command
        .env("OMP_NUM_THREADS", "1")
        .arg(lib)
        .args(["input.cir", "raw.json", hash, &sha(deck)]);
    command
}

fn failure(root: &Path, output: Output) -> String {
    assert!(!output.status.success());
    assert!(!root.join("raw.json").exists());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!error.is_empty(), "Missing error: {}", output.status);
    error.into_owned()
}

#[test]
fn checks_both_hashes_and_rejects_scripts_before_loading() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let lib = root.join("not-a-library");
    fs::write(&lib, b"not a DLL").unwrap();
    let command = |text: &str| worker(root, &lib, &"0".repeat(64), text);
    let mut changed = command(RESISTOR);
    fs::write(root.join("input.cir"), "changed").unwrap();
    assert!(failure(root, changed.output().unwrap()).contains("Netlist SHA256 mismatch"));
    for directive in [
        ".CoNtRoL",
        ".include model.lib",
        ".lib device",
        "*# echo text",
    ] {
        let deck = RESISTOR.replace(".end", &format!("{directive}\n.end"));
        assert!(failure(root, command(&deck).output().unwrap()).contains("netlist"));
    }
    assert!(failure(root, command(RESISTOR).output().unwrap()).contains("Library SHA256 mismatch"));
    #[cfg(windows)]
    {
        let mut unsupported = worker(root, &lib, &sha("not a DLL"), RESISTOR);
        assert!(
            failure(root, unsupported.output().unwrap()).contains("Unsupported Windows solver")
        );
    }
    let mut relative = worker(
        root,
        Path::new("not-a-library"),
        &sha("not a DLL"),
        RESISTOR,
    );
    assert!(failure(root, relative.output().unwrap()).contains("absolute library path"));
}

fn real(root: &Path, deck: &str) -> Command {
    let lib = PathBuf::from(env::var_os("DDEA_NGSPICE").expect("DDEA_NGSPICE"));
    let hash = env::var("DDEA_NGSPICE_SHA256").expect("DDEA_NGSPICE_SHA256");
    worker(root, &lib, &hash.to_ascii_lowercase(), deck)
}

#[test]
#[ignore = "requires an authorized DDEA_NGSPICE and DDEA_NGSPICE_SHA256"]
fn real_callback_waveforms_have_expected_values_and_signs() {
    let window = RESISTOR
        .replace(".save", "Lload in out 1e-3 ic=0.25\nRout out 0 20\n.save")
        .replace("v(vgs)", "v(vgs) i(lload) v(out)");
    let add_sw = |deck: &str| {
        deck.replace(".save", "Vnode sw 0 -1.25\n.save")
            .replace("\n.tran", " v(sw)\n.tran")
    };
    for deck in [RESISTOR, &window, &add_sw(RESISTOR), &add_sw(&window)] {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let output = real(root, deck).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let wave: Value =
            serde_json::from_slice(&fs::read(root.join("raw.json")).unwrap()).unwrap();
        assert!(wave["solver"].as_str().unwrap().starts_with("ngspice-"));
        let time = wave["timeS"].as_array().unwrap();
        assert!(time.len() >= 100 && time.windows(2).all(|p| p[0].as_f64() < p[1].as_f64()));
        assert!((time.last().unwrap().as_f64().unwrap() - 1e-7).abs() < 1e-16);
        for (name, value) in [
            ("vdsV", 5.),
            ("idsA", 0.5),
            ("vgsV", 3.),
            ("iLA", 0.25),
            ("voutV", 5.),
            ("vswV", -1.25),
        ] {
            if (!deck.contains("i(lload)") && matches!(name, "iLA" | "voutV"))
                || (!deck.contains("v(sw)") && name == "vswV")
            {
                assert!(wave.get(name).is_none());
                continue;
            }
            let samples = wave[name].as_array().unwrap();
            assert_eq!(samples.len(), time.len());
            assert!(
                samples
                    .iter()
                    .all(|s| (s.as_f64().unwrap() - value).abs() < 1e-8),
                "{name}"
            );
        }
    }
    model_warning_is_reported_on_stderr_without_failing_the_run();
}

// 复用上面的实库回调环境，连同数据通道一起检查异步消息通道。
fn model_warning_is_reported_on_stderr_without_failing_the_run() {
    let dir = TempDir::new().unwrap();
    let deck = RESISTOR.replace(
        ".save",
        "Dextra 0 in dtest\n.model dtest D(badparam=1)\n.save",
    );
    let output = real(dir.path(), &deck).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty());
    let log = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    assert!(
        log.contains("model issue")
            && log.contains("badparam")
            && !log.contains("shared library")
            && !log.contains("spinit"),
        "{log}"
    );
}

#[test]
#[ignore = "requires an authorized DDEA_NGSPICE and DDEA_NGSPICE_SHA256"]
fn real_bad_circuits_do_not_publish_partial_results() {
    for deck in [
        RESISTOR.replace("Vgate vgs", "Vgate other"),
        RESISTOR.replace("v(vgs)", "v(vgs) v(sw)"),
        RESISTOR.replace("Rload vds 0 10", "Xbad vds 0 missing_subckt"),
    ] {
        let dir = TempDir::new().unwrap();
        let error = failure(dir.path(), real(dir.path(), &deck).output().unwrap());
        assert!(error.contains("ngspice"), "{error}");
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires the authorized official ngspice 46 Windows package"]
fn official_win46_rejects_startup_files_and_modified_dependencies() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let mut bad_env = real(root, RESISTOR);
    bad_env.env("SPICE_SCRIPTS", "..");
    assert!(failure(root, bad_env.output().unwrap()).contains("startup environment"));
    fs::write(root.join("spice.rc"), "echo unexpected").unwrap();
    assert!(
        failure(root, real(root, RESISTOR).output().unwrap()).contains("startup script: spice.rc")
    );
    let lib = root.join("ngspice.dll");
    fs::copy(env::var_os("DDEA_NGSPICE").unwrap(), &lib).unwrap();
    fs::write(root.join("libomp140.x86_64.dll"), "modified").unwrap();
    let hash = env::var("DDEA_NGSPICE_SHA256")
        .unwrap()
        .to_ascii_lowercase();
    let mut command = worker(root, &lib, &hash, RESISTOR);
    assert!(failure(root, command.output().unwrap()).contains("OpenMP dependency"));
}

#[test]
#[ignore = "requires an authorized DDEA_NGSPICE and DDEA_NGSPICE_SHA256"]
fn real_solver_can_be_killed_and_reaped() {
    let dir = TempDir::new().unwrap();
    let long = RESISTOR.replace("1e-7", "1e2");
    let mut child = real(dir.path(), &long).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(child.try_wait().unwrap().is_none());
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(!dir.path().join("raw.json").exists());
}
