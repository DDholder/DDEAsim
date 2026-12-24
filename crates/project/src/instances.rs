//! Stable slots belong to the compiled tree, never to a template or a run.
use crate::{
    Diagnostics, Effective, Tree,
    validation::{UNITS, normalize_unit},
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstancePlan {
    pub instances: Vec<Instance>,
    pub connections: Vec<Connection>,
}

/// Resolved slots, ordered independently of wire and declaration order.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Connection {
    pub owner: usize,
    pub from: Endpoint,
    pub to: Endpoint,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Endpoint {
    pub instance: usize,
    pub port: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Instance {
    /// Index into both the plan and each run's state array.
    pub slot: usize,
    /// Slash-separated instance IDs; the experiment root is the empty string.
    pub path: String,
    /// Template key in the frozen model, empty for the root.
    pub source: String,
    pub effective: Effective,
    /// Local port slot -> stable port ID in the source document.
    pub ports: Vec<String>,
    pub probes: Vec<Probe>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    /// Local index into the owning instance's probe values.
    pub slot: usize,
    pub id: String,
    /// Persistent binding: instance path and probe ID, independent of name and slot.
    pub key: String,
    pub name: String,
    pub unit: String,
    pub dtype: String,
    pub policy: String,
    pub side: String,
}

/// Mutable data is never serialized into the plan. The worker can own its
/// solver, queues and firmware context in `state` without sharing a template.
#[derive(Debug)]
pub struct InstanceState<S = Vec<f64>> {
    pub parameters: BTreeMap<String, f64>,
    /// None until the first sample, distinct from an observed zero.
    pub probes: Box<[Option<f64>]>,
    pub state: S,
}

impl InstancePlan {
    pub fn new_run(&self) -> Box<[InstanceState]> {
        self.new_run_with(|_| Vec::new())
    }

    /// Construct the worker's mutable state once per instance, not per source.
    pub fn new_run_with<S>(&self, mut init: impl FnMut(&Instance) -> S) -> Box<[InstanceState<S>]> {
        self.instances
            .iter()
            .map(|instance| InstanceState {
                parameters: instance.effective.parameters.clone(),
                probes: vec![None; instance.probes.len()].into_boxed_slice(),
                state: init(instance),
            })
            .collect()
    }
}

fn probes(doc: &Value, path: &str, errors: &mut Diagnostics) -> Vec<Probe> {
    let Some(items) = doc.get("probes") else {
        return vec![];
    };
    let Some(items) = items.as_array() else {
        errors.push("field.array", "/probes", "Expected an array");
        return vec![];
    };
    let mut by_id = BTreeMap::new();
    for (i, item) in items.iter().enumerate() {
        let at = format!("/probes/{i}");
        if !errors.object(item, &at) {
            continue;
        }
        let id = errors.text(item, "probeId", &at, &[]);
        if id.is_empty() {
            continue;
        }
        if id.trim().is_empty()
            || matches!(id, "." | "..")
            || id.contains(['/', '\\'])
            || id.contains(char::is_control)
        {
            errors.push(
                "probe.id",
                format!("{at}/probeId"),
                "Expected a single probe ID, not a path",
            );
            continue;
        }
        let unit = normalize_unit(errors.text(item, "unit", &at, &[]));
        if !unit.is_empty() && !UNITS.contains(&unit) {
            errors.push(
                "probe.unit",
                format!("{at}/unit"),
                "Expected an SI unit; use 1 for dimensionless",
            );
        }
        let probe = Probe {
            slot: 0,
            id: id.into(),
            key: if path.is_empty() {
                id.into()
            } else {
                format!("{path}/{id}")
            },
            name: errors.text(item, "name", &at, &[]).into(),
            unit: unit.into(),
            dtype: errors
                .text(
                    item,
                    "dtype",
                    &at,
                    &["double", "float", "int32_t", "uint8_t"],
                )
                .into(),
            policy: errors.text(item, "policy", &at, &[]).into(),
            side: errors.text(item, "side", &at, &["left", "right"]).into(),
        };
        if by_id.insert(id, probe).is_some() {
            errors.push(
                "probe.duplicate",
                format!("{at}/probeId"),
                format!("Duplicate probe ID {id}"),
            );
        }
    }
    by_id
        .into_values()
        .enumerate()
        .map(|(slot, probe)| Probe { slot, ..probe })
        .collect()
}

// Validation has already checked the endpoint contracts in their source scope.
// Bind them once here so workers and editors need not resolve local IDs again.
fn bind(tree: &Tree, instances: &[Instance]) -> Result<Vec<Connection>> {
    let mut edges = Vec::new();
    for owner in instances {
        let endpoint = |end: &Value| -> Result<Endpoint> {
            let id = end["instanceId"].as_str().context("Missing instance ID")?;
            let instance = if id == "self" {
                owner.slot
            } else {
                let path = if owner.path.is_empty() {
                    id.to_owned()
                } else {
                    format!("{}/{id}", owner.path)
                };
                instances
                    .binary_search_by(|i| i.path.cmp(&path))
                    .ok()
                    .context("Missing instance slot")?
            };
            let port_id = end["portId"].as_str().context("Missing port ID")?;
            let port = instances[instance]
                .ports
                .binary_search_by(|p| p.as_str().cmp(port_id))
                .ok()
                .context("Missing port slot")?;
            Ok(Endpoint { instance, port })
        };
        for edge in tree.templates[&owner.source]["connections"]
            .as_array()
            .into_iter()
            .flatten()
        {
            edges.push(Connection {
                owner: owner.slot,
                from: endpoint(&edge["from"])?,
                to: endpoint(&edge["to"])?,
            });
        }
    }
    edges.sort_unstable();
    Ok(edges)
}

pub(crate) fn allocate(
    tree: &Tree,
    effective: BTreeMap<String, Effective>,
) -> Result<InstancePlan> {
    ensure!(
        tree.nodes.keys().eq(effective.keys()),
        "Effective inputs do not match the instance tree"
    );
    let mut instances = Vec::with_capacity(tree.nodes.len());
    let mut modules = BTreeMap::new();
    // Tree nodes are ordered by full stable path, including the root at slot 0.
    for (slot, ((path, source), effective)) in
        tree.nodes.iter().zip(effective.into_values()).enumerate()
    {
        let doc = &tree.templates[source];
        let mut errors = Diagnostics::default();
        if let Some(module) = doc.get("module")
            && errors.object(module, "/module")
        {
            let id = errors.text(module, "moduleId", "/module", &[]);
            if let Some(reentrant) = module["reentrant"].as_bool() {
                // Module identity spans different templates. A conflicting declaration
                // must not weaken a previous single-instance restriction or vice versa.
                if let Some((first, allowed)) = modules.insert(id, (path, reentrant))
                    && !(allowed && reentrant)
                {
                    errors.push(
                        "module.nonReentrant",
                        "/module/moduleId",
                        format!("Non-reentrant module {id:?} already used by instance {first:?}"),
                    );
                }
            } else {
                errors.push(
                    "module.reentrant",
                    "/module/reentrant",
                    "Expected a boolean",
                );
            }
        }
        let probes = probes(doc, path, &mut errors);
        errors.located(path, source).check()?;
        let mut ports: Vec<_> = doc["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["portId"].as_str().map(str::to_owned))
            .collect();
        ports.sort_unstable();
        instances.push(Instance {
            slot,
            path: path.clone(),
            source: source.clone(),
            effective,
            ports,
            probes,
        });
    }
    let connections = bind(tree, &instances)?;
    Ok(InstancePlan {
        instances,
        connections,
    })
}
