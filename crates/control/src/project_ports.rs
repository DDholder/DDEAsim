use crate::{CBlockPorts, FieldType, PortSpec, Result};
use ddea_project::{Project, validate_project};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectPorts {
    pub clock_id: String,
    pub period_seconds: f64,
    pub ports: CBlockPorts,
}

/// Map validated P1 ports in declaration order, excluding trigger-only ports.
pub fn project_ports(
    project: &Project,
    mut boolean_ports: BTreeSet<String>,
) -> Result<ProjectPorts> {
    validate_project(project).map_err(|e| e.to_string())?;
    let doc = &project.document;
    if doc["kind"] != "control" {
        return Err("expected a control project".into());
    }
    let mut clock_id = None;
    let mut ports = CBlockPorts::default();
    for port in doc["ports"].as_array().ok_or("missing control ports")? {
        let id = port["portId"].as_str().ok_or("missing port ID")?;
        if port["kind"] == "trigger" {
            continue;
        }
        if port["kind"] != "signal" {
            return Err(format!("not a signal: {id}"));
        }
        let clock = port["clockId"].as_str().ok_or("missing clock ID")?;
        if clock == "continuous" || clock_id.is_some_and(|c| c != clock) {
            return Err(format!("expected one discrete signal clock: {id}"));
        }
        clock_id = Some(clock);
        let ty = match (port["dtype"].as_str(), boolean_ports.remove(id)) {
            (Some("uint8_t"), true) => FieldType::Boolean,
            (_, true) => return Err(format!("boolean signal must use uint8_t: {id}")),
            (Some("uint8_t"), _) => FieldType::U8,
            (Some("int32_t"), _) => FieldType::I32,
            (Some("float"), _) => FieldType::F32,
            (Some("double"), _) => FieldType::F64,
            _ => return Err(format!("unsupported signal type: {id}")),
        };
        let width = port["width"]
            .as_u64()
            .and_then(|w| usize::try_from(w).ok())
            .ok_or_else(|| format!("signal width out of range: {id}"))?;
        let fields = if port["direction"] == "input" {
            &mut ports.inputs
        } else {
            &mut ports.outputs
        };
        fields.push(PortSpec::new(id, ty, width));
    }
    if let Some(id) = boolean_ports.first() {
        return Err(format!("unknown boolean signal: {id}"));
    }
    let clock_id = clock_id.ok_or("no discrete signals")?;
    let period_seconds = doc["clocks"]
        .as_array()
        .and_then(|clocks| clocks.iter().find(|c| c["clockId"] == clock_id))
        .and_then(|c| c["period"].as_f64())
        .ok_or_else(|| format!("unknown signal clock: {clock_id}"))?;
    Ok(ProjectPorts {
        clock_id: clock_id.into(),
        period_seconds,
        ports,
    })
}
