use super::*;
use std::sync::Mutex;
use std::time::Duration;
use tempfile::tempdir;

const TIMEOUT: Duration = Duration::from_secs(5);

fn case(id: &str, memory: u64, deps: &[&str]) -> Value {
    json!({"caseId":id, "seed":-17, "memoryMiB":memory, "dependsOn":deps, "gain":2})
}

fn batch(cases: &[Value]) -> Value {
    json!({"maxParallel":2, "memoryMiB":10, "cases":cases})
}

#[test]
fn validates_the_entire_graph_and_quotas_before_start() {
    let out = tempdir().unwrap();
    let good = case("first", 1, &[]);
    let mut invalid_seed = case("seed", 1, &[]);
    invalid_seed["seed"] = json!(1.25);
    for spec in [
        batch(&[]),
        json!({"maxParallel":0, "memoryMiB":10, "cases":[good]}),
        json!({"maxParallel":1, "memoryMiB":0, "cases":[good]}),
        batch(&[good.clone(), good.clone()]),
        batch(&[good.clone(), invalid_seed]),
        batch(&[good.clone(), case(" ", 1, &[])]),
        batch(&[good.clone(), case("bad", 0, &[])]),
        batch(&[good.clone(), case("big", 11, &[])]),
        batch(&[good.clone(), case("missing", 1, &["unknown"])]),
        batch(&[good.clone(), case("dup", 1, &["first", "first"])]),
        batch(&[good.clone(), case("self", 1, &["self"])]),
        batch(&[good, case("a", 1, &["b"]), case("b", 1, &["a"])]),
    ] {
        let result = run(&spec, out.path(), &AtomicBool::new(false), |_, _, _| {
            Ok(Value::Null)
        });
        assert!(result.is_err(), "unexpectedly accepted {spec}");
    }
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
}

#[test]
fn backfills_within_budget_waits_for_commit_and_sorts_by_id() -> Result<()> {
    let out = tempdir()?;
    let spec = batch(&[
        case("z", 6, &[]),
        case("b", 5, &[]),
        case("c", 4, &["a"]),
        case("a", 4, &[]),
    ]);
    let (notify, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    let committed = Mutex::new(None);
    let summary = run(
        &spec,
        out.path(),
        &AtomicBool::new(false),
        |input, dir, _| {
            match input["caseId"].as_str().unwrap() {
                // Only a and then c fit alongside z. A scheduler waiting for the
                // first worker in submission order would stall here.
                "z" => wait.lock().unwrap().recv_timeout(TIMEOUT)?,
                "a" => {
                    let path = dir.join("committed");
                    fs::write(&path, b"ready")?;
                    *committed.lock().unwrap() = Some(path);
                }
                "c" => {
                    let file = committed
                        .lock()
                        .unwrap()
                        .clone()
                        .context("early dispatch")?;
                    ensure!(fs::read(file)? == b"ready", "incomplete dependency");
                    notify.send(())?;
                }
                _ => {}
            }
            Ok(json!({"id":input["caseId"], "gain":input["gain"]}))
        },
    )?;
    assert_eq!(summary["success"], true, "{summary}");
    assert_eq!(summary["peakParallel"], 2);
    assert_eq!(summary["peakReservedMiB"], 10);
    assert_eq!(summary["outputBytes"], 5);
    assert!(summary["elapsedMs"].as_f64().unwrap() > 0.0);
    for (i, id) in ["a", "b", "c", "z"].into_iter().enumerate() {
        let row = &summary["cases"][i];
        assert_eq!(row["caseId"], id);
        assert_eq!(row["seed"], -17);
        assert_eq!(row["result"], json!({"id":id, "gain":2}));
        assert!(row["elapsedMs"].is_number());
    }
    Ok(())
}

#[test]
fn errors_and_panics_only_block_dependent_cases() -> Result<()> {
    let out = tempdir()?;
    let spec = batch(&[
        case("a", 1, &["b", "d"]),
        case("b", 1, &[]),
        case("c", 1, &["a"]),
        case("d", 1, &[]),
        case("e", 1, &[]),
    ]);
    let summary = run(
        &spec,
        out.path(),
        &AtomicBool::new(false),
        |input, dir, _| match input["caseId"].as_str().unwrap() {
            "b" => {
                fs::write(dir.join("partial"), b"bad")?;
                anyhow::bail!("solver failed")
            }
            "e" => panic!("broken worker"),
            _ => Ok(Value::Null),
        },
    )?;
    assert_eq!(summary["success"], false);
    assert_eq!(summary["outputBytes"], 3);
    let rows = &summary["cases"];
    assert_eq!(rows[0]["status"], "skipped");
    assert_eq!(rows[0]["reason"], "Dependency b failed");
    assert_eq!(rows[1]["status"], "failed");
    assert_eq!(rows[1]["reason"], "solver failed");
    assert_eq!(rows[2]["reason"], "Dependency a skipped");
    assert_eq!(rows[3]["status"], "succeeded");
    assert_eq!(rows[4]["status"], "failed");
    assert_eq!(fs::read_dir(out.path())?.count(), 3);
    Ok(())
}

#[test]
fn cancellation_reaches_all_active_cases_and_stops_dispatch() -> Result<()> {
    let out = tempdir()?;
    let spec = batch(&[
        case("a", 1, &[]),
        case("b", 1, &[]),
        case("c", 1, &[]),
        case("d", 1, &["a"]),
    ]);
    let cancel = AtomicBool::new(false);
    let (started, events) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    let summary = thread::scope(|scope| {
        let runner = scope.spawn(|| {
            run(&spec, out.path(), &cancel, |_, _, flag| {
                started.send(())?;
                wait.lock().unwrap().recv_timeout(TIMEOUT)?;
                ensure!(!flag.load(SeqCst), "stopped by host");
                Ok(Value::Null)
            })
        });
        events.recv_timeout(TIMEOUT)?;
        events.recv_timeout(TIMEOUT)?;
        cancel.store(true, SeqCst);
        release.send(())?;
        release.send(())?;
        runner.join().unwrap()
    })?;
    assert_eq!(summary["success"], false);
    assert_eq!(summary["peakParallel"], 2);
    assert_eq!(fs::read_dir(out.path())?.count(), 2);
    for (i, row) in summary["cases"].as_array().unwrap().iter().enumerate() {
        assert_eq!(row["status"], "cancelled");
        assert_eq!(row["runId"].is_string(), i < 2);
        if i < 2 {
            assert_eq!(row["reason"], "stopped by host");
        }
    }
    let again = run(&spec, out.path(), &cancel, |_, _, _| Ok(Value::Null))?;
    assert_eq!(again["peakParallel"], 0);
    assert_eq!(fs::read_dir(out.path())?.count(), 2);
    Ok(())
}

#[test]
fn local_cancellation_does_not_revoke_commits_or_cancel_peers() -> Result<()> {
    let out = tempdir()?;
    let spec = batch(&[case("a", 1, &[]), case("b", 1, &["a"]), case("c", 1, &[])]);
    let summary = run(
        &spec,
        out.path(),
        &AtomicBool::new(false),
        |input, dir, _| {
            fs::write(dir.join("CANCEL"), b"")?;
            ensure!(input["caseId"] != "a", "cancelled by user");
            Ok(json!("committed"))
        },
    )?;
    assert_eq!(summary["success"], false);
    assert_eq!(summary["cases"][0]["status"], "cancelled");
    assert_eq!(summary["cases"][1]["reason"], "Dependency a cancelled");
    assert_eq!(summary["cases"][2]["status"], "succeeded");
    Ok(())
}

#[test]
fn reservations_never_wrap_and_are_released_after_failure() -> Result<()> {
    let out = tempdir()?;
    let spec = json!({
        "maxParallel": 2, "memoryMiB": u64::MAX,
        "cases": [case("large", u64::MAX - 1, &[]), case("other", 2, &[])]
    });
    let report = run(&spec, out.path(), &AtomicBool::new(false), |input, _, _| {
        ensure!(input["caseId"] != "large", "failed");
        Ok(Value::Null)
    })?;
    assert_eq!(report["peakParallel"], 1);
    assert_eq!(report["peakReservedMiB"], u64::MAX - 1);
    assert_eq!(report["cases"][0]["status"], "failed");
    assert_eq!(report["cases"][1]["status"], "succeeded");
    Ok(())
}

#[test]
fn retries_and_single_runs_keep_distinct_evidence_and_matching_results() -> Result<()> {
    let out = tempdir()?;
    let input = json!({"caseId":"../unsafe", "memoryMiB":1, "seed":u64::MAX});
    let spec = batch(&[input.clone(), case("peer", 1, &[])]);
    let cancel = AtomicBool::new(false);
    let execute = |case: &Value, dir: &Path, _: &AtomicBool| {
        ensure!(dir.parent() == Some(out.path()), "outside batch directory");
        fs::create_dir(dir.join("records"))?;
        fs::write(dir.join("records/trace"), b"1234")?;
        fs::write(dir.join("metadata"), b"56")?;
        Ok(case["seed"].clone())
    };
    let first = run(&spec, out.path(), &cancel, execute)?;
    let old = &first["cases"][0];
    let old_file = Path::new(old["runDir"].as_str().unwrap()).join("metadata");
    fs::write(&old_file, b"preserve")?;
    let retry = run(&batch(&[input]), out.path(), &cancel, execute)?;
    let new = &retry["cases"][0];
    assert_eq!(first["outputBytes"], 12);
    assert_eq!(retry["outputBytes"], 6);
    assert_eq!(old["result"], u64::MAX);
    assert_eq!(old["result"], new["result"]);
    assert_ne!(old["runId"], new["runId"]);
    assert_ne!(old["runDir"], new["runDir"]);
    assert_eq!(fs::read(old_file)?, b"preserve");
    assert_eq!(fs::read_dir(out.path())?.count(), 3);
    Ok(())
}
