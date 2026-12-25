//! Narrow, data-only P3 execution profile shared by host, worker and replay.
//! General compositions are inspectable; never silently drop an unsupported block.
use super::{deny, fields, interfaces};
use anyhow::Result;
use ddea_project::{InstancePlan, instance_plan};
use serde_json::Value;
use std::collections::VecDeque;

pub struct InstanceSamples {
    pub plan: InstancePlan,
    pub period: f64,
    pub samples: Vec<f64>,
    pub order: Vec<Operation>,
}

pub struct Operation {
    pub slot: usize,
    pub input: usize,
    pub accumulate: bool,
}

fn each<'a>(doc: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    doc[key].as_array().into_iter().flatten()
}

pub(super) fn tree_fields(doc: &Value, physical: bool) -> Result<()> {
    if !physical && doc.get("netBindings").is_some() {
        return Err(deny("/netBindings", "当前目标不支持物理端口绑定。"));
    }
    fields(
        doc,
        "",
        &[
            "schemaVersion",
            "interfaceVersion",
            "projectId",
            "kind",
            "fidelity",
        ],
        &[
            "ports",
            "clocks",
            "instances",
            "connections",
            "pathOverrides",
            "resources",
            "components",
            "probes",
            "parameters",
            "experiment",
            "templates",
            "netBindings",
        ],
    )?;
    interfaces(doc)?;
    for (i, param) in each(doc, "parameters").enumerate() {
        fields(
            param,
            &format!("/parameters/{i}"),
            &[
                "parameterId",
                "default",
                "unit",
                "min",
                "max",
                "structural",
                "visible",
            ],
            &[],
        )?;
    }
    for (i, probe) in each(doc, "probes").enumerate() {
        fields(
            probe,
            &format!("/probes/{i}"),
            &["probeId", "unit", "name", "dtype", "policy", "side"],
            &[],
        )?;
    }
    bindings(doc)
}

fn check_template(doc: &Value, root: bool, clock: &Value) -> Result<()> {
    tree_fields(doc, false)?;
    if !doc["clocks"]
        .as_array()
        .is_some_and(|a| a.len() == 1 && a[0] == *clock)
    {
        return Err(deny("/clocks", "Expected one shared sample clock"));
    }
    let ports = doc["ports"].as_array().unwrap(); // validated during instance_plan
    let signal = |id: &str, direction: &str| {
        ports.iter().any(|p| {
            p["portId"] == id
                && p["direction"] == direction
                && p["kind"] == "signal"
                && p["unit"] == "1"
                && p["width"] == 1
                && p["dtype"] == "double"
                && p["clockId"] == clock["clockId"]
        })
    };
    if root {
        if ports.len() != 1
            || !signal("stimulus", "output")
            || each(doc, "components").next().is_some()
            || each(doc, "probes").next().is_some()
            || each(doc, "parameters").next().is_some()
        {
            return Err(deny("/ports", "Expected a stimulus-only experiment root"));
        }
    } else {
        if ports.len() != 2
            || !signal("in", "input")
            || !signal("out", "output")
            || !ports
                .iter()
                .any(|p| p["portId"] == "out" && p["directInputs"] == serde_json::json!(["in"]))
        {
            return Err(deny("/ports", "Expected a scalar in -> out block"));
        }
        let block = &doc["components"][0];
        if doc.get("experiment").is_some()
            || each(doc, "components").count() != 1
            || !matches!(block["type"].as_str(), Some("Gain" | "Accumulator"))
        {
            return Err(deny(
                "/components",
                "Expected one built-in Gain or Accumulator",
            ));
        }
        fields(block, "/components/0", &["id", "type"], &[])?;
        let param = &doc["parameters"][0];
        if each(doc, "parameters").count() != 1
            || param["parameterId"] != "gain"
            || param["unit"] != "1"
        {
            return Err(deny("/parameters", "Expected a dimensionless gain"));
        }
        let probe = &doc["probes"][0];
        if each(doc, "probes").count() != 1
            || probe["probeId"] != "out"
            || probe["unit"] != "1"
            || probe["policy"] != "sample"
            || probe["side"] != "right"
            || probe["dtype"] != "double"
        {
            return Err(deny("/probes", "Expected a right-side out sample"));
        }
    }
    Ok(())
}

fn bindings(doc: &Value) -> Result<()> {
    for item in each(doc, "instances") {
        fields(
            item,
            "/instances",
            &[
                "instanceId",
                "targetProjectId",
                "relativePath",
                "interfaceVersion",
                "fidelity",
            ],
            &["overrides"],
        )?;
    }
    for item in each(doc, "pathOverrides") {
        fields(
            item,
            "/pathOverrides",
            &["path", "fidelity"],
            &["overrides"],
        )?;
    }
    for edge in each(doc, "connections") {
        fields(edge, "/connections", &[], &["from", "to"])?;
        for end in ["from", "to"] {
            fields(&edge[end], "/connections", &["instanceId", "portId"], &[])?;
        }
    }
    Ok(())
}

fn buck_fields(doc: &Value, circuit: bool) -> Result<()> {
    tree_fields(doc, false)?;
    super::components(doc, circuit)?;
    if circuit {
        super::experiment(doc)?;
    } else if doc.get("experiment").is_some() || each(doc, "resources").next().is_some() {
        return Err(deny(
            "",
            "PI child may not declare experiments or resources",
        ));
    }
    Ok(())
}

/// The circuit and every reachable template must independently satisfy the
/// built-in data allowlist. Never strip fields in order to authorize a tree.
pub fn authorize_coupled_buck(snapshot: &Value) -> Result<ddea_project::CoupledBuck> {
    let compiled = ddea_project::compile_coupled_buck(snapshot)?;
    let model = &snapshot["model"];
    buck_fields(model, true)?;
    let source = &compiled.plan.instances[1].source;
    if let Err(error) = buck_fields(&model["templates"][source], false) {
        return Err(in_template(error, source));
    }
    Ok(compiled)
}

pub(super) fn in_template(error: anyhow::Error, source: &str) -> anyhow::Error {
    let mut diagnostics = match error.downcast::<ddea_project::Diagnostics>() {
        Ok(diagnostics) => diagnostics,
        Err(error) => return error,
    };
    let prefix = format!(
        "/templates/{}",
        source.replace('~', "~0").replace('/', "~1")
    );
    for entry in &mut diagnostics.0 {
        entry.pointer.insert_str(0, &prefix);
    }
    diagnostics.into()
}

impl InstanceSamples {
    pub fn compile(snapshot: &Value) -> Result<Self> {
        let plan = instance_plan(snapshot)?;
        let model = &snapshot["model"];
        if !snapshot["resources"].as_array().unwrap().is_empty() {
            return Err(deny(
                "/resources",
                "Sampled instances cannot load external resources",
            ));
        }
        let clock = &model["clocks"][0];
        check_template(model, true, clock)?;
        for (source, doc) in model["templates"].as_object().unwrap() {
            if let Err(error) = check_template(doc, false, clock) {
                return Err(in_template(error, source));
            }
        }
        let experiment = &model["experiment"];
        fields(
            experiment,
            "/experiment",
            &["seed", "toolchain", "endTime"],
            &["workload"],
        )?;
        let work = &experiment["workload"];
        fields(
            work,
            "/experiment/workload",
            &["kind", "signal"],
            &["samples"],
        )?;
        let period = clock["period"].as_f64().unwrap();
        let samples = each(work, "samples")
            .map(Value::as_f64)
            .collect::<Option<Vec<_>>>()
            .filter(|s| {
                (1..=100_000).contains(&s.len())
                    && work["kind"] == "instance-samples"
                    && work["signal"] == "stimulus"
                    && experiment["endTime"]
                        .as_f64()
                        .is_some_and(|end| end >= period * (s.len() - 1) as f64)
            })
            .ok_or_else(|| {
                deny(
                    "/experiment/workload",
                    "Expected 1..100000 stimulus samples within the experiment",
                )
            })?;

        // Every non-root node has exactly one input. Walking outward from the
        // stimulus detects both unconnected nodes and disconnected cycles.
        let mut outputs = vec![Vec::new(); plan.instances.len()];
        for edge in &plan.connections {
            if edge.to.instance == edge.owner {
                return Err(deny(
                    "/connections",
                    "Block inputs must be driven by the enclosing graph",
                ));
            }
            outputs[edge.from.instance].push(edge.to.instance);
        }
        let mut queue = VecDeque::from([0]);
        let mut order = Vec::new();
        while let Some(input) = queue.pop_front() {
            outputs[input].sort_unstable();
            for &slot in &outputs[input] {
                let doc = &model["templates"][&plan.instances[slot].source];
                order.push(Operation {
                    slot,
                    input,
                    accumulate: doc["components"][0]["type"] == "Accumulator",
                });
                queue.push_back(slot);
            }
        }
        if order.len() + 1 != plan.instances.len() {
            return Err(deny(
                "/connections",
                "Disconnected or cyclic sampled signal graph",
            ));
        }
        Ok(Self {
            plan,
            period,
            samples,
            order,
        })
    }
}
