use ddea_control::Controller;

#[test]
fn g1_ideal_and_hardware_replay() -> Result<(), String> {
    for (hardware, dead) in [(false, 0), (true, 2)] {
        let mut pi = Controller::new(hardware, false, false, dead)?;
        let mut retry = Controller::new(hardware, false, true, dead)?;
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        let (mut native, mut other, mut reference) = (
            Controller::new(hardware, true, false, dead)?,
            Controller::new(hardware, true, true, dead)?,
            Controller::new(hardware, false, false, dead)?,
        );
        let (mut calls, mut active, mut shadow, mut duty) = (0, 50, 50, 0.5);
        for tick in 0..200_000 {
            let phase = tick % 100;
            let latch = phase == if hardware { 1 } else { 0 };
            let ready = phase == if hardware { 3 } else { 0 };
            let write = phase == if hardware { 11 } else { 0 };
            let v = if !latch {
                16.
            } else if tick < 100 {
                8.
            } else {
                (tick / 100 % 150) as f64 - 60.
            };
            let out = pi.step(tick, v, false)?;
            assert_eq!(out, retry.step(tick, v, false)?);
            calls += u64::from(ready);
            assert_eq!((pi.calls(), retry.calls()), (calls, calls));
            #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
            {
                assert_eq!(out, native.step(tick, v, false)?, "tick {tick}");
                assert_eq!(
                    reference.step(tick, 24. - v, false)?,
                    other.step(tick, 24. - v, false)?
                );
                assert_eq!((native.calls(), other.calls()), (calls, calls));
            }
            assert_eq!((out.latched, out.ready, out.written), (latch, ready, write));
            if phase == 0 {
                active = shadow;
            }
            if write {
                duty = out.duty;
                shadow = (duty * 100.).round() as u64;
                if tick < 100 {
                    assert!((duty - 0.5404).abs() < 1e-14);
                }
            }
            assert_eq!((out.duty, out.active, out.shadow), (duty, active, shadow));
            assert_eq!(
                (out.high, out.low),
                (phase >= dead && phase < active, phase >= active + dead)
            );
        }
        assert_eq!(calls, 2000);
    }
    Ok(())
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn g1_firmware_tamper_rejected() {
    use std::{env, fs, io::Write, process::Command};
    const CHILD: &str = "DDEA_TEST_TAMPER_CHILD";
    if let Ok(reason) = env::var(CHILD) {
        let mut builtin = Controller::new(false, false, false, 0).unwrap();
        assert_eq!(builtin.step(0, 12., false).unwrap().duty, 0.5);
        let err = Controller::new(false, true, false, 0)
            .err()
            .expect("modified DLL accepted");
        assert!(err.contains(&reason), "{err}");
        return;
    }
    // Exercise the real executable-relative loader without touching any live DLL.
    let temp = tempfile::tempdir().unwrap();
    let exe = env::current_exe().unwrap();
    let copy = temp.path().join("tamper.exe");
    fs::copy(&exe, &copy).unwrap();
    let dll = copy.with_file_name("ddea_g1_firmware.dll");
    let rejected = |reason: &str| {
        let result = Command::new(&copy)
            .args(["--exact", "g1_firmware_tamper_rejected"])
            .env(CHILD, reason)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
    };
    rejected("Cannot pin G1 firmware");
    fs::copy(exe.with_file_name("ddea_g1_firmware.dll"), &dll).unwrap();
    let alias = temp.path().join("alias.dll");
    fs::hard_link(&dll, &alias).unwrap();
    rejected("single-link");
    fs::remove_file(alias).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&dll)
        .unwrap()
        .write_all(&[0])
        .unwrap();
    rejected("SHA-256 mismatch");
}
