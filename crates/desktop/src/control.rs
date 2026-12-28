//! 独立控制图的宿主边界。空白图不继承上次打开的工程路径、资源或原生授权。
use super::{
    circuit,
    project_ops::{ProjectOps, requires_native_trust},
};
use crate::payload;
use anyhow::{Context, Result, ensure};
use ddea_project::{Project, control_inspection};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn standalone(doc: &Value) -> bool {
    doc["kind"] == "control"
        && control_inspection::is_unified(doc)
        && ["experimentRoot", "templates"]
            .iter()
            .all(|k| doc.get(*k).is_none())
        && ["instances", "resources", "pathOverrides", "connections"]
            .iter()
            .all(|k| {
                doc.get(*k)
                    .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
            })
}

fn native(doc: &Value) -> bool {
    requires_native_trust(doc, None)
        || doc.get("module").is_some()
        || doc["components"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|b| b["type"] == "CBlock")
}

pub(super) fn is_bound(ops: &ProjectOps, path: &Path, doc: &Value) -> bool {
    Some(path) == ops.root_path.as_deref()
        && path.is_file()
        && ops.saved_root_document.as_ref().is_some_and(|saved| {
            saved["kind"] == "control"
                && saved["projectId"] == doc["projectId"]
                && control_inspection::is_unified(saved)
        })
}

pub(super) fn source(ops: &ProjectOps, request: &Value) -> Result<Option<PathBuf>, Value> {
    let doc = &request["frozenDocument"];
    if request["frozenRevision"].as_u64().is_none()
        || request.get("circuitPlanDigest").is_some()
        || request.get("voltageObservations").is_some()
        || !standalone(doc)
    {
        return Err(payload::diag_item(
            "error",
            "control.unavailable",
            "当前只支持独立内置控制实验，请移除外部依赖并检查修订号。",
            "/experiment/workload",
        ));
    }
    if native(doc) {
        return Err(payload::diag_item(
            "error",
            "trust.denied",
            "独立内置控制实验不接受用户原生代码或 C-Block。",
            "/components",
        ));
    }
    if request["sourcePath"].is_null() {
        return Ok(None);
    }
    if let Some(path) = request["sourcePath"].as_str().map(Path::new)
        && is_bound(ops, path, doc)
    {
        return Ok(Some(path.to_path_buf()));
    }
    Err(payload::diag_item(
        "error",
        "control.source",
        "工程路径未绑定当前独立控制实验，请重新打开工程或另存副本。",
        "/sourcePath",
    ))
}

pub(super) fn builtin_template(doc: &Value) -> bool {
    !native(doc)
        && doc["components"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        && ddea_record::control::validate_builtin_template(doc).is_ok()
}

pub(super) fn save_as(
    request: &Value,
    busy: bool,
    template: bool,
    choose: impl FnOnce() -> Result<Option<PathBuf>>,
) -> Result<Option<PathBuf>> {
    ensure!(!busy, "请在作业结束后保存控制工程。");
    let doc = &request["document"];
    ensure!(
        request.as_object().is_some_and(|m| m.len() == 2)
            && request["requestId"].is_string()
            && if template {
                builtin_template(doc)
            } else {
                standalone(doc) && !native(doc)
            },
        "请使用无外部依赖的内置控制实验或模板，模板不应包含实验配置。"
    );
    ddea_project::validate_project(&Project {
        source: "unsaved.ddea".into(),
        document: doc.clone(),
    })
    .context("控制工程结构无效，请修复后保存。")?;
    let Some(path) = choose()? else {
        return Ok(None);
    };
    circuit::write_project_temp(&path, doc, "ddea")?
        .persist_noclobber(&path)
        .context("无法保存控制工程，请检查目录权限并使用未占用的文件名。")?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uc31_template_dialog_only_exports_builtin_documents() -> Result<()> {
        let work = tempfile::tempdir()?;
        let file = work.path().join("闭环.ddea");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified");
        for name in ["continuous/pi.ddea", "joint/controller.ddea"] {
            let doc = ddea_project::read_json(source.join(name))?;
            let req = json!({"requestId":"test","document":doc});
            assert!(builtin_template(&doc));
            assert!(save_as(&req, false, false, || unreachable!()).is_err());
            assert!(save_as(&req, true, true, || unreachable!()).is_err());
            assert!(save_as(&req, false, true, || Ok(None))?.is_none());
            for (key, invalid) in [
                ("experiment", json!({})),
                ("resources", json!([{"relativePath":"module.dll"}])),
                ("module", json!("user.dll")),
                ("instances", json!([{"relativePath":"other.ddea"}])),
                ("components", json!([{"id":"x","type":"CBlock"}])),
            ] {
                let mut bad = req.clone();
                bad["document"][key] = invalid;
                assert!(save_as(&bad, false, true, || unreachable!()).is_err());
            }
            let mut injected = req.clone();
            injected["path"] = json!(file);
            assert!(save_as(&injected, false, true, || unreachable!()).is_err());
            let dest = file.with_file_name(format!("{}.ddea", doc["projectId"].as_str().unwrap()));
            let choose = || Ok(Some(dest.clone()));
            assert_eq!(save_as(&req, false, true, choose)?.as_ref(), Some(&dest));
            assert!(save_as(&req, false, true, choose).is_err());
            assert_eq!(ddea_project::read_json(&dest)?, doc);
        }
        Ok(())
    }
}
