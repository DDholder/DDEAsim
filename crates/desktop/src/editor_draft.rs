//! 草稿仅用于编辑。路径只来自原生对话框，既不更新工程的保存目标，也不加载草稿引用的资源。
use super::project_ops::{ProjectOps, template_digest};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
};
use tempfile::NamedTempFile;

const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    format: String,
    version: u32,
    base: Value,
    document: Value,
}

fn check_keys(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().all(check_keys),
        Value::Object(obj) => obj.iter().all(|(k, v)| {
            !matches!(k.as_str(), "__proto__" | "prototype" | "constructor") && check_keys(v)
        }),
        _ => true,
    }
}

fn parse(text: &str) -> Result<Draft> {
    ensure!(text.len() as u64 <= MAX_BYTES, "草稿超过 16 MiB。");
    let draft: Draft = serde_json::from_str(text).context("无法解析独立草稿，请检查文件格式。")?;
    ensure!(
        draft.format == "DDEAsim.editorDraft" && draft.version == 1,
        "不支持此草稿版本。"
    );
    let base = &draft.base;
    let doc = &draft.document;
    let valid = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
    ensure!(
        valid(&base["digest"])
            && valid(&base["projectId"])
            && matches!(base["kind"].as_str(), Some("circuit" | "control"))
            && base["projectId"] == doc["projectId"]
            && base["kind"] == doc["kind"]
            && valid(&doc["schemaVersion"])
            && valid(&doc["interfaceVersion"])
            && doc["ports"].is_array()
            && check_keys(base)
            && check_keys(doc),
        "草稿的工程标识、结构或字段不合法。"
    );
    Ok(draft)
}

fn check_path(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && matches!(path.components().next(), Some(Component::Prefix(p))
                if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            && path.components().all(|part| match part {
                Component::Normal(s) => !s.to_string_lossy().contains(':'),
                Component::ParentDir => false,
                _ => true,
            })
            && path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("ddraft")),
        "请选择本地磁盘上的 .ddraft 文件。"
    );
    Ok(())
}

fn write_new(path: &Path, text: &str) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(path.parent().context("未找到草稿目录。")?)
        .context("无法在所选目录创建草稿临时文件。")?;
    tmp.write_all(text.as_bytes())
        .context("写入草稿失败，原文件未更改。")?;
    tmp.as_file()
        .sync_all()
        .context("同步草稿失败，原文件未更改。")?;
    // 使用不覆盖的最终落盘操作，避免对话框关闭后同名文件被替换。
    tmp.persist_noclobber(path).map_err(|err| {
        if err.error.kind() == std::io::ErrorKind::AlreadyExists {
            anyhow::anyhow!("同名草稿已存在，请另选新文件名。")
        } else {
            anyhow::anyhow!("保存草稿失败，请检查文件名、目录权限和剩余空间。")
        }
    })?;
    Ok(())
}

fn read(path: &Path) -> Result<String> {
    let meta = fs::symlink_metadata(path).context("无法读取草稿文件信息。")?;
    const REPARSE_POINT: u32 = 0x400;
    ensure!(
        meta.is_file() && meta.file_attributes() & REPARSE_POINT == 0,
        "草稿必须是普通文件。"
    );
    ensure!(meta.len() <= MAX_BYTES, "草稿超过 16 MiB。");
    let mut text = String::new();
    File::open(path)
        .context("无法打开草稿。")?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .context("草稿读取失败，请选择完整的 UTF-8 文件。")?;
    Ok(text)
}

// 前端核对草稿基准摘要。此处另行比较宿主已加载的基准、当前磁盘原件和引用，避免混用两套摘要。
fn conflict(ops: &mut ProjectOps, base: &Value) -> bool {
    let Some(path) = ops.root_path.as_deref() else {
        return false;
    };
    let Some(saved) = ops.root_document.as_ref() else {
        return true;
    };
    if saved["kind"] != base["kind"] || saved["projectId"] != base["projectId"] {
        return true;
    }
    let disk = File::open(path)
        .ok()
        .and_then(|f| serde_json::from_reader::<_, Value>(f).ok());
    disk.is_none_or(|doc| template_digest(&doc) != template_digest(saved))
        || ops.check_external_diff(None, None).1
}

pub(super) fn request(
    ops: &mut ProjectOps,
    payload: &Value,
    save: bool,
    smoke: bool,
    busy: bool,
    pick: impl FnOnce() -> Result<Option<PathBuf>>,
) -> Result<Option<Map<String, Value>>> {
    ensure!(!smoke, "冒烟模式下已抑制草稿文件对话框。");
    ensure!(!busy, "作业正在进行，请稍后重试草稿操作。");
    ensure!(
        payload["requestId"]
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= 128)
            && payload
                .as_object()
                .is_some_and(|o| o.len() == if save { 2 } else { 1 }),
        "草稿请求格式错误。"
    );
    let content = if save {
        let text = payload["text"].as_str().context("缺少草稿内容。")?;
        parse(text)?;
        Some(text)
    } else {
        None
    };
    let Some(path) = pick()? else {
        return Ok(None);
    };
    check_path(&path)?;
    let mut reply = Map::new();
    reply.insert("path".into(), json!(path));
    if let Some(text) = content {
        write_new(&path, text)?;
    } else {
        let text = read(&path)?;
        let draft = parse(&text)?;
        reply.insert("conflict".into(), json!(conflict(ops, &draft.base)));
        reply.insert("text".into(), Value::String(text));
        ops.trust.revoke("独立草稿不继承原生信任，请重新校验工程。");
    }
    Ok(Some(reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!({
            "format":"DDEAsim.editorDraft", "version":1,
            "base":{"kind":"circuit","projectId":"example","digest":"saved"},
            "document":{"kind":"circuit","projectId":"example","schemaVersion":"1.0",
                "interfaceVersion":"1.0","ports":[],
                "components":[{"type":"R","id":"未接电阻","p":"out","value":1}]}
        })
    }

    fn save(ops: &mut ProjectOps, path: &Path, draft: &Value) -> Result<()> {
        let payload = json!({"requestId":"save","text":draft.to_string()});
        let result = request(ops, &payload, true, false, false, || Ok(Some(path.into())))?;
        assert_eq!(result.unwrap()["path"], json!(path));
        Ok(())
    }

    fn open(ops: &mut ProjectOps, path: &Path) -> Result<Map<String, Value>> {
        let payload = json!({"requestId":"open"});
        Ok(request(ops, &payload, false, false, false, || Ok(Some(path.into())))?.unwrap())
    }

    #[test]
    fn draft_roundtrip_preserves_project_and_revokes_native_trust() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = dir.path().join("基准.ddec");
        let path = dir.path().join("电路.ddraft");
        let draft = sample();
        let mut base = draft["document"].clone();
        base["components"] = json!([]);
        let mut ops = ProjectOps::default();
        ops.save(Some(&project), &base, false)?;
        let original = fs::read(&project)?;
        let revision = ops.saved_revision;
        ops.trust.granted = true;
        ops.trust.pinned_digest = Some("trusted".into());
        save(&mut ops, &path, &draft)?;
        assert!(ops.trust.granted);
        assert_eq!(fs::read_to_string(&path)?, draft.to_string());
        let reply = open(&mut ops, &path)?;
        assert_eq!(reply["text"], draft.to_string());
        assert_eq!(reply["conflict"], false);
        assert!(!ops.trust.granted);
        assert!(ops.trust.pinned_digest.is_none());
        assert_eq!(ops.entry_path.as_deref(), Some(project.as_path()));
        assert_eq!(ops.saved_revision, revision);
        assert_eq!(ops.current_document, Some(base));
        assert_eq!(fs::read(&project)?, original);
        Ok(())
    }

    #[test]
    fn changed_or_missing_base_opens_only_as_conflicting_copy() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = dir.path().join("base.ddec");
        let path = dir.path().join("copy.ddraft");
        let draft = sample();
        let mut ops = ProjectOps::default();
        ops.save(Some(&project), &draft["document"], false)?;
        save(&mut ops, &path, &draft)?;
        let changed = r#"{"projectId":"changed"}"#;
        fs::write(&project, changed)?;
        let copy = open(&mut ops, &path)?;
        assert_eq!(copy["conflict"], true);
        assert_eq!(copy["text"], draft.to_string());
        assert_eq!(fs::read_to_string(&project)?, changed);
        fs::remove_file(&project)?;
        assert_eq!(open(&mut ops, &path)?["conflict"], true);
        assert!(!project.exists());
        Ok(())
    }

    #[test]
    fn refuses_overwrite_invalid_targets_and_failed_writes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut ops = ProjectOps::default();
        let draft = sample();
        let path = dir.path().join("电路.ddraft");
        fs::write(&path, "原稿")?;
        assert!(save(&mut ops, &path, &draft).is_err());
        assert_eq!(fs::read_to_string(&path)?, "原稿");
        assert!(save(&mut ops, &dir.path().join("missing/copy.ddraft"), &draft).is_err());
        for name in [
            "base.ddec",
            "base.ddea",
            "file.json",
            "base.ddec:x.ddraft",
            "../copy.ddraft",
        ] {
            assert!(check_path(&dir.path().join(name)).is_err());
        }
        assert!(check_path(Path::new("copy.ddraft")).is_err());
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn rejects_corrupt_drafts_without_touching_current_state() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("invalid.ddraft");
        let mut ops = ProjectOps::default();
        ops.trust.granted = true;
        let mut draft = sample();
        draft["version"] = json!(2);
        assert!(save(&mut ops, &path, &draft).is_err());
        assert!(!path.exists());
        let mut unsafe_draft = sample();
        unsafe_draft["document"]["extension"] = json!({"__proto__":{}});
        let mut forged = sample();
        forged["base"]["projectId"] = json!("different");
        for data in [draft, unsafe_draft, forged, sample()["document"].clone()] {
            fs::write(&path, data.to_string())?;
            assert!(open(&mut ops, &path).is_err());
        }
        fs::write(&path, [0xff, 0xfe])?;
        assert!(open(&mut ops, &path).is_err());
        File::create(&path)?.set_len(MAX_BYTES + 1)?;
        assert!(open(&mut ops, &path).is_err());
        assert!(ops.trust.granted && ops.entry_path.is_none());
        Ok(())
    }

    #[test]
    fn smoke_busy_and_path_injection_do_not_launch_a_dialog() -> Result<()> {
        let mut ops = ProjectOps::default();
        let payload = json!({"requestId":"open"});
        let injected = json!({"requestId":"open","path":"x.ddraft"});
        for (msg, smoke, busy) in [
            (&payload, true, false),
            (&payload, false, true),
            (&injected, false, false),
        ] {
            assert!(
                request(&mut ops, msg, false, smoke, busy, || panic!(
                    "不应打开对话框"
                ))
                .is_err()
            );
        }
        assert!(request(&mut ops, &payload, false, false, false, || Ok(None))?.is_none());
        Ok(())
    }
}
