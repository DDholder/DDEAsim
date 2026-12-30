//! 独立控制执行只接受显式列出的内置字段。静态检查能展示的图不一定获准执行。
use super::{deny, fields};
use anyhow::Result;
use ddea_project::{control_inspection, control_plan};
use serde_json::Value;

fn array<'a>(v: &'a Value, key: &str, path: &str) -> Result<&'a [Value]> {
    match v.get(key) {
        None => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        _ => Err(deny(format!("{path}/{key}"), "请使用数组声明。")),
    }
}

fn ports(v: &Value, path: &str) -> Result<()> {
    for (i, port) in array(v, "ports", path)?.iter().enumerate() {
        let at = format!("{path}/ports/{i}");
        fields(
            port,
            &at,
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
            if path.is_empty() {
                &["directInputs"]
            } else {
                &[]
            },
        )?;
        if !array(port, "directInputs", &at)?
            .iter()
            .all(Value::is_string)
        {
            return Err(deny(at, "端口依赖只能包含输入端口标识。"));
        }
    }
    Ok(())
}

fn block(v: &Value, i: usize, inspect_interrupt: bool) -> Result<()> {
    let at = format!("/components/{i}");
    let allowed: &[&str] = match v["type"].as_str() {
        Some("ISR" | "ClockSource") if inspect_interrupt => &[],
        Some("Constant") => &["value"],
        Some("Step") => &["stepTime", "initialValue", "finalValue"],
        Some("Ramp") => &["startTime", "initialValue", "slope"],
        Some("SineWave" | "TriangleWave" | "Sawtooth") => {
            &["amplitude", "frequency", "phase", "bias"]
        }
        Some("PulseGenerator") => &["amplitude", "period", "pulseWidth", "phaseDelay"],
        Some("Scope") => &["inputCount"],
        Some("Clock" | "TransferFn" | "TransferFunction") => &[],
        Some("StateSpace") => &["d"],
        Some("BuckAveragePlant") => &["vin", "l", "c", "rLoad", "switchingHz", "duty"],
        Some("Gain") => &["gain", "bias"],
        Some("Sum") => &["bias"],
        Some("Limit" | "Saturation") => &["lowerLimit", "upperLimit", "min", "max"],
        Some("UnitDelay" | "ZOH" | "Hold") => &["initialValue"],
        Some("PI") => &[
            "kp",
            "ki",
            "bias",
            "min",
            "max",
            "initialIntegral",
            "lowerLimit",
            "upperLimit",
        ],
        Some("PID") => &[
            "kp",
            "ki",
            "kd",
            "bias",
            "min",
            "max",
            "initialIntegral",
            "lowerLimit",
            "upperLimit",
            "filterRadS",
            "nFilter",
            "initialFilter",
        ],
        _ => {
            return Err(deny(
                format!("{at}/type"),
                "该控制块不属于已开放的独立内置类型。",
            ));
        }
    };
    let mut names = vec![
        "id",
        "type",
        "clockId",
        "unit",
        "dtype",
        "width",
        "name",
        "label",
        "displayName",
    ];
    if !matches!(v["type"].as_str(), Some("Scope" | "BuckAveragePlant")) {
        names.push("initial");
    }
    names.extend_from_slice(allowed);
    // 嵌套参数的类型、长度、离散化方法及工作点由下方的 control_plan 统一复核。
    let children: &[&str] = match v["type"].as_str() {
        Some("Sum") => &["ports", "weights", "signs"],
        Some("PI" | "PID") => {
            names.push("realization");
            &["ports", "method"]
        }
        Some("TransferFn" | "TransferFunction") => {
            names.push("domain");
            &[
                "ports",
                "method",
                "initialState",
                "num",
                "den",
                "numerator",
                "denominator",
            ]
        }
        Some("StateSpace") => {
            names.push("domain");
            &["ports", "method", "initialState", "a", "b", "c"]
        }
        Some("BuckAveragePlant") => {
            names.push("domain");
            &["ports", "method"]
        }
        _ => &["ports"],
    };
    fields(v, &at, &names, children)?;
    for key in allowed.iter().chain(["initial"].iter()) {
        if v.get(*key).is_some_and(|n| !n.is_number()) {
            return Err(deny(format!("{at}/{key}"), "控制参数必须为有限标量。"));
        }
    }
    if let Some(weights) = v.get("weights") {
        let Some(map) = weights.as_object() else {
            return Err(deny(format!("{at}/weights"), "求和端口权重必须为对象。"));
        };
        for (key, value) in map {
            let valid_port = key
                .strip_prefix("in")
                .filter(|s| !s.starts_with('0'))
                .and_then(|s| s.parse::<usize>().ok())
                .is_some_and(|n| (1..=256).contains(&n));
            if !valid_port {
                return Err(deny(
                    format!("{at}/weights/{key}"),
                    "求和权重端口须为 in1 至 in256。",
                ));
            }
            if !value.is_number() {
                return Err(deny(format!("{at}/weights"), "求和端口权重必须为数值。"));
            }
        }
    }
    let signs = array(v, "signs", &at)?;
    if signs.len() > 256 || !signs.iter().all(Value::is_number) {
        return Err(deny(
            format!("{at}/signs"),
            "求和权重须为不超过 256 项的数值数组。",
        ));
    }
    ports(v, &at)
}

fn experiment(v: &Value) -> Result<()> {
    fields(
        v,
        "/experiment",
        &["endTime", "samplePeriod"],
        &["workload", "inputs", "inputSequence", "interruptTicks"],
    )?;
    fields(&v["workload"], "/experiment/workload", &["kind"], &[])?;
    let inputs = v
        .get("inputs")
        .map(|x| {
            x.as_object()
                .ok_or_else(|| deny("/experiment/inputs", "请按输入端口标识声明初值。"))
        })
        .transpose()?;
    if let Some(inputs) = inputs {
        for policy in inputs.values() {
            fields(policy, "/experiment/inputs", &["initial"], &[])?;
            if !policy["initial"].is_number() {
                return Err(deny("/experiment/inputs", "独立控制只接受标量输入初值。"));
            }
        }
    }
    let rows = array(v, "inputSequence", "/experiment")?;
    if rows.len() > 100_000 {
        return Err(deny(
            "/experiment/inputSequence",
            "输入序列不得超过 100000 行。",
        ));
    }
    for (i, row) in rows.iter().enumerate() {
        let at = format!("/experiment/inputSequence/{i}");
        fields(row, &at, &["time"], &["values"])?;
        if !row["time"].is_number()
            || !row["values"].as_object().is_some_and(|values| {
                !values.is_empty()
                    && values
                        .iter()
                        .all(|(k, v)| v.is_number() && inputs.is_some_and(|m| m.contains_key(k)))
            })
        {
            // 字段白名单通过后，端口和数值错误与独立执行器使用同一诊断。
            return Err(ddea_project::Diagnostics::one(
                "control.input",
                &at,
                "输入序列只接受数值时间和已声明输入的标量值。",
            )
            .into());
        }
    }
    Ok(())
}

pub(crate) fn document(model: &Value, template: bool) -> Result<()> {
    check_document(model, template, false)
}

fn check_document(model: &Value, template: bool, inspect_interrupt: bool) -> Result<()> {
    if model["kind"] != "control"
        || model["schemaVersion"] != "1.0"
        || model["interfaceVersion"] != "1.0"
        || (template && model.get("experiment").is_some())
    {
        return Err(deny("", "控制工程需要 1.0 版接口，控制模板不得包含实验。"));
    }
    fields(
        model,
        "",
        &["schemaVersion", "interfaceVersion", "projectId", "kind"],
        &[
            "clocks",
            "ports",
            "components",
            "parameters",
            "controlLinks",
            "experiment",
            "instances",
            "connections",
            "resources",
            "probes",
            "pathOverrides",
        ],
    )?;
    for key in [
        "instances",
        "connections",
        "resources",
        "probes",
        "pathOverrides",
    ] {
        if !array(model, key, "")?.is_empty() {
            return Err(deny(
                format!("/{key}"),
                "独立控制不能引用其他实例、资源或额外探针。",
            ));
        }
    }
    let clocks = array(model, "clocks", "")?;
    let blocks = array(model, "components", "")?;
    if clocks.len() > 256 || blocks.len() > 1024 {
        return Err(deny("", "独立控制最多支持 256 个时钟、1024 个控制块。"));
    }
    for (i, clock) in clocks.iter().enumerate() {
        fields(
            clock,
            &format!("/clocks/{i}"),
            &["clockId", "period", "phase", "priority", "microstep"],
            &[],
        )?;
    }
    for (i, param) in array(model, "parameters", "")?.iter().enumerate() {
        fields(
            param,
            &format!("/parameters/{i}"),
            &[
                "parameterId",
                "default",
                "min",
                "max",
                "unit",
                "visible",
                "structural",
            ],
            &[],
        )?;
    }
    ports(model, "")?;
    for (i, item) in blocks.iter().enumerate() {
        block(item, i, inspect_interrupt)?;
    }
    for (i, link) in array(model, "controlLinks", "")?.iter().enumerate() {
        let at = format!("/controlLinks/{i}");
        fields(link, &at, &["id"], &["from", "to", "transfer"])?;
        for key in ["from", "to"] {
            fields(
                &link[key],
                &format!("{at}/{key}"),
                &["componentId", "portId"],
                &[],
            )?;
        }
        if let Some(rule) = link.get("transfer") {
            fields(
                rule,
                &format!("{at}/transfer"),
                &["kind", "phase", "filter"],
                &[],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn plan(snapshot: &Value) -> Result<Value> {
    checked_plan(snapshot, false)
}

/// 仅用于给已经拒绝的 ISR 图补充路径，不用于授权或创建运行记录。
pub(crate) fn interrupt_diagnostic(snapshot: &Value) -> Option<Value> {
    let blocks = snapshot["model"]["components"].as_array()?;
    if !blocks.iter().any(|b| b["type"] == "ISR") {
        return None;
    }
    checked_plan(snapshot, true).ok()
}

fn checked_plan(snapshot: &Value, inspect_interrupt: bool) -> Result<Value> {
    let model = &snapshot["model"];
    if !control_inspection::is_unified(model)
        || !snapshot["resources"].as_array().is_some_and(Vec::is_empty)
    {
        return Err(deny("", "独立控制只接受无外部资源的单控制工程。"));
    }
    check_document(model, false, inspect_interrupt)?;
    experiment(&model["experiment"])?;
    // control_plan 从冻结内容重验快照摘要、接口、端口和连接，不读取源文件。
    let plan = control_plan(snapshot)?;
    if plan["version"] != "ddea.control-plan/1"
        || plan["capabilityVersion"] != "ddea.control-capabilities/1"
        || plan["mode"] != "unified"
        || plan["requiresTrust"] != false
        || plan.get("electricalDigest").is_some()
    {
        return Err(deny(
            "",
            "控制计划版本不受支持，或计划包含需另行授权的内容。",
        ));
    }
    for port in plan["ports"].as_array().unwrap().iter().chain(
        plan["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|b| b["ports"].as_array().unwrap()),
    ) {
        if port["width"] != 1
            || port["dtype"] != "double"
            || !(port["kind"] == "signal" || inspect_interrupt && port["kind"] == "trigger")
        {
            return Err(deny("/ports", "独立控制只接受双精度标量信号。"));
        }
    }
    Ok(plan)
}
