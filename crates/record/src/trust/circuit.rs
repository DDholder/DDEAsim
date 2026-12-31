//! 通用 L1 仅允许内置器件、标量参数和经锁定的模型卡。授权独立于数值编译。
use super::{deny, fields, profile, scalar_array};
use anyhow::Result;
use serde_json::Value;

fn array<'a>(doc: &'a Value, key: &str, prefix: &str) -> Result<&'a [Value]> {
    match doc.get(key) {
        None => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        _ => Err(deny(format!("{prefix}/{key}"), "请提供有效的配置数组。")),
    }
}

fn document(doc: &Value, root: bool) -> Result<()> {
    profile::tree_fields(doc, doc["kind"] == "circuit")?;
    if !root && doc["experiment"]["wiringVersion"] == 2 {
        experiment(&doc["experiment"])?;
    }
    if !root
        && ((doc.get("experiment").is_some() && doc["experiment"]["wiringVersion"] != 2)
            || doc.get("templates").is_some())
    {
        return Err(deny("", "子系统不能引入独立实验或另一份模板目录。"));
    }
    if !root && !array(doc, "resources", "")?.is_empty() {
        return Err(deny("/resources", "子系统暂不支持独立加载外部模型卡。"));
    }
    for (i, binding) in array(doc, "netBindings", "")?.iter().enumerate() {
        fields(
            binding,
            &format!("/netBindings/{i}"),
            &["instanceId", "portId", "node"],
            &[],
        )?;
    }
    if doc["kind"] == "control" && !root {
        return super::components(doc, false).map(|_| ());
    }
    if doc["kind"] != "circuit" {
        return Err(deny("/kind", "通用 L1 实验须由电路工程发起。"));
    }
    for (i, part) in array(doc, "components", "")?.iter().enumerate() {
        let path = format!("/components/{i}");
        let allowed: &[&str] = match part["type"].as_str() {
            Some("Ground") => &["id", "type"],
            Some("Ammeter") => &["id", "type", "p", "n"],
            Some("Current") => &[
                "id",
                "type",
                "p",
                "n",
                "value",
                "parameter",
                "signalControl",
            ],
            Some("Voltage") => &[
                "id",
                "type",
                "p",
                "n",
                "value",
                "parameter",
                "modelLevel",
                "internalResistance",
                "pwmDrive",
                "lowVoltage",
                "signalControl",
            ],
            Some("R") => &["id", "type", "p", "n", "value", "parameter", "powerRole"],
            Some("C") => &[
                "id",
                "type",
                "p",
                "n",
                "value",
                "parameter",
                "initialVoltage",
                "modelLevel",
                "esr",
                "esl",
                "leakageResistance",
            ],
            Some("L") => &[
                "id",
                "type",
                "p",
                "n",
                "value",
                "parameter",
                "initialCurrent",
                "modelLevel",
                "dcr",
                "temperatureC",
            ],
            Some("VariableResistor") => &[
                "id",
                "type",
                "p",
                "n",
                "resistanceSource",
                "powerRole",
                "signalControl",
                "value",
            ],
            Some("IGBT") => &[
                "id",
                "type",
                "p",
                "n",
                "model",
                "drive",
                "gate",
                "thresholdVoltage",
                "modelLevel",
                "saturationVoltage",
                "onResistance",
                "temperatureC",
            ],
            Some("Switch") => &[
                "id",
                "type",
                "p",
                "n",
                "model",
                "drive",
                "gate",
                "thresholdVoltage",
                "modelLevel",
                "onResistance",
                "offConductance",
                "temperatureC",
            ],
            Some("Mosfet" | "MOSFET") => &[
                "id",
                "type",
                "p",
                "n",
                "model",
                "drive",
                "gate",
                "thresholdVoltage",
                "modelLevel",
                "onResistance",
                "offConductance",
                "forwardVoltage",
                "bodyResistance",
                "temperatureC",
            ],
            Some("Diode") => &[
                "id",
                "type",
                "p",
                "n",
                "model",
                "modelLevel",
                "onResistance",
                "offConductance",
                "forwardVoltage",
                "temperatureC",
            ],
            Some("StateSpace") => &[
                "id", "type", "p", "n", "controlP", "controlN", "a", "b", "c", "d", "initial",
            ],
            Some("VCCS" | "VCVS" | "CCCS" | "CCVS" | "Mutual") => &[
                "id",
                "type",
                "p",
                "n",
                "value",
                "controlP",
                "controlN",
                "controlBranch",
                "parameter",
            ],
            _ => {
                return Err(deny(
                    format!("{path}/type"),
                    "通用 L1 只能运行内置器件，禁止载入原生代码或未知元件。",
                ));
            }
        };
        if allowed.contains(&"temperatureC") && part.get("temperatureCurve").is_some() {
            fields(part, &path, allowed, &["temperatureCurve"])?;
            let rows = array(part, "temperatureCurve", &path)?;
            if !(2..=64).contains(&rows.len()) {
                return Err(deny(
                    format!("{path}/temperatureCurve"),
                    "温度表须包含 2 至 64 个点。",
                ));
            }
            for (j, row) in rows.iter().enumerate() {
                let at = format!("{path}/temperatureCurve/{j}");
                let Some(entries) = row.as_object() else {
                    return Err(deny(at, "温度表每行必须是数值参数对象。"));
                };
                for (key, value) in entries {
                    if !allowed.contains(&key.as_str())
                        || !matches!(
                            key.as_str(),
                            "temperatureC"
                                | "onResistance"
                                | "saturationVoltage"
                                | "offConductance"
                                | "forwardVoltage"
                                | "bodyResistance"
                                | "dcr"
                        )
                        || !value.is_number()
                    {
                        return Err(deny(at, "温度表仅允许本器件的内置数值参数。"));
                    }
                }
            }
        } else {
            fields(part, &path, allowed, &[])?;
        }
    }
    Ok(())
}

fn signal(source: &Value, path: &str) -> Result<()> {
    let allowed: &[&str] = match source["type"].as_str() {
        Some("Constant") => &["id", "type", "value"],
        Some("Step") => &["id", "type", "stepTime", "initialValue", "finalValue"],
        Some("Ramp") => &["id", "type", "startTime", "initialValue", "slope"],
        Some("SineWave" | "TriangleWave" | "Sawtooth") => {
            &["id", "type", "amplitude", "frequency", "phase", "bias"]
        }
        Some("PulseGenerator") => &[
            "id",
            "type",
            "amplitude",
            "period",
            "pulseWidth",
            "phaseDelay",
        ],
        Some("Clock") => &["id", "type"],
        _ => return Err(deny(format!("{path}/type"), "请选择内置的数值信号源。")),
    };
    fields(source, path, allowed, &[])
}

fn wiring(graph: &Value) -> Result<()> {
    let path = "/experiment/wiring";
    fields(
        graph,
        path,
        &[],
        &["components", "connections", "interfaces"],
    )?;
    for (i, interface) in array(graph, "interfaces", path)?.iter().enumerate() {
        let at = format!("{path}/interfaces/{i}");
        fields(interface, &at, &["instanceId"], &["ports"])?;
        for (j, port) in array(interface, "ports", &at)?.iter().enumerate() {
            let location = format!("{at}/ports/{j}");
            fields(
                port,
                &location,
                &[
                    "portId",
                    "name",
                    "kind",
                    "dtype",
                    "width",
                    "direction",
                    "unit",
                    "clockId",
                ],
                &["directInputs"],
            )?;
            scalar_array(port, "directInputs", &location)?;
        }
    }
    for (i, c) in array(graph, "components", path)?.iter().enumerate() {
        let at = format!("{path}/components/{i}");
        fields(
            c,
            &at,
            &[
                "id",
                "type",
                "unit",
                "outputUnit",
                "samplePhase",
                "samplePeriod",
                "value",
                "sign",
                "initialValue",
                "finalValue",
                "stepTime",
                "slope",
                "startTime",
                "amplitude",
                "frequency",
                "bias",
                "phase",
                "period",
                "pulseWidth",
                "phaseDelay",
                "gateVoltage",
                "lowVoltage",
                "switchFrequency",
                "tickPeriod",
                "deadTime",
                "inverted",
                "inputCount",
                "targetId",
                "gain",
                "outputMode",
                "lowerLimit",
                "upperLimit",
                "min",
                "max",
                "kp",
                "ki",
                "kd",
                "initial",
                "powerRole",
                "controlMode",
                "latency",
                "bits",
                "window",
                "clockId",
                "dutyCycle",
                "delay",
                "width",
                "offset",
                "sampleWindow",
                "conversionTime",
                "executionTime",
                "triggerMode",
                "windowTime",
                "writeDelay",
            ],
            &["signs"],
        )?;
        scalar_array(c, "signs", &at)?;
    }
    for (i, edge) in array(graph, "connections", path)?.iter().enumerate() {
        let at = format!("{path}/connections/{i}");
        fields(edge, &at, &["id", "netName", "label"], &["from", "to"])?;
        for key in ["from", "to"] {
            fields(
                &edge[key],
                &format!("{at}/{key}"),
                &["instanceId", "componentId", "portId"],
                &[],
            )?;
        }
    }
    Ok(())
}

fn experiment(exp: &Value) -> Result<()> {
    fields(
        exp,
        "/experiment",
        &[
            "seed",
            "toolchain",
            "endTime",
            "samplePeriod",
            "maxStep",
            "initialization",
            "cacheCapacity",
            "powerAnalysis",
            "wiringVersion",
            "switchFrequency",
            "gateVoltage",
            "fixedDuty",
        ],
        &[
            "workload",
            "wiring",
            "signalBindings",
            "drives",
            "faults",
            "observations",
            "measurementPlan",
            "feedback",
            "step",
            "sources",
            "signals",
            "dutySource",
            "controls",
            "coupling",
        ],
    )?;
    if let Some(graph) = exp.get("wiring") {
        if exp["wiringVersion"] != 2 {
            return Err(deny(
                "/experiment/wiringVersion",
                "请使用新版电气接线工程。",
            ));
        }
        wiring(graph)?;
    }
    let work = &exp["workload"];
    for (i, b) in array(exp, "signalBindings", "/experiment")?
        .iter()
        .enumerate()
    {
        fields(
            b,
            &format!("/experiment/signalBindings/{i}"),
            &["instanceId", "portId", "source", "unit"],
            &[],
        )?;
    }
    fields(work, "/experiment/workload", &["kind", "mode"], &[])?;
    if let Some(mode) = work.get("mode")
        && mode != "pi"
        && mode != "unified"
    {
        return Err(deny(
            "/experiment/workload/mode",
            "通用 L1 不允许原生代码或硬件执行模式。",
        ));
    }
    if let Some(feedback) = exp.get("feedback") {
        fields(feedback, "/experiment/feedback", &["p", "n"], &[])?;
    }
    if let Some(plan) = exp.get("measurementPlan") {
        let path = "/experiment/measurementPlan";
        fields(
            plan,
            path,
            &["version", "analysis"],
            &["channels", "groups"],
        )?;
        for (i, group) in array(plan, "groups", path)?.iter().enumerate() {
            fields(
                group,
                &format!("{path}/groups/{i}"),
                &["id", "input", "load", "loss"],
                &[],
            )?;
        }
        if array(plan, "channels", path)?
            .iter()
            .any(|v| !v.is_string())
        {
            return Err(deny(path, "测量通道必须使用字符串标识。"));
        }
    }
    if let Some(obs) = exp.get("observations") {
        fields(obs, "/experiment/observations", &["version"], &["pairs"])?;
        for (i, pair) in array(obs, "pairs", "/experiment/observations")?
            .iter()
            .enumerate()
        {
            fields(
                pair,
                &format!("/experiment/observations/pairs/{i}"),
                &["p", "n"],
                &[],
            )?;
        }
    }
    if let Some(step) = exp.get("step") {
        fields(
            step,
            "/experiment/step",
            &["time", "component", "value"],
            &[],
        )?;
    }
    if let Some(source) = exp.get("dutySource") {
        signal(source, "/experiment/dutySource")?;
    }
    for (i, source) in array(exp, "signals", "/experiment")?.iter().enumerate() {
        signal(source, &format!("/experiment/signals/{i}"))?;
    }
    for (i, source) in array(exp, "sources", "/experiment")?.iter().enumerate() {
        fields(
            source,
            &format!("/experiment/sources/{i}"),
            &["time", "component", "value"],
            &[],
        )?;
    }
    for (i, fault) in array(exp, "faults", "/experiment")?.iter().enumerate() {
        fields(
            fault,
            &format!("/experiment/faults/{i}"),
            &["time", "drive", "active"],
            &[],
        )?;
    }
    for (i, drive) in array(exp, "drives", "/experiment")?.iter().enumerate() {
        fields(
            drive,
            &format!("/experiment/drives/{i}"),
            &[
                "id",
                "frequency",
                "duty",
                "control",
                "phase",
                "deadTime",
                "inverted",
                "tickPeriod",
                "enable",
            ],
            &["dutySource"],
        )?;
        if let Some(source) = drive.get("dutySource") {
            signal(source, &format!("/experiment/drives/{i}/dutySource"))?;
        }
    }
    for (i, block) in array(exp, "controls", "/experiment")?.iter().enumerate() {
        let path = format!("/experiment/controls/{i}");
        if !matches!(
            block["type"].as_str(),
            Some(
                "Gain"
                    | "Sum"
                    | "Comparator"
                    | "Source"
                    | "Product"
                    | "Integrator"
                    | "ADC"
                    | "ISR"
                    | "Constant"
                    | "Limit"
                    | "UnitDelay"
                    | "PI"
                    | "PID"
                    | "ZOH"
                    | "StateSpace"
            )
        ) {
            return Err(deny(
                format!("{path}/type"),
                "请选择通用 L1 支持的内置控制块。",
            ));
        }
        fields(
            block,
            &path,
            &[
                "id", "type", "period", "phase", "gain", "value", "min", "max", "initial", "kp",
                "ki", "kd", "bias", "a", "b", "c", "d", "unit", "window", "latency", "bits",
            ],
            &["inputs", "weights", "source"],
        )?;
        scalar_array(block, "inputs", &path)?;
        scalar_array(block, "weights", &path)?;
        if let Some(source) = block.get("source") {
            signal(source, &format!("{path}/source"))?;
        }
    }
    Ok(())
}

pub(super) fn authorize(snapshot: &Value) -> Result<()> {
    ddea_project::validate_snapshot(snapshot)?;
    let model = &snapshot["model"];
    document(model, true)?;
    experiment(&model["experiment"])?;
    let joint = model["experiment"]["workload"]["mode"] == "unified";
    if joint || model["experiment"].get("coupling").is_some() {
        // 联合绑定与有效参数须在冻结工程内重新核验，不能信任客户端给出的通道或计划。
        ddea_project::circuit_plan(snapshot)?;
    }
    if let Some(templates) = model["templates"].as_object() {
        for (source, child) in templates {
            if joint && child["kind"] == "control" {
                super::control::document(child, true)
            } else {
                document(child, false)
            }
            .map_err(|e| profile::in_template(e, source))?;
        }
    }
    let parts = array(model, "components", "")?;
    for (i, card) in array(model, "resources", "")?.iter().enumerate() {
        fields(
            card,
            &format!("/resources/{i}"),
            &["relativePath", "restricted", "sha256"],
            &[],
        )?;
    }
    for (i, card) in array(snapshot, "resources", "")?.iter().enumerate() {
        if card["restricted"] != false
            || !card["relativePath"]
                .as_str()
                .is_some_and(|path| path.ends_with(".json"))
            || !parts
                .iter()
                .any(|part| part["model"] == card["relativePath"])
        {
            return Err(deny(
                format!("/resources/{i}"),
                "只允许内置器件已引用且未受限的 JSON 模型卡。",
            ));
        }
    }
    Ok(())
}
