//! A harness-free test executable doubles as its own worker; no fault injection
//! or native test hooks are linked into the product worker.
use anyhow::{Result, bail, ensure};
use ddea_record::Recorder;
use ddea_runtime::{RunSession, WorkerProcess, serve_worker};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process, thread,
    time::{Duration, Instant},
};
use tempfile::tempdir;

#[cfg(all(target_env = "msvc", target_pointer_width = "64"))]
mod native;

const WAIT: Duration = Duration::from_secs(5);

fn hang() -> ! {
    loop {
        thread::park();
    }
}

fn worker() -> i32 {
    let mut calls = 0;
    let mut commit = 0u64;
    let mut mode = None;
    let mut bad_exit = false;
    let code = serve_worker(|command, payload| {
        calls += 1;
        if command == "start" && payload.get("session").is_some() {
            mode = Some(payload["session"].clone());
            if payload["window"] == true {
                return Ok(json!({"steps":35, "workload":"circuit-l1"}));
            }
            if payload["publish"] == true {
                return Ok(json!({"steps":5, "workload":"stimulus"}));
            }
            return Ok(json!({"steps":if mode == Some(json!("empty")) {0} else {3}}));
        }
        if let Some(mode) = mode.as_ref() {
            if command == "step" {
                if mode == "crash" && commit == 2 {
                    process::exit(17);
                }
                if let Some(signal) = mode.get("signal") {
                    fs::write(signal.as_str().unwrap(), b"ready")?;
                    hang();
                }
                commit += if mode == "gap" { 2 } else { 1 };
                if mode == "invalid" {
                    return Ok(json!({"s":commit, "time":0.0, "microstep":0,
                        "values":{"y":null}, "events":[]}));
                }
                return Ok(
                    json!({"s":commit, "time":commit as f64 * 1e-6, "microstep":0,
                    "values":{"y":commit}, "events":[]}),
                );
            }
            return Ok(json!({"s":commit + u64::from(mode == "boundary")}));
        }
        if let Some(fields) = payload.get("inject") {
            let mut msg = json!({"protocolVersion":1,"runId":"fault","seq":2,"command":command,"ok":true,"result":"ack"});
            msg.as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            println!("{msg}");
            io::stdout().flush()?;
            hang();
        }
        if let Some(signal) = payload.get("signal") {
            fs::write(signal.as_str().unwrap(), b"ready")?;
            hang();
        }
        match payload.as_str() {
            Some("throw") => bail!("injected handler failure"),
            Some("panic") => panic!("injected panic"),
            Some("crash") => process::exit(23),
            Some("bad-exit") => bad_exit = true,
            Some("hang") => hang(),
            #[cfg(all(target_env = "msvc", target_pointer_width = "64"))]
            Some("suite" | "native-crash") if command == "step" => {
                native::exercise(payload == "native-crash")?;
                return Ok(json!(true));
            }
            _ => {}
        }
        Ok(json!({"calls":calls,"pid":process::id(),"payload":payload}))
    });
    if bad_exit { 24 } else { code }
}

// The worker must have exited by the time a terminal request returns.
#[cfg(windows)]
struct Witness(std::os::windows::io::OwnedHandle);
#[cfg(windows)]
impl Witness {
    fn new(start: &Value) -> Self {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::Threading::*;
        let pid = start["pid"].as_u64().unwrap() as u32;
        assert_ne!(pid, process::id());
        unsafe {
            let handle = OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            );
            assert!(!handle.is_null());
            Self(std::os::windows::io::OwnedHandle::from_raw_handle(handle))
        }
    }
    fn exited(&self) -> u32 {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::*;
        let mut code = 0;
        unsafe {
            assert_eq!(WaitForSingleObject(self.0.as_raw_handle(), 0), 0);
            assert_ne!(GetExitCodeProcess(self.0.as_raw_handle(), &mut code), 0);
        }
        code
    }
}
#[cfg(not(windows))]
struct Witness;
#[cfg(not(windows))]
impl Witness {
    fn new(start: &Value) -> Self {
        assert_ne!(start["pid"], process::id());
        Self
    }
    fn exited(&self) {}
}

fn controls(exe: &Path) -> Result<()> {
    let null = &Value::Null;
    assert!(WorkerProcess::new(exe, "", WAIT).is_err());
    assert!(WorkerProcess::new(exe, "zero", Duration::ZERO).is_err());
    let proc = WorkerProcess::new(exe, "作业-1", WAIT)?;
    assert!(proc.request(0, "start", null).is_err());
    assert!(proc.request(1, "step", null).is_err());
    let payload = json!(["data", 42]);
    let start = proc.request(1, "start", &payload)?;
    let witness = Witness::new(&start);
    assert_eq!(proc.request(1, "start", &payload)?, start);
    assert!(proc.request(1, "start", &json!(["data", 43])).is_err());
    assert!(proc.request(1, "step", &payload).is_err());
    assert!(proc.request(3, "step", null).is_err());
    assert!(proc.request(2, "start", null).is_err());
    assert!(proc.request(2, "resume", null).is_err());
    let data = json!("a".repeat(256 * 1024) + "\n回传");
    let step = proc.request(2, "step", &data)?;
    assert_eq!(step["calls"], 2);
    assert_eq!(step["payload"], data);
    assert_eq!(proc.request(2, "step", &data)?, step);
    assert!(proc.request(1, "start", &payload).is_err());
    assert_eq!(proc.request(3, "pause", null)?["calls"], 3);
    for command in ["pause", "step", "finish", "unknown"] {
        assert!(proc.request(4, command, null).is_err());
    }
    assert_eq!(proc.request(4, "resume", null)?["calls"], 4);
    assert_eq!(proc.request(5, "step", null)?["calls"], 5);
    let end = proc.request(6, "finish", null)?;
    witness.exited();
    assert_eq!(proc.request(6, "finish", null)?, end);
    assert!(proc.request(6, "finish", &json!(1)).is_err());
    assert!(proc.request(7, "cancel", null).is_err());
    let cancel = WorkerProcess::new(exe, "cancel-paused", WAIT)?;
    let witness = Witness::new(&cancel.request(1, "start", null)?);
    cancel.request(2, "pause", null)?;
    let end = cancel.request(3, "cancel", null)?;
    witness.exited();
    assert_eq!(end["calls"], 3);
    assert_eq!(cancel.request(3, "cancel", null)?, end);
    Ok(())
}

fn faults(exe: &Path) -> Result<()> {
    let timeout = Duration::from_millis(1500);
    for (mode, reason) in [
        ("crash", "Worker"),
        ("throw", "injected handler failure"),
        ("panic", "unknown handler exception"),
        ("bad-exit", "Abnormal worker exit"),
        ("hang", "timeout"),
    ] {
        let proc = WorkerProcess::new(exe, "fault", timeout)?;
        let witness = Witness::new(&proc.request(1, "start", &Value::Null)?);
        let err = proc
            .request(
                2,
                if mode == "bad-exit" { "finish" } else { "step" },
                &json!(mode),
            )
            .unwrap_err();
        ensure!(err.to_string().contains(reason), "{mode}: {err}");
        witness.exited();
        assert!(proc.request(2, "step", &Value::Null).is_err());
    }
    for fields in [
        json!({"protocolVersion":2}),
        json!({"runId":"other"}),
        json!({"seq":1}),
        json!({"seq":2.0}),
        json!({"command":"cancel"}),
        json!({"ok":1}),
    ] {
        let proc = WorkerProcess::new(exe, "fault", WAIT)?;
        let witness = Witness::new(&proc.request(1, "start", &Value::Null)?);
        let err = proc
            .request(2, "step", &json!({"inject":fields}))
            .unwrap_err();
        ensure!(err.to_string().contains("envelope"), "{err}");
        witness.exited();
    }
    let blocked = WorkerProcess::new(exe, "fault", timeout)?;
    let witness = Witness::new(&blocked.request(1, "start", &Value::Null)?);
    assert_eq!(blocked.request(2, "step", &json!({"inject":{}}))?, "ack");
    let err = blocked
        .request(3, "step", &json!("b".repeat(4 * 1024 * 1024)))
        .unwrap_err();
    ensure!(err.to_string().contains("timeout"), "{err}");
    witness.exited();
    Ok(())
}

fn unique(run: &mut RunSession, expected: &str) -> Result<()> {
    let states = run.transitions().to_vec();
    assert_eq!(states.first().unwrap(), "accepted");
    assert_eq!(states.last().unwrap(), expected, "{:?}", run.result());
    assert_eq!(run.cancel()?.status, expected);
    assert_eq!(run.finish()?.status, expected);
    assert!(!run.interrupt());
    assert_eq!(run.transitions(), states);
    Ok(())
}

fn sessions(exe: &Path) -> Result<()> {
    for resume in [true, false] {
        let dir = tempdir()?;
        let mut run = RunSession::new(exe, "boundary", dir.path(), WAIT, 64)?;
        assert!(run.step().is_err() && run.cancel().is_err());
        run.start(&json!({"session":"normal"}))?;
        assert!(run.finish().is_err() && run.resume().is_err());
        run.step()?;
        run.pause()?;
        assert_eq!(run.transitions().last().unwrap(), "paused");
        assert_eq!(Recorder::recover(dir.path()), 1);
        assert!(run.pause().is_err() && run.step().is_err());
        if resume {
            run.resume()?;
            run.step()?;
            run.step()?;
            assert!(run.step().is_err());
            run.finish()?;
        } else {
            run.cancel()?;
        }
        unique(&mut run, if resume { "completed" } else { "cancelled" })?;
        let r = run.result();
        assert!(r.complete && r.final_commit_known);
        assert_eq!(r.last_seen, if resume { 3 } else { 1 });
        assert_eq!(r.durable, r.last_seen);
    }
    for (mode, count, durable) in [
        ("crash", 3, 2),
        ("gap", 1, 0),
        ("empty", 0, 0),
        ("boundary", 1, 1),
    ] {
        let dir = tempdir()?;
        let mut run = RunSession::new(exe, mode, dir.path(), WAIT, 64)?;
        run.start(&json!({"session":mode}))?;
        for _ in 0..count {
            run.step()?;
        }
        if mode == "boundary" {
            run.pause()?;
        }
        unique(&mut run, "failed")?;
        assert!(!run.result().complete && !run.result().final_commit_known);
        assert_eq!(run.result().durable, durable);
        assert_eq!(Recorder::recover(dir.path()), durable);
    }
    for cancel in [true, false] {
        let dir = tempdir()?;
        let mut run = RunSession::new(exe, "write", dir.path(), WAIT, 64)?;
        run.start(&json!({"session":"normal"}))?;
        run.step()?;
        run.pause()?;
        run.resume()?;
        run.step()?;
        run.step()?;
        fs::create_dir(dir.path().join("waves/2.index.json.tmp"))?;
        if cancel {
            run.cancel()?;
        } else {
            run.finish()?;
        }
        unique(&mut run, "failed")?;
        let r = run.result();
        assert_eq!((r.durable, r.last_seen), (1, 3));
        assert!(!r.complete && !r.error.is_empty());
    }
    Ok(())
}

fn step_windows(exe: &Path) -> Result<()> {
    // 提交序号连续但波形非法。长标识回退到逐条交换，故障时没有后续在途请求。
    for (id, known) in [("window".to_string(), false), ("long".repeat(128), true)] {
        let dir = tempdir()?;
        let mut run = RunSession::new(exe, &id, dir.path(), WAIT, 4)?;
        run.start(&json!({"session":"invalid","window":true}))?;
        run.step_window(16)?;
        unique(&mut run, "failed")?;
        assert_eq!(run.result().last_seen, 1);
        assert_eq!(run.result().durable, 0);
        assert_eq!(run.result().final_commit_known, known);
    }
    for (mode, id) in [
        ("normal", "window".to_string()),
        ("normal", "long".repeat(128)),
        ("gap", "missing".to_string()),
        ("crash", "prefix".to_string()),
    ] {
        let dir = tempdir()?;
        let mut run = RunSession::new(exe, &id, dir.path(), WAIT, 4)?;
        run.start(&json!({"session":mode,"window":true}))?;
        assert!(run.step_window(0).is_err());
        assert!(run.step_window(17).is_err());
        run.step_window(16)?;
        if mode != "normal" {
            unique(&mut run, "failed")?;
            let prefix = if mode == "gap" { 0 } else { 2 };
            assert_eq!(run.result().durable, prefix);
            assert_eq!(Recorder::recover(dir.path()), prefix);
            assert!(!run.result().final_commit_known);
            continue;
        }
        run.pause()?;
        assert_eq!(run.result().durable, 16);
        assert!(run.step_window(16).is_err());
        run.resume()?;
        run.step()?;
        run.step_window(16)?;
        run.step_window(16)?;
        assert_eq!(run.result().last_seen, 35);
        assert!(run.step_window(1).is_err());
        run.finish()?;
        unique(&mut run, "completed")?;
        assert_eq!(Recorder::recover(dir.path()), 35);
    }
    Ok(())
}

fn finish_publication(exe: &Path) -> Result<()> {
    let snapshot = ddea_project::prepare_project(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/platform/fixtures/buck.ddec"
    ))?;
    for damage in [false, true] {
        let dir = tempdir()?;
        let mut run = RunSession::new(exe, "publish", dir.path(), WAIT, 2)?;
        run.start(&json!({"session":"normal","publish":true}))?;
        for _ in 0..4 {
            run.step()?;
        }
        run.pause()?;
        assert_eq!(run.result().durable, 4);
        // 在已经确认的前缀内破坏一个块，最终发布仍必须独立发现损坏。
        if damage {
            fs::write(dir.path().join("waves/2.json"), b"{}")?;
        }
        run.resume()?;
        run.step()?;
        let manifest = run.finish_and_publish("publish", "root", &snapshot)?;
        unique(&mut run, if damage { "failed" } else { "completed" })?;
        assert_eq!(manifest["recordComplete"], !damage);
        assert_eq!(manifest["S"], 5);
        assert_eq!(manifest["D"], if damage { 2 } else { 5 });
        assert_eq!(Recorder::recover(dir.path()), run.result().durable);
    }
    Ok(())
}

fn rendezvous(path: PathBuf) -> bool {
    let deadline = Instant::now() + WAIT;
    while !path.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    path.exists()
}

fn interrupt(exe: &Path) -> Result<()> {
    let dir = tempdir()?;
    let signal = dir.path().join("ready");
    let timeout = Duration::from_secs(15);
    let proc = WorkerProcess::new(exe, "interrupt", timeout)?;
    let witness = Witness::new(&proc.request(1, "start", &Value::Null)?);
    let before = Instant::now();
    thread::scope(|scope| {
        let stopper = scope.spawn(|| {
            let entered = rendezvous(signal.clone());
            proc.terminate();
            entered
        });
        assert!(proc.request(2, "step", &json!({"signal":signal})).is_err());
        assert!(stopper.join().unwrap());
    });
    assert!(before.elapsed() < Duration::from_secs(10));
    proc.terminate();
    witness.exited();
    let mut run = RunSession::new(exe, "hung", dir.path(), timeout, 64)?;
    let signal = dir.path().join("hung");
    run.start(&json!({"session":{"signal":signal}}))?;
    let handle = run.interrupt_handle();
    let stopper = thread::spawn(move || rendezvous(signal) && handle.interrupt());
    run.step()?;
    assert!(stopper.join().unwrap());
    unique(&mut run, "cancelled")?;
    assert!(!run.result().complete && !run.result().final_commit_known);
    Ok(())
}

fn main() -> Result<()> {
    if env::args().nth(1).as_deref() == Some("--worker") {
        process::exit(worker());
    }
    let exe = env::current_exe()?;
    controls(&exe)?;
    faults(&exe)?;
    sessions(&exe)?;
    step_windows(&exe)?;
    finish_publication(&exe)?;
    interrupt(&exe)?;
    println!("Process, faults, deadlines, session recording and interruption passed");
    #[cfg(all(target_env = "msvc", target_pointer_width = "64"))]
    native::test(&exe)?;
    Ok(())
}
