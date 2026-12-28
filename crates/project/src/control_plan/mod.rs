//! 从已冻结的工程重建控制结构。静态检查不分配运行状态，也不加载原生模块。
mod dynamics;
mod legacy;
mod links;
mod ports;

use crate::{
    Diagnostics, Instance, InstancePlan, Snapshot, Tree, canonical_json, instance_plan, instances,
    overrides, sha256, validate_snapshot,
};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

pub fn control_capabilities() -> &'static Value {
    static TABLE: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("../control_capabilities.json"))
            .expect("控制能力目录格式错误")
    });
    &TABLE
}

/// 独立控制执行器和记录校验共用同一份接线投影。没有示波器时保留原来的调试通道，
/// 已放置但全部悬空时返回空集合。任务调度和内部事件仍覆盖所有数值块。
pub fn recorded_control_outputs(plan: &Value) -> Option<BTreeSet<String>> {
    if plan["mode"] != "unified" {
        return None;
    }
    let scopes: BTreeSet<_> = items(&plan["blocks"])
        .filter(|b| b["type"] == "Scope")
        .filter_map(|b| b["id"].as_str())
        .collect();
    if scopes.is_empty() {
        return None;
    }
    Some(
        items(&plan["routes"])
            .filter_map(|route| {
                let to = route["to"]["componentId"].as_str()?;
                let from = &route["from"];
                let source = from["componentId"].as_str()?;
                let port = from["portId"].as_str()?;
                scopes.contains(to).then(|| format!("{source}.{port}"))
            })
            .collect(),
    )
}

fn instances_for(snapshot: &Snapshot) -> Result<InstancePlan> {
    let model = &snapshot["model"];
    if model.get("templates").is_some() {
        return instance_plan(snapshot);
    }
    validate_snapshot(snapshot)?;
    let tree = Tree {
        templates: [(String::new(), model.clone())].into(),
        nodes: [(String::new(), String::new())].into(),
    };
    instances::allocate(&tree, overrides::effective(&tree)?)
}

fn segments(instance: &Instance) -> Vec<String> {
    instance
        .path
        .split('/')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

#[derive(Default)]
struct Plan {
    blocks: Vec<Value>,
    tasks: Vec<Value>,
    ports: Vec<Value>,
    routes: Vec<Value>,
    instances: Vec<Value>,
    sources: Vec<Value>,
    requires_trust: bool,
    circuits: Vec<Value>,
    expanded: usize,
    states: usize,
}

impl Plan {
    fn finish(mut self, legacy: bool, snapshot: &Snapshot) -> Value {
        // 按语义对象排序，保留权重、矩阵、C 字段布局等有序数组。
        for (set, key) in [
            (&mut self.blocks, "id"),
            (&mut self.tasks, "clockId"),
            (&mut self.ports, "portId"),
            (&mut self.instances, "kind"),
        ] {
            set.sort_by(|a, b| {
                items(&a["path"])
                    .map(Value::as_str)
                    .cmp(items(&b["path"]).map(Value::as_str))
                    .then_with(|| a[key].as_str().cmp(&b[key].as_str()))
            });
        }
        self.routes.sort_by_cached_key(canonical_json);
        let mut plan = json!({
            "version":"ddea.control-plan/1", "capabilityVersion":control_capabilities()["version"],
            "mode":if legacy {"legacy"} else {"unified"}, "requiresTrust":self.requires_trust,
            "instances":self.instances,"blocks":self.blocks,
            "ports":self.ports,"tasks":self.tasks,"routes":self.routes,
        });
        plan["digest"] = sha256(canonical_json(&plan).as_bytes()).into();
        if !self.circuits.is_empty() {
            let mut resources = items(&snapshot["resources"]).collect::<Vec<_>>();
            resources.sort_by_cached_key(canonical_json);
            plan["electricalDigest"] =
                sha256(canonical_json(&(self.circuits, resources)).as_bytes()).into();
        }
        // 来源只用于反查，重排后 JSON 指针可能变化。
        plan["sources"] = self.sources.into();
        plan
    }
}

struct Scope<'a> {
    instance: &'a Instance,
    path: Vec<String>,
    doc: &'a Value,
    legacy: bool,
    clocks: BTreeMap<String, (f64, f64)>,
    terminals: BTreeMap<(String, String), Value>,
    observers: BTreeMap<String, usize>,
    driven: BTreeSet<(String, String)>,
}

impl Scope<'_> {
    fn error(&self, code: &str, at: &str, port: Option<&str>, reason: &str) -> anyhow::Error {
        let instance = if self.path.is_empty() {
            "根"
        } else {
            &self.instance.path
        };
        let id = self.doc["projectId"].as_str().unwrap_or_default();
        Diagnostics::one(code, at, format!("工程 {id}，实例 {instance}，{reason}"))
            .at_control(&self.path, &self.instance.source, port)
            .into()
    }

    fn source(&self, kind: &str, id: &str, pointer: &str) -> Value {
        json!({"kind":kind,"path":self.path,"id":id,"pointer":pointer,
               "source":self.instance.source,"projectId":self.doc["projectId"]})
    }

    fn clock(
        &mut self,
        plan: &mut Plan,
        id: &str,
        raw: &Value,
        at: &str,
        period: f64,
    ) -> Result<()> {
        let phase = raw.get("phase").map_or(Some(0.), Value::as_f64);
        let priority = raw
            .get("priority")
            .map_or(Some(0), Value::as_i64)
            .and_then(|n| i32::try_from(n).ok());
        let microstep = raw
            .get("microstep")
            .map_or(Some(0), Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        let invalid = || {
            self.error(
                "control.clock",
                at,
                None,
                &format!("任务 {id} 需要正周期、周期内的非负相位、整数优先级和非负整数微步。"),
            )
        };
        let Some(phase) = phase.filter(|p| (0.0..period).contains(p)) else {
            return Err(invalid());
        };
        let priority = priority.ok_or_else(invalid)?;
        let microstep = microstep.ok_or_else(invalid)?;
        if self.clocks.insert(id.to_owned(), (period, phase)).is_some() {
            return Err(self.error(
                "control.clock",
                at,
                None,
                &format!("任务 {id} 重名，请修改时钟标识。"),
            ));
        }
        plan.tasks
            .push(json!({"path":self.path,"clockId":id,"period":period,
            "phase":phase,"priority":priority,"microstep":microstep}));
        plan.sources.push(self.source("task", id, at));
        Ok(())
    }

    fn build(&mut self, plan: &mut Plan) -> Result<()> {
        // 先限制模板展开量，再复制被重复引用的组件与接口。
        for key in [
            "components",
            "clocks",
            "ports",
            "controlLinks",
            "connections",
        ] {
            let count = self.doc[key].as_array().map_or(0, Vec::len);
            plan.expanded = plan.expanded.saturating_add(count);
            if plan.expanded > crate::MAX_CONNECTIONS {
                return Err(self.error(
                    "control.limit",
                    &format!("/{key}"),
                    None,
                    &format!(
                        "展开对象和接线总数超过 {}，请减少重复实例或接线。",
                        crate::MAX_CONNECTIONS
                    ),
                ));
            }
        }
        if self.doc["kind"] == "circuit" {
            let mut components = items(&self.doc["components"]).cloned().collect::<Vec<_>>();
            for component in &mut components {
                remove_display(component.as_object_mut().unwrap());
            }
            components.sort_by_cached_key(|c| c["id"].as_str().unwrap().to_owned());
            let mut bindings = json!({});
            for k in [
                "drives",
                "dutySource",
                "feedback",
                "sources",
                "step",
                "faults",
                "initialization",
                "switchFrequency",
                "gateVoltage",
                "workload",
                "coupling",
            ] {
                if let Some(v) = self.doc["experiment"].get(k) {
                    bindings[k] = v.clone();
                }
            }
            for k in ["drives", "sources", "faults"] {
                if let Some(a) = bindings[k].as_array_mut() {
                    a.sort_by_cached_key(canonical_json);
                }
            }
            if let Some(coupling) = bindings.get_mut("coupling") {
                for k in ["measurements", "drivers", "continuous"] {
                    if let Some(a) = coupling.get_mut(k).and_then(Value::as_array_mut) {
                        a.sort_by_cached_key(canonical_json);
                    }
                }
            }
            plan.circuits
                .push(json!({"path":self.path,"components":components,
                "bindings":bindings,"parameters":self.instance.effective.parameters}));
        }
        plan.instances.push(json!({"path":self.path,"kind":self.doc["kind"],
            "parameters":self.instance.effective.parameters,"fidelity":self.instance.effective.fidelity}));
        plan.sources
            .push(self.source("instance", &self.instance.path, ""));
        for (i, c) in items(&self.doc["clocks"]).enumerate() {
            self.clock(
                plan,
                c["clockId"].as_str().unwrap(),
                c,
                &format!("/clocks/{i}"),
                c["period"].as_f64().unwrap(),
            )?;
        }
        if items(&self.doc["ports"])
            .chain(items(&self.doc["components"]))
            .any(|p| p["clockId"] == "continuous")
        {
            plan.tasks.push(
                json!({"path":self.path,"clockId":"continuous","period":null,
                "phase":0,"priority":0,"microstep":0}),
            );
            plan.sources.push(self.source("task", "continuous", ""));
        }
        if !self.legacy && self.doc["experiment"].get("controls").is_some() {
            return Err(self.error(
                "control.schema",
                "/experiment/controls",
                None,
                "统一控制图请用组件及内部信号线声明控制块，旧电路控制列表需先预览迁移。",
            ));
        }
        self.interfaces(plan)?;
        if self.doc["kind"] == "control" {
            for (i, block) in items(&self.doc["components"]).enumerate() {
                self.block(plan, block, &format!("/components/{i}"))?;
            }
        }
        if self
            .doc
            .get("controlLinks")
            .is_some_and(|links| !links.is_array())
        {
            return Err(self.error(
                "control.schema",
                "/controlLinks",
                None,
                "内部控制接线须为数组。",
            ));
        }
        for (i, link) in items(&self.doc["controlLinks"]).enumerate() {
            self.link(plan, link, &format!("/controlLinks/{i}"))?;
        }
        if !self.legacy {
            self.check_inputs(plan)?;
        }
        Ok(())
    }

    fn block(&mut self, plan: &mut Plan, block: &Value, at: &str) -> Result<()> {
        let id = block["id"].as_str().unwrap();
        let kind = block["type"].as_str().unwrap();
        let cap = &control_capabilities()["blocks"][kind];
        if cap.is_null() {
            return Err(self.error(
                "control.unsupported",
                &format!("{at}/type"),
                None,
                &format!("控制块 {id} 的类型 {kind} 未登记，请换用能力目录中的类型。"),
            ));
        }
        let clock = block["clockId"]
            .as_str()
            .or_else(|| {
                (self.legacy && self.clocks.len() == 1)
                    .then(|| self.clocks.keys().next().unwrap().as_str())
            })
            .filter(|c| self.clocks.contains_key(*c) || *c == "continuous")
            .ok_or_else(|| {
                self.error(
                    "control.clock",
                    &format!("{at}/clockId"),
                    None,
                    &format!("控制块 {id} 需要选择已声明的任务时钟。"),
                )
            })?;
        let mut parameters = block.as_object().unwrap().clone();
        remove_display(&mut parameters);
        for key in ["id", "type", "clockId", "ports"] {
            parameters.remove(key);
        }
        // 实例覆盖与参数默认值由 P3 统一解析，不改写复用模板。
        for (name, value) in &self.instance.effective.parameters {
            if let Some(parameter) = parameters.get_mut(name) {
                *parameter = json!(value);
            }
        }
        if !self.legacy && clock != "continuous" {
            plan.states += self.dynamics(kind, &parameters, clock, at)?;
            if plan.states > 1024 {
                return Err(self.error("control.limit", at, None, "离散状态总数超过 1024。"));
            }
        }
        let ports = self.block_ports(block, cap, clock, at)?;
        for p in &ports {
            self.terminals.insert(
                (id.to_owned(), p["portId"].as_str().unwrap().to_owned()),
                p.clone(),
            );
        }
        plan.requires_trust |= cap["requiresTrust"] == true;
        if kind == "Scope" {
            self.observers.insert(id.to_owned(), plan.blocks.len());
        }
        plan.blocks
            .push(json!({"path":self.path,"id":id,"type":kind,"clockId":clock,
             "parameters":parameters,"ports":ports,"stage":cap["stage"]}));
        plan.sources.push(self.source("block", id, at));
        Ok(())
    }
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn remove_display(fields: &mut serde_json::Map<String, Value>) {
    for key in [
        "view",
        "layout",
        "position",
        "name",
        "label",
        "x",
        "y",
        "size",
        "rotation",
        "displayName",
    ] {
        fields.remove(key);
    }
}

/// P3 负责引用、接口和覆盖，控制结构只读取已核验的冻结内容。
pub fn control_plan(snapshot: &Snapshot) -> Result<Value> {
    let model = &snapshot["model"];
    let tree = instances_for(snapshot)?;
    let legacy = matches!(
        model["experiment"]["workload"]["kind"].as_str(),
        Some("buck-g1" | "circuit-l1")
    ) && model["experiment"]["workload"]["mode"] != "unified"
        || legacy::implicit_pi_template(model);
    let mut plan = Plan::default();
    let mut inputs = vec![BTreeSet::new(); tree.instances.len()];
    for c in &tree.connections {
        let address = |e: &crate::Endpoint| {
            let inst = &tree.instances[e.instance];
            json!({"path":segments(inst),"portId":inst.ports[e.port]})
        };
        let sink = &tree.instances[c.to.instance];
        inputs[sink.slot].insert((String::new(), sink.ports[c.to.port].clone()));
        plan.routes
            .push(json!({"from":address(&c.from),"to":address(&c.to)}));
    }
    for (instance, driven) in tree.instances.iter().zip(inputs) {
        let doc = if instance.source.is_empty() {
            model
        } else {
            &model["templates"][&instance.source]
        };
        let mut scope = Scope {
            instance,
            path: segments(instance),
            doc,
            legacy,
            driven,
            clocks: BTreeMap::new(),
            terminals: BTreeMap::new(),
            observers: BTreeMap::new(),
        };
        scope.build(&mut plan)?;
        if instance.slot == 0
            && model["experiment"]["workload"]["kind"] == "circuit-l1"
            && model["experiment"].get("controls").is_some()
        {
            scope.legacy_controls(&mut plan, &crate::circuit_plan(snapshot)?)?;
        }
        for (i, edge) in items(&doc["connections"]).enumerate() {
            plan.sources.push(scope.source(
                "connection",
                &canonical_json(edge),
                &format!("/connections/{i}"),
            ));
        }
    }
    let mut result = plan.finish(legacy, snapshot);
    if let Some(times) = model["experiment"].get("interruptTicks") {
        let issue =
            |reason: &str| Diagnostics::one("control.clock", "/experiment/interruptTicks", reason);
        let tasks = result["tasks"].as_array().unwrap();
        if !crate::control_inspection::is_unified(model)
            || model["kind"] != "control"
            || tasks.len() != 1
            || tasks[0]["phase"].as_f64() != Some(0.)
            || tasks[0]["clockId"] == "continuous"
        {
            return Err(issue("按中断时刻回放需要单个零相位的离散控制任务。").into());
        }
        let end = model["experiment"]["endTime"]
            .as_f64()
            .and_then(|v| crate::control_ticks(v).ok())
            .ok_or_else(|| issue("缺少有效结束时间。"))?;
        let ticks = times
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 100_000)
            .ok_or_else(|| issue("请提供 1 至 100000 个实际中断时刻。"))?;
        let mut last = None;
        for entry in ticks {
            let t = entry
                .as_u64()
                .filter(|&t| t < end && last.is_none_or(|p| t > p))
                .ok_or_else(|| issue("中断时刻须为严格递增的整数皮秒且早于终点。"))?;
            last = Some(t);
        }
        result["digest"] =
            sha256(canonical_json(&(&result["digest"], "interruptTicks", times)).as_bytes()).into();
        result["interruptTicks"] = times.clone();
    }
    Ok(result)
}
