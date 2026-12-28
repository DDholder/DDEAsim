use super::{Solver, prepare, save, solve};
use anyhow::{Context, Result, anyhow, ensure};
use ddea_project::{prepare_entry, read_json};
use ddea_runtime::{batch, window};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering::SeqCst},
    mpsc,
};
use std::time::Duration;

enum Job {
    Study(Value),
    Project {
        path: PathBuf,
        root: PathBuf,
        snapshot: Value,
    },
    Device {
        base: PathBuf,
        config: Value,
    },
}

// Freeze inputs before scheduling. A bad file fails its case, not its siblings.
// Model content is rechecked against the card hash at conversion time.
fn freeze(case: &Value, base: &Path) -> Result<Job> {
    let fields = case.as_object().context("Expected case object")?;
    ensure!(
        fields.keys().all(|k| matches!(
            k.as_str(),
            "caseId"
                | "seed"
                | "memoryMiB"
                | "dependsOn"
                | "project"
                | "study"
                | "device"
                | "window"
                | "fromCase"
        )),
        "Unknown case option"
    );
    let source = match (
        fields.get("project"),
        fields.get("device"),
        fields.get("study"),
    ) {
        (Some(path), None, None) | (None, Some(path), None) | (None, None, Some(path)) => {
            Path::new(path.as_str().context("工况文件路径无效。")?)
        }
        _ => anyhow::bail!("请为工况指定唯一的工程、器件或专项输入。"),
    };
    ensure!(
        !source.as_os_str().is_empty()
            && !source.to_string_lossy().contains(':')
            && source
                .components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
        "Expected a relative case input"
    );
    let path = base.join(source);
    ensure!(
        path.canonicalize()?.starts_with(base.canonicalize()?),
        "Input escapes batch directory"
    );
    if fields.contains_key("study") {
        ensure!(
            !fields.contains_key("window") && !fields.contains_key("fromCase"),
            "专项工况不可引用外部窗口。"
        );
        let snapshot = ddea_record::study::input(&path)?;
        ensure!(
            snapshot["seed"] == case["seed"] && snapshot["caseId"] == case["caseId"],
            "专项快照的工况标识或种子与批次不符。"
        );
        return Ok(Job::Study(snapshot));
    }
    if fields.contains_key("project") {
        ensure!(
            !fields.contains_key("window") && !fields.contains_key("fromCase"),
            "A project cannot replay a window"
        );
        let (root, snapshot) = prepare_entry(&path)?;
        if let Some(seed) = snapshot.pointer("/model/experiment/seed") {
            ensure!(
                seed == &case["seed"],
                "Batch seed differs from frozen project"
            );
        }
        return Ok(Job::Project {
            path,
            root,
            snapshot,
        });
    }
    if fields.contains_key("window") || fields.contains_key("fromCase") {
        ensure!(
            case["window"].is_object()
                && case["fromCase"].is_string()
                && case["dependsOn"]
                    .as_array()
                    .is_some_and(|deps| deps.contains(&case["fromCase"])),
            "Specify window and an explicit fromCase dependency"
        );
    }
    Ok(Job::Device {
        base: path.parent().context("Missing input root")?.into(),
        config: read_json(path)?,
    })
}

pub(super) fn run(spec: &Value, base: &Path, out: &Path, solver: Option<&Solver>) -> Result<Value> {
    let cases = spec["cases"].as_array().context("Missing cases")?;
    let inputs: BTreeMap<_, _> = cases
        .iter()
        .map(|case| {
            (
                case["caseId"].as_str().unwrap_or_default(),
                freeze(case, base),
            )
        })
        .collect();
    let published = Mutex::new(BTreeMap::<String, PathBuf>::new());
    let cancel = AtomicBool::new(out.join("CANCEL").exists());
    save(out, "batch.json", spec)?;
    let mut report = std::thread::scope(|scope| {
        // Disconnecting the channel also terminates the observer on errors.
        let (done, rx) = mpsc::channel::<()>();
        let flag = &cancel;
        scope.spawn(move || {
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                rx.recv_timeout(Duration::from_millis(5))
            {
                if out.join("CANCEL").exists() {
                    flag.store(true, SeqCst);
                    break;
                }
            }
        });
        let result = batch::run(spec, out, flag, |case, dir, stop| {
            let id = case["caseId"].as_str().context("Missing case ID")?;
            let cancelled = || stop.load(SeqCst) || dir.join("CANCEL").exists();
            save(dir, "case.json", case)?;
            let job = inputs[id].as_ref().map_err(|err| anyhow!("{err:#}"))?;
            match job {
                Job::Study(snapshot) => {
                    super::super::study::run(snapshot, &dir.join("record"), None, &cancelled)
                }
                Job::Project {
                    path,
                    root,
                    snapshot,
                } => {
                    let record = dir.join("record");
                    let reply = super::super::execute(
                        snapshot,
                        root,
                        &record,
                        path,
                        None,
                        Some(&cancelled),
                    )
                    .map_err(|error| anyhow!("{}", error.response))?;
                    published.lock().unwrap().insert(id.to_owned(), record);
                    Ok(reply)
                }
                Job::Device { base, config } => {
                    let replay = case["fromCase"]
                        .as_str()
                        .map(|parent| {
                            let record = published
                                .lock()
                                .unwrap()
                                .get(parent)
                                .cloned()
                                .context("Expected a completed L1 case")?;
                            window::extract(&record, &case["window"])
                        })
                        .transpose()?;
                    let plan = prepare(config, base, replay)?;
                    solve(
                        solver.context("Missing solver grant")?,
                        dir,
                        plan,
                        &cancelled,
                    )
                }
            }
        });
        drop(done);
        result
    })?;
    report["ok"] = report["success"].clone();
    report["format"] = json!("ddea.batch/1");
    save(out, "summary.json", &report)?;
    Ok(report)
}
