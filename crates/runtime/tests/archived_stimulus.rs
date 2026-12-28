//! 仅在测试临时目录生成 P2 固定激励记录。工作台与正式命令行均不接受旧电路作为新作业。
use anyhow::Result;
use ddea_project::{Diagnostics, prepare_entry};
use ddea_runtime::{RunSession, authorize_builtin};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/platform/fixtures");

fn record(root: &Path, snapshot: &Value, id: &str) -> Result<()> {
    let out = root.join(id);
    fs::create_dir(&out)?;
    fs::create_dir(out.join("snapshot"))?;
    fs::write(
        out.join("snapshot/input.json"),
        ddea_project::canonical_json(snapshot),
    )?;
    let bin =
        PathBuf::from(std::env::var_os("DDEA_STIMULUS_WORKER").expect("需要指定受测的工作进程。"));
    let mut session = RunSession::new(&bin, id, &out, Duration::from_secs(15), 64)?;
    authorize_builtin(snapshot)?;
    session.start(&snapshot["model"])?;
    let info = session.started().clone();
    while session.result().status.is_empty() && session.result().last_seen < 5 {
        session.step()?;
    }
    let result = session.finish()?.clone();
    ddea_record::publish_record(
        &out,
        id,
        root.to_str().unwrap(),
        snapshot,
        &result,
        &info,
        session.transitions(),
    )?;
    if id == "failed" {
        assert_eq!(result.status, "failed");
        assert_eq!(result.durable, 0);
    } else {
        assert_eq!(result.status, "completed");
        assert_eq!(result.durable, 5);
    }
    Ok(())
}

#[test]
fn fixed_stimulus_and_trust() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut dir = tmp.path().to_owned();
    let archive = std::env::var_os("DDEA_STIMULUS_DIR");
    if let Some(path) = &archive {
        dir = PathBuf::from(path);
        fs::create_dir(&dir)?;
    }
    for item in ["buck.ddec", "buck-model.json"] {
        fs::copy(Path::new(SOURCE).join(item), dir.join(item))?;
    }
    let project = dir.join("buck.ddec");
    let (root, snapshot) = prepare_entry(&project)?;
    authorize_builtin(&snapshot)?;
    let mut editor = ddea_project::read_json(&project)?;
    editor["view"]["zoom"] = json!(4);
    let edited = dir.join("layout.ddec");
    fs::write(&edited, editor.to_string())?;
    assert_eq!(prepare_entry(&edited)?.1["digest"], snapshot["digest"]);
    let reject = |doc: &Value, pointer: &str| -> Result<()> {
        fs::write(&edited, doc.to_string())?;
        let candidate = prepare_entry(&edited)?.1;
        let error = authorize_builtin(&candidate)
            .unwrap_err()
            .downcast::<Diagnostics>()?;
        let d = json!(error);
        assert_eq!(d[0]["code"], "trust.denied");
        assert_eq!(d[0]["pointer"], pointer, "{d}");
        Ok(())
    };
    let mut ext = editor.clone();
    ext["buildCommand"] = json!("echo executed > marker");
    fs::write(dir.join("user.dll"), b"not an executable")?;
    ext["resources"]
        .as_array_mut()
        .unwrap()
        .push(json!({"relativePath":"user.dll","restricted":true}));
    reject(&ext, "/buildCommand")?;
    let mut spoof = editor.clone();
    spoof["format"] = json!("ddea.buck-start/1");
    spoof["projectRoot"] = json!("C:/");
    reject(&spoof, "/format")?;
    let mut native = editor.clone();
    native["experiment"]["workload"] = json!({"kind":"buck-g1","mode":"native","dll":"user.dll"});
    reject(&native, "/experiment/workload/dll")?;
    native["experiment"]["workload"]
        .as_object_mut()
        .unwrap()
        .remove("dll");
    native["resources"][0]["restricted"] = json!(true);
    reject(&native, "/resources/0")?;
    assert!(!dir.join("marker").exists());
    if archive.is_some() {
        record(&root, &snapshot, "archive")?;
        editor["experiment"]["workload"]["samples"][0] = json!(2);
        fs::write(&edited, editor.to_string())?;
        record(&root, &prepare_entry(&edited)?.1, "failed")?;
    }
    Ok(())
}
