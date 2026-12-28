//! 只读控制预检。工程、草稿和历史记录共用同一组诊断和结构计划。
use crate::{
    Diagnostic, Diagnostics, Project, Snapshot, control_capabilities, control_plan, prepare_input,
    resolve_experiment_root, validate_snapshot,
};
use anyhow::Result;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub path: Vec<String>,
    pub source: String,
    pub port_id: Option<String>,
}

impl Diagnostics {
    pub fn at_control(mut self, path: &[String], source: &str, port_id: Option<&str>) -> Self {
        for item in &mut self.0 {
            item.origin = Some(Box::new(Origin {
                path: path.to_vec(),
                source: source.into(),
                port_id: port_id.map(str::to_owned),
            }));
        }
        self
    }
}

pub fn is_unified(model: &Value) -> bool {
    model["experiment"]["workload"]["kind"] == "control-unified"
}

pub fn relevant(model: &Value) -> bool {
    is_unified(model)
        || model["kind"] == "control"
        || model.get("experimentRoot").is_some()
        || model["experiment"]["controls"].is_array()
        || model["instances"].as_array().is_some_and(|v| !v.is_empty())
}

fn hint(code: &str) -> (&'static str, &'static str) {
    match code {
        "reference.cycle" => (
            "工程引用形成递归。",
            "请移除指向祖先工程的引用，检查工程 ID 和相对路径。",
        ),
        "reference.target" | "reference.version" => (
            "引用的工程身份或接口不一致。",
            "请重新绑定目标工程并核对接口版本。",
        ),
        "reference.read" | "reference.path" | "reference.missing" => {
            ("无法读取引用工程。", "请检查父实例的相对路径及工程文件。")
        }
        "connection.port" | "control.port" => (
            "端口不存在或定义无效。",
            "请检查端口 ID 及引用工程的接口，重新连接断开的端口。",
        ),
        "connection.instance" => ("连线引用的实例不存在。", "请重新选择目标实例。"),
        "connection.kind" | "connection.dtype" => (
            "端口类型不匹配。",
            "请检查信号类型，电气端子需要显式传感器或受控源。",
        ),
        "connection.direction" => ("端口方向错误。", "请从输出接至输入，核对模板边界的方向。"),
        "connection.width" | "port.width" => ("信号宽度不一致。", "请统一向量维度或显式选择通道。"),
        "connection.unit" | "port.unit" => ("信号单位不一致。", "请核对单位，必要时增加显式换算。"),
        "connection.drivers" => ("输入有多个写入者。", "请保留一个驱动或改用求和块。"),
        "connection.clock" | "control.transfer" => {
            ("跨时钟传输无效。", "请指定保持或抽取策略并核对传输相位。")
        }
        "control.unsupported" => (
            "该控制块尚未支持。",
            "可保留原块供检查，运行前请选用能力目录中的受支持类型。",
        ),
        "control.clock" | "port.clock" | "clock.period" => {
            ("任务时钟无效。", "请指定有效时钟、周期和相位。")
        }
        "control.input" => (
            "缺少控制输入。",
            "请完成输入接线或为外部端口声明激励与初值。",
        ),
        "control.plan_mismatch" => (
            "控制计划与冻结快照不一致。",
            "请核对版本和输入，重新生成计划。",
        ),
        "control.unavailable" => ("当前实验尚未开放执行。", "请检查能力目录和实验版本。"),
        "control.loop_singular" | "control.loop_nonlinear" | "control.loop_isr" => (
            "控制环无法直接求解。",
            "请核对环路接线和参数，必要时显式增加单位延时。",
        ),
        "trust.denied" => (
            "该工程不能使用内置执行器。",
            "请检查原生模块及外部依赖的授权要求。",
        ),
        _ => (
            "控制工程检查失败。",
            "请按来源位置检查工程、端口和参数声明。",
        ),
    }
}

fn diagnostic(d: &Diagnostic, source: &str, model: &Value) -> Value {
    let (description, suggestion) = hint(&d.code);
    let origin = d.origin.as_deref();
    let path = origin.map_or(&[][..], |o| &o.path);
    let template = origin.map(|o| o.source.as_str()).filter(|s| !s.is_empty());
    let doc = template.map_or(model, |s| &model["templates"][s]);
    let pointer = d
        .pointer
        .strip_prefix("/model/")
        .map_or(d.pointer.as_str(), |_| &d.pointer[6..]);
    let mut location = pointer;
    let mut component = None;
    let mut instance = None;
    let mut port = origin.and_then(|o| o.port_id.as_deref());
    while !location.is_empty() {
        if let Some(value) = doc.pointer(location) {
            port = port.or_else(|| value["portId"].as_str());
            component = component
                .or_else(|| value["componentId"].as_str())
                .or_else(|| value["id"].as_str());
            instance = instance.or_else(|| value["instanceId"].as_str());
        }
        location = location.rsplit_once('/').map_or("", |(parent, _)| parent);
    }
    let mut path = path.to_vec();
    if let Some(id) = instance
        .filter(|id| *id != "self" && (pointer.starts_with("/connections/") || path.is_empty()))
    {
        path.push(id.to_owned());
    }
    let message = if d.code.starts_with("control.")
        && d.message
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    {
        &d.message
    } else {
        description
    };
    let mut row = json!({"severity":"error","code":d.code,"pointer":d.pointer,
        "message":message,"suggestion":suggestion,"source":template.unwrap_or(source),
        "path":path,"instancePath":path.join("/")});
    if let Some(port) = port {
        row["portId"] = port.into();
    }
    if let Some(component) = component {
        row["componentId"] = component.into();
    }
    row
}

pub fn failure(error: &anyhow::Error, source: &str, model: &Value, mode: &str) -> Value {
    let fallback = Diagnostics::one("control.invalid", "", "无法读取控制工程或冻结输入。");
    let items = error.downcast_ref::<Diagnostics>().unwrap_or(&fallback);
    let diagnostics: Vec<_> = items
        .0
        .iter()
        .map(|d| diagnostic(d, source, model))
        .collect();
    json!({"ok":false,"mode":mode,"source":source,"diagnostics":diagnostics,
        "requiresTrust":declares_native(model),"migration":{"readOnly":true,"changes":[]}})
}

fn declares_native(model: &Value) -> bool {
    std::iter::once(model)
        .chain(
            model["templates"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values()),
        )
        .any(|doc| {
            doc.get("module").is_some()
                || doc["components"]
                    .as_array()
                    .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "CBlock"))
        })
}

fn changes(model: &Value) -> Vec<String> {
    let mut changes = Vec::new();
    let experiment = &model["experiment"];
    if is_unified(model) {
        return changes;
    }
    for b in experiment["controls"].as_array().into_iter().flatten() {
        let id = b["id"].as_str().unwrap_or("未命名");
        if b.get("period").is_none()
            && let Some(t) = experiment["samplePeriod"].as_f64()
        {
            changes.push(format!(
                "块 {id} 的隐式周期取自原记录间隔，迁移时应显式保留 {t} s。"
            ));
        }
        if b["type"] == "PI" || b["type"] == "PID" {
            changes.push(format!(
                "块 {id} 的积分限幅语义将变化，需复核饱和与反向退出时的状态。"
            ));
        }
    }
    if experiment["workload"]["kind"] == "buck-g1" {
        changes.push("旧组合保留同步控制与载波约束。请在副本中确认采样和驱动绑定。".into());
    }
    if model["kind"] == "control" && model.get("experiment").is_none() {
        changes.push("本地预览包含终点，迁移后终点只记录状态，不再触发控制任务。".into());
    }
    changes
}

/// 已冻结工程的静态解释。此入口不查找磁盘资源、求解器或可执行模块。
pub fn frozen(snapshot: &Snapshot, source: &str, mode: &str) -> Value {
    let model = &snapshot["model"];
    match validate_snapshot(snapshot).and_then(|()| control_plan(snapshot)) {
        Ok(plan) => json!({"ok":true,"mode":mode,"source":source,"digest":snapshot["digest"],
            "capabilityVersion":control_capabilities()["version"],
            "requiresTrust":plan["requiresTrust"]==true || declares_native(model),
            "migration":{"readOnly":true,"changes":changes(model)},"diagnostics":[],"plan":plan}),
        Err(e) => failure(&e, source, model, mode),
    }
}

fn is_local(doc: &Value) -> bool {
    doc["kind"] == "control"
        && !["experiment", "experimentRoot", "controlLinks"]
            .iter()
            .any(|k| doc.get(*k).is_some())
        && doc
            .get("clocks")
            .is_none_or(|v| v.as_array().is_some_and(|a| a.len() <= 1))
        && ["instances", "ports"].iter().all(|k| {
            doc.get(*k)
                .is_none_or(|x| x.as_array().is_some_and(Vec::is_empty))
        })
}

/// 老画布的内部接线与跨工程接口是两个命名空间，只在显式预览副本中转换。
pub fn project_local(input: &Project, period: f64) -> Result<Project> {
    let mut projected = input.clone();
    let doc = &mut projected.document;
    if !is_local(doc) {
        return Err(Diagnostics::one(
            "control.schema",
            "/experiment",
            "只有本地基础信号图可以使用此预览。",
        )
        .into());
    }
    let links = doc
        .as_object_mut()
        .unwrap()
        .remove("connections")
        .unwrap_or(json!([]));
    doc["controlLinks"] = links;
    for link in doc["controlLinks"].as_array_mut().into_iter().flatten() {
        for side in ["from", "to"] {
            if let Some(endpoint) = link[side].as_object_mut()
                && let Some(id) = endpoint.remove("instanceId")
            {
                endpoint.entry("componentId").or_insert(id);
            }
        }
    }
    if doc["clocks"].get(0).is_none() {
        doc["clocks"] = json!([{"clockId":"sample","period":period}]);
    }
    let clock = doc["clocks"][0].clone();
    for block in doc["components"].as_array_mut().into_iter().flatten() {
        if let Some(fields) = block.as_object_mut() {
            fields
                .entry("clockId")
                .or_insert_with(|| clock["clockId"].clone());
        }
    }
    doc["experiment"] =
        json!({"workload":{"kind":"control-unified"},"samplePeriod":clock["period"]});
    Ok(projected)
}

pub fn inspect(source: &Path, document: &Value, mode: &str) -> Value {
    let input = Project {
        source: source.to_path_buf(),
        document: document.clone(),
    };
    let root = match resolve_experiment_root(&input) {
        Ok(project) => project,
        Err(e) => return failure(&e, &source.to_string_lossy(), document, mode),
    };
    let name = root
        .source
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let local = is_local(&root.document);
    let prepared = if local {
        // 只读投影所用的临时时钟必须告知用户，不能直接用于运行。
        project_local(&root, 1e-5).and_then(|p| prepare_input(&p))
    } else {
        prepare_input(&root)
    };
    match prepared {
        Ok((_, snapshot)) => {
            let mut result = frozen(&snapshot, &name, mode);
            if local {
                let mut items = changes(&root.document);
                if root.document["clocks"].get(0).is_none() {
                    items.push(
                        "预览临时采用 10 µs 时钟。请在运行副本中显式指定实际采样周期。".into(),
                    );
                }
                result["migration"]["changes"] = json!(items);
                result["projection"] = true.into();
            }
            result
        }
        Err(e) => failure(&e, &name, &root.document, mode),
    }
}
