//! Static expansion shared by disk preparation and offline snapshot validation.
use crate::{Diagnostics, Tree, snapshot::safe_path, validation};
use anyhow::Result;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};

const MAX_DEPTH: usize = 64;
const MAX_INSTANCES: usize = 10_000;
const MAX_CONNECTIONS: usize = 100_000;

impl Diagnostics {
    // Keep pointers local to the original source document, including on replay.
    pub(crate) fn located(mut self, path: &str, source: &str) -> Self {
        if !path.is_empty() {
            for d in &mut self.0 {
                d.origin = Some(Box::new(crate::control_inspection::Origin {
                    path: path.split('/').map(String::from).collect(),
                    source: source.to_owned(),
                    port_id: None,
                }));
                d.message = format!("Instance {path} ({source}): {}", d.message);
            }
        }
        self
    }
}

fn extension(name: &str) -> &str {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
}

/// Check every reference before asking the loader for any of this template's children.
fn check_template(doc: &Value, path: &str, source: &str) -> Result<()> {
    let ext = if source.is_empty() {
        if doc["kind"] == "control" {
            "ddea"
        } else {
            "ddec"
        }
    } else {
        extension(source)
    };
    let mut errors = validation::header(doc, ext, false);
    let mut ids = HashSet::new();
    for (i, item) in doc["instances"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let pointer = format!("/instances/{i}");
        if !errors.object(item, &pointer) {
            continue;
        }
        let id = errors.text(item, "instanceId", &pointer, &[]);
        if !id.is_empty() {
            if id.trim().is_empty()
                || matches!(id, "self" | "." | "..")
                || id.contains(['/', '\\'])
                || id.contains(char::is_control)
            {
                errors.push(
                    "instance.id",
                    format!("{pointer}/instanceId"),
                    "Invalid or reserved instance ID",
                );
            } else if !ids.insert(id) {
                errors.push(
                    "instance.duplicate",
                    format!("{pointer}/instanceId"),
                    format!("Duplicate instance ID {id}"),
                );
            }
        }
        errors.text(item, "targetProjectId", &pointer, &[]);
        errors.text(item, "interfaceVersion", &pointer, &[]);
        let name = errors.text(item, "relativePath", &pointer, &[]);
        if !name.is_empty()
            && (!safe_path(name) || !matches!(extension(&name.replace('\\', "/")), "ddec" | "ddea"))
        {
            errors.push(
                "reference.path",
                format!("{pointer}/relativePath"),
                format!("Expected a safe relative project path for {id}"),
            );
        }
    }
    errors.located(path, source).check()
}

struct Frame {
    path: String,
    source: String,
    project_id: String,
    next: usize,
}

pub(crate) fn resolve(root: &Value, mut load: impl FnMut(&str) -> Result<Value>) -> Result<Tree> {
    check_template(root, "", "")?;
    let mut tree = Tree {
        templates: BTreeMap::from([(String::new(), root.clone())]),
        nodes: BTreeMap::from([(String::new(), String::new())]),
    };
    let mut stack = vec![Frame {
        path: String::new(),
        source: String::new(),
        project_id: root["projectId"].as_str().unwrap().to_owned(),
        next: 0,
    }];
    let mut connections = root["connections"].as_array().map_or(0, Vec::len);
    // The cache is not a visited set: every occurrence gets its own descendants.
    while let Some(parent) = stack.last_mut() {
        let i = parent.next;
        let Some(item) = tree.templates[&parent.source]["instances"].get(i) else {
            stack.pop();
            continue;
        };
        parent.next += 1;
        // check_template has checked the type and spelling of each field.
        let id = item["instanceId"].as_str().unwrap();
        let path = if parent.path.is_empty() {
            id.to_owned()
        } else {
            format!("{}/{id}", parent.path)
        };
        let name = item["relativePath"].as_str().unwrap().replace('\\', "/");
        let source = match parent.source.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{name}"),
            None => name,
        };
        // 引用字段位于父文档。保留目标实例的路径及旧诊断的消息内容。
        let owner = parent.source.clone();
        let at_reference = |errors: Diagnostics| {
            let mut errors = errors.located(&path, &source);
            for d in &mut errors.0 {
                if let Some(origin) = &mut d.origin {
                    origin.source.clone_from(&owner);
                }
            }
            errors
        };
        let error = |code: &str, field: &str, message: String| {
            at_reference(Diagnostics::one(
                code,
                format!("/instances/{i}/{field}"),
                message,
            ))
        };
        if stack.len() > MAX_DEPTH || tree.nodes.len() > MAX_INSTANCES {
            return Err(error(
                "reference.limit",
                "relativePath",
                format!("Exceeded depth {MAX_DEPTH} or {MAX_INSTANCES} expanded instances"),
            )
            .into());
        }
        let target = item["targetProjectId"].as_str().unwrap().to_owned();
        let version = item["interfaceVersion"].as_str().unwrap().to_owned();
        if !tree.templates.contains_key(&source) {
            let doc = load(&source).map_err(|err| {
                let mut errors = err
                    .downcast::<Diagnostics>()
                    .unwrap_or_else(|err| Diagnostics::one("reference.read", "", err.to_string()));
                for d in &mut errors.0 {
                    d.pointer = format!("/instances/{i}/relativePath");
                }
                at_reference(errors)
            })?;
            check_template(&doc, &path, &source)?;
            tree.templates.insert(source.clone(), doc);
        }
        let doc = &tree.templates[&source];
        let project_id = doc["projectId"].as_str().unwrap();
        if stack
            .iter()
            .any(|frame| frame.source == source || frame.project_id == project_id)
        {
            let mut chain: Vec<_> = stack
                .iter()
                .map(|frame| frame.project_id.as_str())
                .collect();
            chain.push(project_id);
            return Err(error("reference.cycle", "relativePath", chain.join(" -> ")).into());
        }
        if project_id != target {
            return Err(error(
                "reference.target",
                "targetProjectId",
                format!("Expected {target}, found {project_id}"),
            )
            .into());
        }
        if doc["interfaceVersion"] != version {
            return Err(error(
                "reference.version",
                "interfaceVersion",
                format!("Expected {version}, found {}", doc["interfaceVersion"]),
            )
            .into());
        }
        connections += doc["connections"].as_array().map_or(0, Vec::len);
        if connections > MAX_CONNECTIONS {
            return Err(error(
                "reference.limit",
                "relativePath",
                format!("Exceeded {MAX_CONNECTIONS} expanded connections"),
            )
            .into());
        }
        tree.nodes.insert(path.clone(), source.clone());
        stack.push(Frame {
            path,
            source,
            project_id: project_id.to_owned(),
            next: 0,
        });
    }
    validation::validate_tree(&tree)?;
    Ok(tree)
}
