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
    if !root && (doc.get("experiment").is_some() || doc.get("templates").is_some()) {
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
            Some("Current") => &["id", "type", "p", "n", "value", "parameter"],
            Some("Voltage") => &[
                "id",
                "type",
                "p",
                "n",
                "value",
                "parameter",
                "modelLevel",
                "internalResistance",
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
            ],
            Some("VariableResistor") => &["id", "type", "p", "n", "resistanceSource", "powerRole"],
            Some("IGBT") => &[
                "id",
                "type",
                "p",
                "n",
                "model",
                "drive",
                "thresholdVoltage",
                "modelLevel",
                "saturationVoltage",
                "onResistance",
            ],
            Some("Switch" | "Mosfet" | "MOSFET") => {
                &["id", "type", "p", "n", "model", "drive", "thresholdVoltage"]
            }
            Some("Diode") => &["id", "type", "p", "n", "model"],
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
        fields(part, &path, allowed, &[])?;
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
            "switchFrequency",
            "gateVoltage",
            "fixedDuty",
        ],
        &[
            "workload",
            "drives",
            "faults",
            "observations",
            "feedback",
            "step",
            "sources",
            "signals",
            "dutySource",
            "controls",
            "coupling",
        ],
    )?;
    let work = &exp["workload"];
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
                "ki", "kd", "bias", "a", "b", "c", "d",
            ],
            &["inputs"],
        )?;
        scalar_array(block, "inputs", &path)?;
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
