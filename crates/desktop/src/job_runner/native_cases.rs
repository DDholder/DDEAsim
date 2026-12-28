//! 使用独立 DLL 进程，授权对象只限测试临时副本。
use super::*;
use ddea_app::CBlockToolchain;

struct Case {
    root: TempDir,
    job: CBlockJobRequest,
}
fn case(vectors: &str) -> Result<Case> {
    resolve_cblock_runner_executable()?;
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/joint");
    let root = if let Some(dir) = std::env::var_os("DDEA_U6_EVIDENCE") {
        tempfile::Builder::new().prefix("native-").tempdir_in(dir)?
    } else {
        tempfile::tempdir()?
    };
    for name in [
        "native.ddea",
        "native.c",
        "native.h",
        "dual.ddec",
        "dual-controller.ddea",
        "buck-model.json",
        vectors,
    ] {
        fs::copy(from.join(name), root.path().join(name))?;
    }
    let path = root.path().join("native.ddea");
    let document = read_json(&path)?;
    let cfg = CBlockBuildConfig {
        sources: vec!["native.c".into()],
        include_dirs: vec![],
        defines: vec![],
        extra_options: vec![],
        toolchain: CBlockToolchain::Auto,
        profile: CBlockBuildProfile::Debug,
    };
    let job = CBlockJobRequest {
        source_path: Some(path),
        document,
        component_id: "CB1".into(),
        config: cfg,
        samples: vec![],
        vectors: Some(read_json(root.path().join(vectors))?),
        breakpoints: vec![],
        pause_for_debugger: false,
        frozen_revision: json!(1),
    };
    Ok(Case { root, job })
}
fn attach(pid: u32, dir: &Path, symbols: &Path) -> Result<()> {
    let Some(exe) = std::env::var_os("DDEA_U6_CDB") else {
        return Ok(());
    };
    let output = dir.join("debugger.log");
    let file = File::create_new(&output)?;
    let module = symbols
        .file_stem()
        .and_then(|s| s.to_str())
        .context("符号文件名无效。")?;
    ensure!(
        module
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
        "符号模块名无效。"
    );
    let commands =
        format!(".reload /f {module}.dll; x {module}!ddea_step; ln {module}!ddea_step; q");
    let mut debugger = std::process::Command::new(exe)
        .args(["-pv", "-p", &pid.to_string(), "-lines", "-sins", "-y"])
        .arg(symbols.parent().context("缺少符号目录。")?)
        .args(["-c", &commands])
        .env_remove("_NT_SYMBOL_PATH")
        .env_remove("_NT_ALT_SYMBOL_PATH")
        .stdout(file.try_clone()?)
        .stderr(file)
        .spawn()?;
    let start = Instant::now();
    let status = loop {
        if let Some(s) = debugger.try_wait()? {
            break s;
        }
        if start.elapsed() > Duration::from_secs(40) {
            debugger.kill()?;
            debugger.wait()?;
            bail!("调试器未在 40 秒内完成符号核验。");
        }
        thread::sleep(Duration::from_millis(50));
    };
    let data = fs::read(output)?;
    let log = String::from_utf8_lossy(&data);
    ensure!(
        status.success() && log.contains("ddea_step") && log.contains("native.c"),
        "未定位到原生源码符号。{log}"
    );
    Ok(())
}

struct Receipt {
    frames: Vec<Value>,
    dir: PathBuf,
    root: TempDir,
}
impl Receipt {
    fn archive(self) {
        archive_case(self.root, &self.dir);
    }
}

fn archive_case(root: TempDir, dir: &Path) {
    if std::env::var_os("DDEA_U6_EVIDENCE").is_some() {
        println!("保留本次原生作业 {}", dir.display());
        let _ = root.keep();
    }
}

fn start(job: CBlockJobRequest, timeout: Duration) -> Result<JobRunner> {
    let mut ops = ProjectOps::default();
    ops.open_path(job.source_path.as_ref().unwrap());
    let grant = ops.grant_trust("native");
    ensure!(
        grant["trustGranted"] == true,
        "测试临时工程未能取得授权。{grant}"
    );
    let mut runner = JobRunner::default();
    let result = runner.start_cblock_job_with_timeout(&mut ops, None, job, timeout);
    ensure!(
        result.initial_job_status["status"] == "accepted",
        "启动未获接受。{} {}",
        result.initial_job_status,
        result.build_result
    );
    assert_eq!(result.build_result["hasDebugSymbols"], true);
    Ok(runner)
}

fn run(case: Case, expected: &str, timeout: Duration) -> Result<Receipt> {
    let Case { root, job } = case;
    let debug = job.pause_for_debugger;
    let mut runner = start(job, timeout)?;
    let start = Instant::now();
    let mut pauses = vec![];
    while start.elapsed() < Duration::from_secs(70) {
        let Some(ev) = runner.try_recv_event() else {
            thread::sleep(Duration::from_millis(5));
            continue;
        };
        match ev {
            JobEvent::CBlockPaused {
                run_id,
                s,
                d,
                worker_pid,
                symbol_path,
                out_dir,
                ..
            } => {
                ensure!(
                    symbol_path.as_ref().is_some_and(|p| p.exists()) && s == d,
                    "调试暂停缺少符号或持久化帧。"
                );
                let pid = worker_pid.context("没有工作进程号。")?;
                assert_ne!(pid, std::process::id());
                pauses.push(s);
                if s == 0 {
                    attach(pid, root.path(), symbol_path.as_deref().unwrap())?;
                } else {
                    assert_eq!(
                        fs::read_to_string(out_dir.join("frames.jsonl"))?
                            .lines()
                            .count() as u64,
                        d
                    );
                }
                if expected == "cancelled" {
                    assert!(runner.cancel(&run_id, true));
                } else {
                    assert!(runner.resume(&run_id));
                }
            }
            JobEvent::CBlockTerminal {
                run_id,
                status,
                out_dir,
                s,
                d,
                is_complete,
                dataset,
                error,
                ..
            } => {
                assert_eq!(status, expected, "{error}");
                assert_eq!(is_complete, status == "completed");
                assert_eq!(s, d);
                let manifest = read_json(out_dir.join("manifest.json"))?;
                assert_eq!(manifest["recordComplete"], is_complete);
                assert_eq!(manifest["D"], d);
                let bytes = fs::read(out_dir.join("frames.jsonl"))?;
                assert_eq!(manifest["framesSha256"], sha256(&bytes));
                let frames = std::str::from_utf8(&bytes)?
                    .lines()
                    .map(serde_json::from_str)
                    .collect::<serde_json::Result<Vec<Value>>>()?;
                let (_, hash, n) = verify_prefix(&out_dir, &frames, d)?;
                assert_eq!(manifest["eventsSha256"], hash);
                assert_eq!(dataset.as_ref().map_or(0, |v| v.events.len()), n);
                let (_, offline) =
                    open_native(&out_dir)?.context("不能只读打开已保存的原生作业。")?;
                assert_eq!(offline.events.len(), n);
                if debug && is_complete {
                    assert_eq!(pauses, [0, 3]);
                }
                runner.clear_if_finished(&run_id);
                runner.shutdown();
                assert!(!matches!(
                    runner.try_recv_event(),
                    Some(JobEvent::CBlockTerminal { .. })
                ));
                return Ok(Receipt {
                    frames,
                    dir: out_dir,
                    root,
                });
            }
            _ => {}
        }
    }
    bail!("等待原生作业终态超时。")
}

fn calls(receipt: &Receipt) -> Vec<&Value> {
    receipt
        .frames
        .iter()
        .flat_map(|f| f["events"].as_array().unwrap())
        .filter(|e| e["source"] == "cblock.step")
        .collect()
}

#[test]
fn uc23_cblock_pause_and_resume_use_committed_vector_time() -> Result<()> {
    let Case { root, mut job } = case("vectors.json")?;
    job.breakpoints.push(Breakpoint::Commit(2));
    let vectors = job.vectors.as_mut().unwrap();
    vectors["instances"][1]["side"] = json!("right");
    let times: Vec<_> = vectors["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["tick"].as_u64().unwrap() as f64 / 1e12)
        .collect();
    assert_eq!(times[1], 1e-7);
    let mut runner = start(job, Duration::from_secs(4))?;
    let mut pauses = 0;
    let mut resumes = 0;
    let mut pending_resume = None;
    let check = |ds: &WaveformDataset| {
        for (name, expected) in [
            (r#"["ctrlA"].reference"#, SampleSide::Left),
            (r#"["ctrlA"].feedback[1]"#, SampleSide::Left),
            (r#"["ctrlB"].feedback[0]"#, SampleSide::Right),
            (r#"["ctrlA"].duty"#, SampleSide::Right),
        ] {
            let samples = &ds.find_signal(name).unwrap().samples;
            assert!(
                !samples.is_empty() && samples.iter().all(|s| s.side == expected),
                "{name}"
            );
        }
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        match runner.try_recv_event() {
            Some(JobEvent::CBlockPaused {
                run_id,
                s,
                d,
                time_s,
                dataset,
                ..
            }) => {
                assert_eq!(time_s, times[s as usize - 1]);
                assert_eq!(s, d);
                assert!(pending_resume.replace((s, d, time_s)).is_none());
                check(&dataset.unwrap());
                pauses += 1;
                if pauses == 1 {
                    assert_eq!(s, 2);
                    // 先唤醒断点等待，再连续排入手动暂停、恢复。
                    assert!(runner.resume(&run_id));
                    assert!(runner.pause(&run_id));
                    assert!(runner.resume(&run_id));
                }
            }
            Some(JobEvent::CBlockRunning { s, d, time_s, .. }) if s > 0 => {
                assert_eq!(time_s, times[s as usize - 1]);
                assert_eq!(s, d);
                // 波形预览也会发运行通知。只有暂停后同一提交位置的首条通知代表恢复。
                if let Some(paused) = pending_resume.take() {
                    assert_eq!((s, d, time_s), paused);
                    resumes += 1;
                }
            }
            Some(JobEvent::CBlockTerminal {
                out_dir,
                status,
                s,
                d,
                time_s,
                dataset,
                error,
                ..
            }) => {
                assert_eq!(status, "completed", "{error}");
                assert_eq!((pauses, resumes), (2, 2));
                assert!(pending_resume.is_none());
                assert_eq!((s, d), (10, 10));
                assert_eq!(time_s, *times.last().unwrap());
                check(&dataset.unwrap());
                let (_, reopened) = open_native(&out_dir)?.unwrap();
                assert_eq!(reopened.events.len(), 10);
                check(&reopened);
                runner.shutdown();
                archive_case(root, &out_dir);
                return Ok(());
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    bail!("等待交错向量暂停、恢复和完成超时。")
}

#[test]
fn uc23_cblock_vector_abi_and_symbolic_pause() -> Result<()> {
    let mut case = case("vectors.json")?;
    let vectors = case.job.vectors.clone().unwrap();
    case.job.pause_for_debugger = true;
    case.job.breakpoints.push(Breakpoint::Commit(3));
    let receipt = run(case, "completed", Duration::from_secs(4))?;
    let trace = calls(&receipt);
    assert_eq!(trace.len(), 10);
    let mut count = [0; 2];
    for (j, e) in trace.iter().enumerate() {
        let p = j % 2;
        let r = &vectors["rows"][j];
        let x = &r["inputs"];
        let dt = if j < 2 {
            if p == 0 { 10000000 } else { 0 }
        } else {
            r["tick"].as_u64().unwrap() - vectors["rows"][j - 2]["tick"].as_u64().unwrap()
        };
        let err = x["reference"].as_f64().unwrap()
            - x["feedback"][0].as_f64().unwrap()
            - 0.5 * x["feedback"][1].as_f64().unwrap();
        let y = 0.5 + ([0.05, 0.08][p] + 100. * dt as f64 / 1e12) * err;
        if r["reset"] == true {
            count[p] = 0;
        }
        count[p] += 1;
        assert_eq!(e["callCount"], j / 2 + 1);
        assert_eq!(e["dtTicks"], dt);
        assert_eq!(e["outputs"]["calls"].as_f64(), Some(count[p] as f64));
        assert_eq!(
            e["outputs"]["enable"].as_f64(),
            Some(if x["fault"] == true { 0. } else { 1. })
        );
        assert!((e["outputs"]["duty"].as_f64().unwrap() - y).abs() < 1e-12);
    }
    receipt.archive();
    Ok(())
}

#[test]
fn uc23_cblock_drives_two_real_branches() -> Result<()> {
    let receipt = run(
        case("native-dual.json")?,
        "completed",
        Duration::from_secs(6),
    )?;
    assert_eq!(receipt.frames.len(), 21);
    let trace = calls(&receipt);
    assert_eq!(trace.len(), 20);
    let mut changed = 0;
    for e in &trace {
        let c = e["outputs"]["duty"].as_f64().unwrap();
        let r = e["referenceOutputs"]["duty"].as_f64().unwrap();
        changed += usize::from((r - c).abs() > 1e-8);
        let ch = if e["path"][0] == "ctrlA" { 'A' } else { 'B' };
        let frame = receipt
            .frames
            .iter()
            .find(|f| {
                ddea_project::control_ticks(f["time"].as_f64().unwrap()).ok() == e["tick"].as_u64()
            })
            .unwrap();
        assert_eq!(
            frame["values"][format!(r#"Y["duty{ch}"]"#)].as_f64(),
            Some(c)
        );
    }
    assert!(changed > 0);
    receipt.archive();
    Ok(())
}

#[test]
fn uc24_cblock_rejects_before_start_and_stale_headers() -> Result<()> {
    for k in 0..5 {
        let Case { root, mut job } = case("vectors.json")?;
        let mut ops = ProjectOps::default();
        let path = job.source_path.as_ref().unwrap();
        if k == 3 {
            job.document["components"][0]["cblock"]["reentrant"] = json!(false);
            fs::write(path, serde_json::to_vec_pretty(&job.document)?)?;
        }
        ops.open_path(path);
        if k != 0 {
            assert_eq!(ops.grant_trust("native")["trustGranted"], true);
        }
        match k {
            1 => {
                fs::write(root.path().join("native.h"), "/* 授权后已被改动 */")?;
            }
            2 => {
                job.vectors.as_mut().unwrap()["rows"][0]["inputs"]
                    .as_object_mut()
                    .unwrap()
                    .remove("feedback");
            }
            4 => {
                ops.trust
                    .pinned_cblock_config
                    .as_mut()
                    .unwrap()
                    .compiler_digest = Some("已变更".into());
            }
            _ => {}
        }
        let result = JobRunner::default().start_cblock_job(&mut ops, None, job);
        assert_eq!(
            result.initial_job_status["status"], "failed",
            "非法输入 {k} 被执行"
        );
        assert!(!root.path().join(".ddea_runs").exists());
        assert!(!root.path().join(".ddea_build").exists());
    }
    Ok(())
}

#[test]
fn uc24_cblock_external_cancel_retains_only_acknowledged_calls() -> Result<()> {
    let mut test = case("vectors.json")?;
    test.job.breakpoints.push(Breakpoint::Commit(3));
    let receipt = run(test, "cancelled", Duration::from_secs(3))?;
    assert_eq!(calls(&receipt).len(), 3);
    receipt.archive();
    Ok(())
}

#[test]
fn uc24_cblock_fault_and_timeout_keep_one_frame() -> Result<()> {
    for fail in ["for(;;){}", "__builtin_trap();"] {
        let test = case("vectors.json")?;
        let path = test.root.path().join("native.c");
        let text = fs::read_to_string(&path)?.replace("(void)t;", &format!("if(t>0.){{ {fail} }}"));
        fs::write(path, text)?;
        let receipt = run(test, "failed", Duration::from_millis(1500))?;
        assert_eq!(calls(&receipt).len(), 1);
        receipt.archive();
    }
    Ok(())
}

#[test]
fn uc24_cblock_no_second_attempt_after_electrical_failure() -> Result<()> {
    let test = case("native-dual.json")?;
    let path = test.root.path().join("dual.ddec");
    let mut doc = read_json(&path)?;
    doc["experiment"]["coupling"]["drivers"][0]["initialDuty"] = json!(0.);
    let switch = &mut doc["components"][1];
    assert_eq!(switch["id"], "QA");
    switch.as_object_mut().unwrap().remove("model");
    switch["n"] = json!("0");
    fs::write(path, serde_json::to_vec(&doc)?)?;
    let receipt = run(test, "failed", Duration::from_secs(6))?;
    assert_eq!(receipt.frames.len(), 2);
    assert_eq!(calls(&receipt).len(), 2);
    assert_eq!(receipt.frames[1]["time"], 5e-6);
    receipt.archive();
    Ok(())
}

#[test]
fn uc23_cblock_actual_adc_and_interrupt_drive_the_loaded_command() -> Result<()> {
    let mut test = case("native-dual.json")?;
    let path = test.root.path().join("dual.ddec");
    let mut doc = read_json(&path)?;
    let m3 = read_json(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/joint/m3.ddec"),
    )?;
    let mut h = m3["experiment"]["coupling"]["drivers"][0].clone();
    let bindings = &mut doc["experiment"]["coupling"];
    for key in ["dutyPort", "enablePort", "id"] {
        h[key] = bindings["drivers"][0][key].clone();
    }
    h["adc"]["portId"] = json!("measurementA");
    h["isr"]["writeDelayTicks"] = json!(120);
    let source = bindings["measurements"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|m| m["portId"] == "currentA")
        .unwrap();
    *source = json!({"kind":"stimulus","portId":"currentA","initial":1});
    bindings["drivers"][0] = h;
    fs::write(path, serde_json::to_vec(&doc)?)?;
    test.job.vectors.as_mut().unwrap()["instances"][0]["trigger"] = json!("edge");
    let receipt = run(test, "completed", Duration::from_secs(6))?;
    let trace: Vec<_> = calls(&receipt)
        .into_iter()
        .filter(|e| e["path"][0] == "ctrlA")
        .collect();
    assert_eq!(trace.len(), 5);
    let events = receipt
        .frames
        .iter()
        .flat_map(|f| f["events"].as_array().unwrap())
        .collect::<Vec<_>>();
    for (k, e) in trace.iter().enumerate() {
        let tick = 3 + 200 * k;
        assert_eq!(e["tick"], tick * 100000);
        assert_eq!(e["dtTicks"], if k == 0 { 0 } else { 20000000 });
        let edge = |name: &str, t| {
            events
                .iter()
                .find(|v| v["source"] == name && v["hardwareTick"] == t)
                .copied()
                .unwrap()
        };
        assert_eq!(edge("adc.ready", tick)["right"], e["inputs"]["feedback"][0]);
        assert_eq!(edge("isr.write", tick + 120)["right"], e["outputs"]["duty"]);
        if k < 4 {
            assert_eq!(
                edge("pwm.load", tick + 197)["right"],
                edge("isr.write", tick + 120)["shadow"]
            );
        }
    }
    receipt.archive();
    Ok(())
}

#[test]
fn uc24_cblock_reopen_is_read_only_and_verifies_both_streams() -> Result<()> {
    let mut test = case("vectors.json")?;
    test.job.vectors.as_mut().unwrap()["rows"]
        .as_array_mut()
        .unwrap()
        .sort_by_key(|r| r["path"][0].as_str().unwrap().to_string());
    let receipt = run(test, "completed", Duration::from_secs(4))?;
    fs::write(
        receipt.root.path().join("native.c"),
        "/* 已改变，离线读取不能触发编译 */",
    )?;
    let (_, data) = open_native(&receipt.dir)?.unwrap();
    assert_eq!(data.events.len(), 10);
    let manifest = receipt.dir.join("manifest.json");
    let raw = fs::read(&manifest)?;
    for (field, value) in [("runId", " "), ("status", "running")] {
        let mut bad: Value = serde_json::from_slice(&raw)?;
        bad[field] = Value::from(value);
        fs::write(&manifest, serde_json::to_vec(&bad)?)?;
        assert!(open_native(&receipt.dir).is_err());
    }
    fs::write(&manifest, raw)?;
    for name in ["frames.jsonl", "events.jsonl", "snapshot/input.json"] {
        let path = receipt.dir.join(name);
        let intact = fs::read(&path)?;
        fs::write(&path, &intact[..intact.len() - 3])?;
        assert!(open_native(&receipt.dir).is_err());
        fs::write(path, intact)?;
    }
    receipt.archive();
    Ok(())
}
