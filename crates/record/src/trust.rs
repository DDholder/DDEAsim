//! Shared execution profile: replay and live dispatch must authorize the
//! same built-in inputs. Snapshot schema, resources and digest are checked by
//! ddea_project before this narrower execution allowlist is applied.
mod circuit;
pub(crate) mod control;
pub(crate) mod profile;
use anyhow::Result;
use ddea_project::Diagnostics;
use serde_json::Value;

fn deny(pointer: impl Into<String>, message: &str) -> anyhow::Error {
    Diagnostics::one("trust.denied", pointer, message).into()
}

fn scalar(value: &Value) -> bool {
    !value.is_object() && !value.is_array()
}

fn fields(object: &Value, path: &str, scalars: &[&str], children: &[&str]) -> Result<()> {
    let entries = object
        .as_object()
        .ok_or_else(|| deny(path, "请使用内置执行器支持的数据对象。"))?;
    for (key, value) in entries {
        if children.contains(&key.as_str()) || (scalar(value) && scalars.contains(&key.as_str())) {
            continue;
        }
        let escaped = key.replace('~', "~0").replace('/', "~1");
        return Err(deny(
            format!("{path}/{escaped}"),
            "该字段不属于内置执行器支持的配置，请移除或更换运行目标。",
        ));
    }
    Ok(())
}

fn scalar_array(object: &Value, key: &str, path: &str) -> Result<()> {
    if let Some(v) = object.get(key)
        && !v.as_array().is_some_and(|a| a.iter().all(scalar))
    {
        return Err(deny(format!("{path}/{key}"), "请使用一维标量数组。"));
    }
    Ok(())
}

fn components(model: &Value, circuit: bool) -> Result<&[Value]> {
    let components = model["components"]
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| deny("/components", "Missing built-in components"))?;
    for (i, item) in components.iter().enumerate() {
        let path = format!("/components/{i}");
        let allowed: &[&str] = match (circuit, item["type"].as_str()) {
            (false, Some("PI")) => &[
                "id",
                "type",
                "target",
                "kp",
                "ki",
                "bias",
                "initialIntegral",
                "min",
                "max",
            ],
            (true, Some("Voltage" | "R")) => &["id", "type", "p", "n", "value"],
            (true, Some("VariableResistor")) if model.get("templates").is_some() => {
                &["id", "type", "p", "n", "resistanceSource"]
            }
            (true, Some("L")) => &["id", "type", "p", "n", "value", "initialCurrent"],
            (true, Some("C")) => &["id", "type", "p", "n", "value", "initialVoltage"],
            (true, Some("Switch" | "IGBT"))
                if model["experiment"]["workload"]["kind"] == "buck-g1" =>
            {
                &["id", "type", "p", "n", "model", "drive", "thresholdVoltage"]
            }
            (true, Some("Switch")) => &["id", "type", "p", "n", "model", "drive"],
            (true, Some("Diode")) => &["id", "type", "p", "n", "model"],
            (_, None) => {
                return Err(deny(
                    format!("{path}/type"),
                    "Missing built-in component type",
                ));
            }
            _ => {
                return Err(deny(
                    format!("{path}/type"),
                    "仅允许执行内置元件，请检查元件类型。",
                ));
            }
        };
        fields(item, &path, allowed, &[])?;
    }
    Ok(components)
}

fn experiment(model: &Value) -> Result<()> {
    let experiment = &model["experiment"];
    // 含模板的工程仅由已编译并完整校验接线的耦合 Buck 路径调用。
    let scalars: &[&str] = if model.get("templates").is_some() {
        &[
            "seed",
            "toolchain",
            "endTime",
            "switchFrequency",
            "gateVoltage",
            "fixedDuty",
        ]
    } else if experiment["workload"]["kind"] == "buck-g1" {
        &[
            "seed",
            "toolchain",
            "endTime",
            "switchFrequency",
            "gateVoltage",
        ]
    } else {
        &["seed", "toolchain", "endTime", "switchFrequency"]
    };
    // 仅允许耦合 Buck 的显式负载源与 PWM 源；编译时已按类型拒绝多余字段和悬空引用。
    let children: &[&str] = if model.get("templates").is_some() {
        &["step", "workload", "signals", "dutySource"]
    } else {
        &["step", "workload"]
    };
    fields(experiment, "/experiment", scalars, children)?;
    if let Some(step) = experiment.get("step") {
        fields(
            step,
            "/experiment/step",
            &["time", "component", "value"],
            &[],
        )?;
    }
    let Some(work) = experiment.get("workload") else {
        return Ok(());
    };
    if work["kind"] == "buck-g1" {
        if model["kind"] != "circuit" {
            return Err(deny(
                "/experiment/workload/kind",
                "Buck requires a circuit project",
            ));
        }
        fields(work, "/experiment/workload", &["kind", "mode"], &[])?;
        match work["mode"].as_str() {
            Some("open" | "pi" | "hardware" | "native" | "native-hardware") => Ok(()),
            Some(_) => Err(deny(
                "/experiment/workload/mode",
                "Unknown built-in Buck mode",
            )),
            None => Err(deny(
                "/experiment/workload/mode",
                "Expected a built-in Buck mode",
            )),
        }
    } else {
        fields(
            work,
            "/experiment/workload",
            &["kind", "signal"],
            &["samples"],
        )?;
        scalar_array(work, "samples", "/experiment/workload")
    }
}

/// Authorize an already prepared and verified P1 snapshot for built-in
/// execution only. Native modes identify bundled firmware, never a file path.
pub fn authorize_builtin(snapshot: &Value) -> Result<()> {
    let model = &snapshot["model"];
    if ddea_project::control_inspection::is_unified(model) {
        return crate::control::worker(snapshot).map(|_| ());
    }
    if crate::is_circuit_l1(snapshot) {
        return circuit::authorize(snapshot);
    }
    if model.get("templates").is_some() && model["experiment"]["workload"]["kind"] == "buck-g1" {
        return profile::authorize_coupled_buck(snapshot).map(|_| ());
    }
    if model.get("templates").is_some()
        || model["experiment"]["workload"]["kind"] == "instance-samples"
    {
        return profile::InstanceSamples::compile(snapshot).map(|_| ());
    }
    if model.get("buildCommand").is_some() {
        return Err(deny(
            "/buildCommand",
            "Project-provided build commands are forbidden",
        ));
    }
    let invalid = || deny("", "Expected a verified built-in project");
    let resources = snapshot["resources"].as_array().ok_or_else(invalid)?;
    if snapshot["digest"].as_str().is_none_or(|s| s.len() != 64)
        || !matches!(model["kind"].as_str(), Some("circuit" | "control"))
    {
        return Err(invalid());
    }
    fields(
        model,
        "",
        &["schemaVersion", "interfaceVersion", "projectId", "kind"],
        &[
            "components",
            "ports",
            "clocks",
            "instances",
            "connections",
            "resources",
            "experiment",
        ],
    )?;
    for key in ["instances", "connections"] {
        if model
            .get(key)
            .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
        {
            return Err(deny(
                format!("/{key}"),
                "Only standalone built-in workloads are supported",
            ));
        }
    }
    let circuit = model["kind"] == "circuit";
    let components = components(model, circuit)?;
    if (model.get("resources").is_some() || !resources.is_empty())
        && model["resources"].as_array().map(Vec::len) != Some(resources.len())
    {
        return Err(deny("/resources", "Unverified model resources"));
    }
    for (i, resource) in resources.iter().enumerate() {
        let path = format!("/resources/{i}");
        let (Some(name), Some(restricted)) = (
            resource["relativePath"].as_str(),
            resource.get("restricted"),
        ) else {
            return Err(deny(path, "Invalid model resource"));
        };
        if !name.ends_with(".json")
            || restricted != false
            || !components.iter().any(|c| c["model"] == name)
        {
            return Err(deny(
                path,
                "Only referenced unrestricted JSON models are permitted",
            ));
        }
    }
    interfaces(model)?;
    if model.get("experiment").is_some() {
        experiment(model)?;
    }
    if model["experiment"]["workload"]["kind"] == "buck-g1" {
        ddea_project::BuckPlant::from_model(model)?;
    }
    Ok(())
}

fn interfaces(model: &Value) -> Result<()> {
    if let Some(clocks) = model.get("clocks") {
        let clocks = clocks
            .as_array()
            .ok_or_else(|| deny("/clocks", "Expected clocks array"))?;
        for (i, clock) in clocks.iter().enumerate() {
            fields(clock, &format!("/clocks/{i}"), &["clockId", "period"], &[])?;
        }
    }
    if let Some(ports) = model.get("ports") {
        let ports = ports
            .as_array()
            .ok_or_else(|| deny("/ports", "Expected ports array"))?;
        for (i, port) in ports.iter().enumerate() {
            let path = format!("/ports/{i}");
            fields(
                port,
                &path,
                &[
                    "portId",
                    "name",
                    "direction",
                    "kind",
                    "dtype",
                    "width",
                    "unit",
                    "clockId",
                ],
                &["directInputs"],
            )?;
            scalar_array(port, "directInputs", &path)?;
        }
    }
    Ok(())
}
