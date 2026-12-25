//! 由 tools/verify_topology_inventory.py 提供版本库中的入口列表和临时报告目录。
//! 保存和重读均使用临时文件，依赖仍以原路径为基准，避免复制或执行第三方资源。
use anyhow::{Context, Result, ensure};
use ddea_project::{
    Diagnostics, Project, canonical_json, prepare_input, prepare_tree_input, read_json,
    read_project, sha256,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn inspect(prepared: Result<(std::path::PathBuf, Value)>) -> Result<Value> {
    match prepared {
        Ok((_, snapshot)) => {
            let model = &snapshot["model"];
            let authorization = match ddea_record::authorize_builtin(&snapshot) {
                Ok(()) => json!({"allowed":true}),
                Err(error) => {
                    let errors = error.downcast::<Diagnostics>()?;
                    json!({"allowed":false,"reasons":errors.0.iter().map(|d|json!({"code":d.code,"pointer":d.pointer})).collect::<Vec<_>>()})
                }
            };
            Ok(
                json!({"digest":snapshot["digest"],"model":sha256(canonical_json(model).as_bytes()),
                "builtin":authorization,
                "resources":snapshot["resources"], "workload":model["experiment"]["workload"]["kind"],
                "ports":model["ports"], "instances":model["instances"], "overrides":model["pathOverrides"]}),
            )
        }
        Err(error) => {
            let issues = error.downcast::<Diagnostics>()?;
            Ok(
                json!({"rejected":issues.0.iter().map(|d|json!({"code":d.code,"pointer":d.pointer})).collect::<Vec<_>>()}),
            )
        }
    }
}

fn read_both(project: &Project) -> Result<Value> {
    Ok(json!({"cli":inspect(prepare_input(project))?,"tree":inspect(prepare_tree_input(project))?}))
}

fn inventory(path: &Path) -> Result<Value> {
    let original = read_project(path)?;
    let first = read_both(&original)?;
    let mut edit = original.clone();
    edit.document["view"]["pan"] = json!([67, 93]);
    edit.document["view"]["zoom"] = json!(1.375);
    let layout = read_both(&edit)?;
    let dir = tempfile::tempdir()?;
    let saved = dir.path().join(path.file_name().unwrap());
    let mut saves = Vec::new();
    let mut previous = edit.document.clone();
    for _ in 0..2 {
        let bytes = canonical_json(&previous);
        fs::write(&saved, &bytes)?;
        let mut reopened = read_project(&saved)?;
        reopened.source = original.source.clone();
        let stable = reopened.document == edit.document && read_both(&reopened)? == first;
        saves.push(json!({"content":sha256(bytes.as_bytes()),"stable":stable}));
        previous = reopened.document;
    }
    let mut projected = previous;
    let mut baseline = original.document.clone();
    for doc in [&mut projected, &mut baseline] {
        doc.as_object_mut()
            .context("工程应为对象。")?
            .remove("view");
    }
    Ok(
        json!({"readers":first, "layoutStable":first==layout,"saves":saves,
        "modelPreserved":baseline==projected,"fileUnchanged":read_json(path)?==original.document,
        "entry":original.document["experimentRoot"],"kind":original.document["kind"]}),
    )
}

#[test]
fn inventory_legacy_projects() -> Result<()> {
    let unexpected = json!({"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit",
        "projectId":"unknown","ports":[],"components":[{"id":"custom","type":"UnknownDevice","data":{"x":7}}],
        "experiment":{"workload":{"kind":"circuit-l1"},"endTime":0.001}});
    let restored = ddea_project::parse_json(canonical_json(&unexpected).as_bytes())?;
    ensure!(restored == unexpected, "未知元件或扩展字段丢失。");
    let frozen = ddea_project::lock_project(&Project {
        source: "unknown.ddec".into(),
        document: restored,
    })?;
    let blocked = ddea_record::authorize_builtin(&frozen)
        .unwrap_err()
        .downcast::<Diagnostics>()?;
    ensure!(
        blocked.0[0].code == "trust.denied" && blocked.0[0].pointer == "/components/0/type",
        "未知元件未得到精确授权诊断。"
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let Some(input) = std::env::var_os("DDEA_INVENTORY_INPUT") else {
        // 普通工作区测试直接验证两种入口。独立盘点工具传入 Git 中的完整清单。
        for file in ["buck_circuit_entry.ddec", "buck_control_entry.ddea"] {
            let row = inventory(
                &root
                    .join("tests/app/fixtures/a3/v06_buck_coupled")
                    .join(file),
            )?;
            ensure!(
                row["layoutStable"] == true
                    && row["modelPreserved"] == true
                    && row["fileUnchanged"] == true
                    && row["saves"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|v| v["stable"] == true),
                "双入口保存或布局隔离失败。"
            );
        }
        return Ok(());
    };
    let request = read_json(input)?;
    let mut projects = json!({});
    for item in request.as_array().context("盘点清单必须是数组。")? {
        let file = item.as_str().context("路径格式错误。")?;
        let path = root.join(file).canonicalize()?;
        ensure!(path.starts_with(&root), "工程路径越界。");
        projects[file] = inventory(&path).with_context(|| format!("检查 {file} 失败。"))?;
    }
    fs::write(
        std::env::var_os("DDEA_INVENTORY_OUTPUT").context("缺少输出路径。")?,
        serde_json::to_vec(&projects)?,
    )?;
    Ok(())
}
