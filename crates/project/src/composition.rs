//! One read-only preparation chain for the CLI and both editors. Entry aliases
//! select an experiment; they are never solver inputs or implicit overrides.
use crate::{
    Diagnostics, InstancePlan, Project, Snapshot, Tree, instances, lock_project, overrides,
    read_project, references, snapshot::read_template, validate_project,
};
use anyhow::Result;
use serde_json::Value;
use std::path::{Path, PathBuf};

fn invalid(pointer: &str, message: &str) -> anyhow::Error {
    Diagnostics::one("reference.invalid", pointer, message).into()
}

fn is_tree(doc: &Value) -> bool {
    doc["instances"].as_array().is_some_and(|a| !a.is_empty())
}

pub(crate) fn check_reserved(doc: &Value) -> Result<()> {
    for key in ["templates", "experimentRoot"] {
        if doc.get(key).is_some() {
            return Err(invalid(
                &format!("/{key}"),
                "Reserved field in project model",
            ));
        }
    }
    if !is_tree(doc)
        && doc
            .get("pathOverrides")
            .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
    {
        return Err(invalid("/pathOverrides", "No child instances to override"));
    }
    Ok(())
}

/// Return the actual dependency base along with the immutable snapshot.
pub fn prepare_entry(source: impl AsRef<Path>) -> Result<(PathBuf, Snapshot)> {
    prepare_input(&read_project(std::path::absolute(source)?)?)
}

/// Editors can freeze an unsaved document without writing it to the source file.
pub fn prepare_input(input: &Project) -> Result<(PathBuf, Snapshot)> {
    let (base, target) = resolve_input(input)?;
    let project = target.as_ref().unwrap_or(input);
    let root = std::path::absolute(&project.source)?;
    let directory = root.parent().unwrap_or(&base);
    let mut projected;
    let project = if has_circuit_devices(&project.document) {
        projected = project.clone();
        project_circuit_l1(&mut projected.document, directory)?;
        &projected
    } else {
        project
    };
    if !is_tree(&project.document) {
        validate_project(project)?;
    }
    Ok((directory.to_owned(), lock_project(project)?))
}

fn has_circuit_devices(doc: &Value) -> bool {
    doc["experiment"]["workload"]["kind"] == "circuit-l1"
        && doc["components"].as_array().is_some_and(|parts| {
            parts
                .iter()
                .any(|p| p.get("l2Model").is_some() || p.get("l2Config").is_some())
        })
}

/// 仅从内置电路的执行副本分离器件级模型。原工程保留所有参数和资源。
/// 未被器件卡引用的文件、受限资源和 L1 共用模型仍须经过原有授权检查。
pub fn project_circuit_l1(doc: &mut Value, root: &Path) -> Result<()> {
    if !has_circuit_devices(doc) {
        return Ok(());
    }
    let mut l1 = std::collections::BTreeSet::new();
    let mut l2 = std::collections::BTreeSet::new();
    for part in doc
        .get_mut("components")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(name) = part["model"].as_str() {
            l1.insert(name.replace('\\', "/"));
        }
        if !matches!(
            part["type"].as_str(),
            Some("Switch" | "IGBT" | "Mosfet" | "MOSFET" | "Diode")
        ) {
            continue;
        }
        if let Some(fields) = part.as_object_mut() {
            fields.remove("l2Config");
            if let Some(Value::String(name)) = fields.remove("l2Model") {
                l2.insert(name.replace('\\', "/"));
            }
        }
    }
    let Some(resources) = doc.get_mut("resources").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let mut separate = std::collections::BTreeSet::new();
    for resource in resources.iter() {
        let Some(path) = resource["relativePath"].as_str() else {
            continue;
        };
        let path = path.replace('\\', "/");
        if resource["restricted"] != false
            || !path.ends_with(".json")
            || !l2.contains(&path)
            || l1.contains(&path)
        {
            continue;
        }
        let card = read_template(root, &path)?;
        if card["kind"] == "device-model-l2" {
            separate.insert(path);
            if let Some(lib) = card["spiceFile"].as_str().filter(|s| s.ends_with(".lib")) {
                separate.insert(lib.replace('\\', "/"));
            }
        }
    }
    resources.retain(|r| {
        let Some(path) = r["relativePath"].as_str() else {
            return true;
        };
        let path = path.replace('\\', "/");
        r["restricted"] != false || l1.contains(&path) || !separate.contains(&path)
    });
    Ok(())
}

/// 只读解析实验入口，保留根文档的布局和断口。编辑副本后仍需调用
/// `prepare_input` 冻结依赖并独立检查执行授权。
pub fn resolve_experiment_root(input: &Project) -> Result<Project> {
    let (_, target) = resolve_input(input)?;
    Ok(target.unwrap_or_else(|| input.clone()))
}

fn resolve_input(input: &Project) -> Result<(PathBuf, Option<Project>)> {
    let path = std::path::absolute(&input.source)?;
    let base = path
        .parent()
        .ok_or_else(|| invalid("", "Missing project directory"))?;
    let target = if let Some(link) = input.document.get("experimentRoot") {
        validate_project(input)?;
        let keys = [
            "schemaVersion",
            "interfaceVersion",
            "projectId",
            "kind",
            "ports",
            "view",
            "experimentRoot",
        ];
        if !input.document["ports"]
            .as_array()
            .is_some_and(Vec::is_empty)
            || !input
                .document
                .as_object()
                .unwrap()
                .keys()
                .all(|k| keys.contains(&k.as_str()))
            || link.as_object().is_none_or(|m| m.len() != 3)
        {
            return Err(invalid(
                "/experimentRoot",
                "Entry must only select a project, not declare solver inputs",
            ));
        }
        let relative = link["relativePath"]
            .as_str()
            .ok_or_else(|| invalid("/experimentRoot/relativePath", "Expected a project path"))?
            .replace('\\', "/");
        if !relative.ends_with(".ddec") && !relative.ends_with(".ddea") {
            return Err(invalid(
                "/experimentRoot/relativePath",
                "Expected a project file",
            ));
        }
        let doc = read_template(base, &relative)?;
        for (key, expected) in [
            ("projectId", "targetProjectId"),
            ("interfaceVersion", "interfaceVersion"),
        ] {
            if !link[expected].is_string() || link[expected] != doc[key] {
                return Err(invalid(
                    &format!("/experimentRoot/{expected}"),
                    "Experiment identity or interface mismatch",
                ));
            }
        }
        Some(Project {
            source: base.join(relative),
            document: doc,
        })
    } else {
        None
    };
    Ok((base.to_owned(), target))
}

fn compile(tree: &Tree) -> Result<InstancePlan> {
    for doc in tree.templates.values() {
        check_reserved(doc)?;
        if doc.get("view").is_some() {
            return Err(invalid("/view", "Unexpected view in frozen template"));
        }
    }
    instances::allocate(tree, overrides::effective(tree)?)
}

fn without_view(mut doc: Value) -> Value {
    if let Some(fields) = doc.as_object_mut() {
        fields.remove("view");
    }
    doc
}

pub(crate) fn check_standalone(doc: &Value) -> Result<()> {
    check_reserved(doc)?;
    if !is_tree(doc)
        && ["parameters", "fidelity", "probes", "module"]
            .iter()
            .any(|k| doc.get(*k).is_some())
    {
        let tree = Tree {
            templates: [(String::new(), doc.clone())].into(),
            nodes: [(String::new(), String::new())].into(),
        };
        compile(&tree)?;
    }
    Ok(())
}

pub(crate) fn check_open_nets(doc: &Value) -> std::result::Result<(), Diagnostics> {
    if let Some(gaps) = doc["view"].get("openNets")
        && !gaps.as_array().is_some_and(Vec::is_empty)
    {
        return Err(Diagnostics::one(
            "circuit.open_terminal",
            "/view/openNets",
            "原理图存在未完成的接线，请先接好断口。",
        ));
    }
    Ok(())
}

pub(crate) fn freeze_model(project: &Project) -> Result<Value> {
    let generic = project.document["experiment"]["workload"]["kind"] == "circuit-l1";
    if generic {
        check_open_nets(&project.document)?;
    }
    let mut model = without_view(project.document.clone());
    if !is_tree(&model) {
        check_standalone(&model)?;
        return Ok(model);
    }
    check_reserved(&model)?;
    let ext = project.source.extension().and_then(|s| s.to_str());
    if !matches!(
        (ext, model["kind"].as_str()),
        (Some("ddec"), Some("circuit")) | (Some("ddea"), Some("control"))
    ) {
        return Err(Diagnostics::one(
            "project.kind",
            "/kind",
            "Experiment kind and extension disagree",
        )
        .into());
    }
    let base = project.source.parent().unwrap_or(Path::new(""));
    let mut tree = references::resolve(&model, |name| {
        let doc = read_template(base, name)?;
        if generic {
            check_open_nets(&doc)?;
        }
        Ok(without_view(doc))
    })?;
    compile(&tree)?;
    tree.templates.remove("");
    model["templates"] = Value::Object(tree.templates.into_iter().collect());
    Ok(model)
}

/// Derive the graph again instead of trusting stored edges, slot assignments or
/// caller-supplied effective values. Reject orphan templates as well as gaps.
pub(crate) fn restore(model: &Value) -> Result<InstancePlan> {
    let templates = model["templates"]
        .as_object()
        .filter(|_| is_tree(model))
        .ok_or_else(|| invalid("/templates", "Expected a frozen reference tree"))?;
    let root = Value::Object(
        model
            .as_object()
            .unwrap()
            .iter()
            .filter(|(k, _)| *k != "templates")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    );
    let tree = references::resolve(&root, |name| {
        templates
            .get(name)
            .cloned()
            .ok_or_else(|| invalid("/templates", &format!("Missing locked template: {name}")))
    })?;
    if tree.templates.len() != templates.len() + 1 {
        return Err(invalid("/templates", "Unexpected unreferenced template"));
    }
    compile(&tree)
}
