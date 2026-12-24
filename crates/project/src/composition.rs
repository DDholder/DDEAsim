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
    let path = std::path::absolute(&input.source)?;
    let base = path
        .parent()
        .ok_or_else(|| invalid("", "Missing project directory"))?;
    let target;
    let project = if let Some(link) = input.document.get("experimentRoot") {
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
        target = Project {
            source: base.join(relative),
            document: doc,
        };
        &target
    } else {
        input
    };
    if !is_tree(&project.document) {
        validate_project(project)?;
    }
    let root = std::path::absolute(&project.source)?;
    Ok((
        root.parent().unwrap_or(base).to_owned(),
        lock_project(project)?,
    ))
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

pub(crate) fn freeze_model(project: &Project) -> Result<Value> {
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
    let mut tree = references::resolve(&model, |name| read_template(base, name).map(without_view))?;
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
