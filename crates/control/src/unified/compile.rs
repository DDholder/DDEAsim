use super::*;
use ddea_project::{control_capabilities, control_ticks};

fn list<'a>(value: &'a Value, field: &str) -> Result<&'a [Value]> {
    value[field]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("control.schema 控制计划缺少数组 {field}。"))
}

fn key<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value[field]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("control.schema 控制计划的 {field} 标识无效。"))
}

fn root(v: &Value) -> bool {
    v["path"].as_array().is_some_and(Vec::is_empty)
}

fn task(raw: &Value) -> Result<Task> {
    let id = key(raw, "clockId")?;
    let invalid = || {
        format!(
            "control.clock 任务 {id} 需要可按整数皮秒表示的正周期、周期内相位、优先级和非负微步。"
        )
    };
    let tick = |field: &str| {
        raw[field]
            .as_f64()
            .and_then(|s| control_ticks(s).ok())
            .ok_or_else(invalid)
    };
    let period = tick("period")?;
    let phase = tick("phase")?;
    if phase >= period || !root(raw) || id.len() > 128 {
        return Err(invalid());
    }
    let priority = raw["priority"]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .ok_or_else(invalid)?;
    let microstep = raw["microstep"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(invalid)?;
    Ok(Task {
        id: id.into(),
        period,
        phase,
        priority,
        microstep,
        members: vec![],
        stages: vec![],
        transfers: vec![],
    })
}

fn transfer(rule: &Value, source: Signal, a: Tick, b: Tick, window: usize) -> Result<Transfer> {
    let invalid = || "control.transfer 跨任务保持或抽取的周期比、相位或滤波配置无效。".to_owned();
    let (ratio, phase, average) = match rule["kind"].as_str() {
        Some("hold") if a >= b => (1, 0, false),
        Some("decimate") if b > a && b.is_multiple_of(a) => {
            let ratio = b / a;
            let phase = rule["phase"]
                .as_u64()
                .filter(|p| *p < ratio)
                .ok_or_else(invalid)?;
            let average = match rule["filter"].as_str() {
                Some("boxcar") => true,
                Some("none") => false,
                _ => return Err(invalid()),
            };
            (ratio, phase, average)
        }
        _ => return Err(invalid()),
    };
    Ok(Transfer {
        source,
        window,
        ratio,
        phase,
        average,
    })
}

fn scalar(port: &Value) -> Result<()> {
    if port["width"] != 1 || port["dtype"] != "double" {
        return Err(format!(
            "control.unsupported 端口 {} 需要宽度为 1 的 double 信号。",
            port["portId"]
        ));
    }
    Ok(())
}

pub(super) fn parameter_error(id: &str, why: &str) -> String {
    let (code, reason) = why
        .split_once(' ')
        .filter(|(prefix, _)| prefix.starts_with("control."))
        .unwrap_or(("control.parameter", why));
    format!("{code} 控制块 {id} 参数无效，{reason}")
}

impl Machine {
    /// 从冻结计划中提取一个离散实例，保留已应用的覆盖值和任务顺序。
    /// 物理输入仅在实际采样时给出，编译和预检都不执行控制块。
    pub fn compile_instance(plan: &Value, path: &[String]) -> Result<Self> {
        if path.is_empty() || plan["requiresTrust"] != false {
            return Err("control.unsupported 联合执行需要不含受限代码的控制实例。".into());
        }
        let path = json!(path);
        let mut local =
            json!({"version":plan["version"],"mode":plan["mode"],"requiresTrust":false});
        for key in ["instances", "blocks", "ports", "tasks"] {
            local[key] = list(plan, key)?
                .iter()
                .filter(|v| v["path"] == path)
                .cloned()
                .map(|mut v| {
                    v["path"] = json!([]);
                    v
                })
                .collect();
        }
        local["routes"] = list(plan, "routes")?
            .iter()
            .filter(|r| r["from"]["path"] == path && r["to"]["path"] == path)
            .cloned()
            .map(|mut r| {
                r["from"]["path"] = json!([]);
                r["to"]["path"] = json!([]);
                r
            })
            .collect();
        cache::local(&local, true)
    }
}

pub(super) fn compile_inner(
    plan: &Value,
    physical_inputs: bool,
    cache: &mut PlanCache,
) -> Result<Machine> {
    let instances = list(plan, "instances")?;
    if plan["version"] != "ddea.control-plan/1"
        || plan["mode"] != "unified"
        || instances.len() != 1
        || !root(&instances[0])
        || instances[0]["kind"] != "control"
    {
        return Err("control.unsupported 当前执行器只接受单一控制根的统一结构计划。".into());
    }
    let raw_tasks = list(plan, "tasks")?;
    let raw_blocks = list(plan, "blocks")?;
    if !(1..=256).contains(&raw_tasks.len()) || !(1..=1024).contains(&raw_blocks.len()) {
        return Err("control.limit 独立执行需要 1 至 256 个任务、1 至 1024 个控制块。".into());
    }
    let mut tasks = raw_tasks.iter().map(task).collect::<Result<Vec<_>>>()?;
    tasks.sort_by(|a, b| (a.microstep, a.priority, &a.id).cmp(&(b.microstep, b.priority, &b.id)));
    let task_ids: BTreeMap<_, _> = tasks
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id.clone(), i))
        .collect();
    if task_ids.len() != tasks.len() {
        return Err("control.clock 控制任务标识重复。".into());
    }
    let clock = |v: &Value| {
        let id = key(v, "clockId")?;
        task_ids
            .get(id)
            .copied()
            .ok_or_else(|| format!("control.clock 任务 {id} 未声明。"))
    };
    let mut blocks = Vec::new();
    let mut memory = Vec::new();
    let mut states = Vec::new();
    let mut extra_states = 0;
    let mut ids = BTreeMap::new();
    let mut ordered = raw_blocks.iter().collect::<Vec<_>>();
    // Scope 不参与求值和发布。排在数值块之后，增减只读观测不挪动任何信号槽。
    ordered.sort_by_key(|b| (b["type"] == "Scope", b["id"].as_str()));
    for (index, &raw) in ordered.iter().enumerate() {
        let id = key(raw, "id")?;
        let kind = key(raw, "type")?;
        if id.len() > 128 || !root(raw) || ids.insert(id, index).is_some() {
            return Err(format!(
                "control.schema 控制块 {id} 不在根层、标识过长或重复。"
            ));
        }
        let task = clock(raw)?;
        let period = tasks[task].period as f64 / 1e12;
        let (op, initial) = Operator::compile(id, kind, &raw["parameters"], period, &mut states)
            .map_err(|why| parameter_error(id, &why))?;
        extra_states += op.extra_states();
        if states.len() + extra_states > models::MAX_STATES {
            return Err(format!(
                "control.limit 加入控制块 {id} 后总状态数超过 {}。",
                models::MAX_STATES
            ));
        }
        if !matches!(op, Operator::Scope) {
            tasks[task].members.push(index);
        }
        blocks.push(Block {
            id: id.into(),
            source: format!("{id}.{}", op.output_port()),
            kind: kind.into(),
            task,
            op,
            inputs: BTreeMap::new(),
        });
        memory.push(initial);
    }
    let mut windows = vec![];
    let mut external = BTreeMap::new();
    for port in list(plan, "ports")? {
        scalar(port)?;
        if port["direction"] == "input" {
            external.insert(key(port, "portId")?, clock(port)?);
        }
    }
    let routes = list(plan, "routes")?;
    let mut initial = BTreeMap::new();
    for route in routes {
        if let Some(v) = route["from"].get("initial") {
            let id = key(&route["to"], "portId")?;
            let value = v
                .as_f64()
                .or_else(|| v.as_array().filter(|a| a.len() == 1)?.first()?.as_f64())
                .filter(|v| v.is_finite())
                .ok_or_else(|| format!("control.input 输入 {id} 缺少有限标量初值。"))?;
            initial.insert(id, value);
        }
    }
    let lookup = |id: &str| {
        ids.get(id)
            .copied()
            .ok_or_else(|| format!("control.schema 连接的控制块 {id} 未声明。"))
    };
    for route in routes {
        let (from, to) = (&route["from"], &route["to"]);
        if to.get("componentId").is_none() {
            // 根输出是对已发布块端口的引用，根输入的初值已单独收集。
            continue;
        }
        if !root(from) || !root(to) {
            return Err("control.unsupported 独立计划不能跨实例连接。".into());
        }
        let dest = lookup(key(to, "componentId")?)?;
        let port = key(to, "portId")?;
        let target_task = blocks[dest].task;
        let (source, source_task, published) = if from.get("componentId").is_some() {
            let i = lookup(key(from, "componentId")?)?;
            if matches!(blocks[i].op, Operator::Scope) {
                return Err("control.schema 示波器没有输出端口。".into());
            }
            (Signal::Local(i), blocks[i].task, Some(memory[i].output))
        } else {
            let id = key(from, "portId")?;
            let error = || format!("control.input 外部输入 {id} 未声明任务或初值。");
            (
                Signal::External(id.into()),
                *external.get(id).ok_or_else(error)?,
                if physical_inputs {
                    None
                } else {
                    Some(*initial.get(id).ok_or_else(error)?)
                },
            )
        };
        let signal = if let Some(rule) = route.get("transfer") {
            let published = published.ok_or_else(|| format!(
                "control.transfer {}.{port} 的物理输入没有跨任务窗口的初值，请先用同任务块采样。",
                blocks[dest].id
            ))?;
            // 同任务的保持窗口会暗加一拍，掩盖原本需要求解或拒绝的直通环。
            if source_task == target_task {
                return Err(format!(
                    "control.transfer {}.{port} 在同一任务内不能设置跨任务传输，请直接接线或显式加入单位延时块。",
                    blocks[dest].id
                ));
            }
            let slot = windows.len();
            let edge = transfer(
                rule,
                source,
                tasks[source_task].period,
                tasks[target_task].period,
                slot,
            )?;
            tasks[source_task].transfers.push(edge);
            windows.push(Window {
                published,
                ..Window::default()
            });
            Signal::Held(slot)
        } else if source_task == target_task || matches!(blocks[dest].op, Operator::Scope) {
            source
        } else {
            return Err(format!(
                "control.transfer {}.{port} 未声明跨任务传输。",
                blocks[dest].id
            ));
        };
        if blocks[dest].inputs.insert(port.into(), signal).is_some() {
            return Err(format!(
                "connection.drivers {}.{port} 有多个驱动。",
                blocks[dest].id
            ));
        }
    }
    let catalogue = &control_capabilities()["blocks"];
    for (raw, block) in ordered.iter().zip(&blocks) {
        if matches!(block.op, Operator::Unsupported(_)) {
            continue;
        }
        let cap = &catalogue[key(raw, "type")?];
        for required in list(cap, "inputs")? {
            if !required
                .as_str()
                .is_some_and(|s| block.inputs.contains_key(s))
            {
                return Err(format!("control.input {} 缺少输入 {required}。", block.id));
            }
        }
        for name in block.inputs.keys() {
            if (matches!(block.op, Operator::Scope) || block.kind == "Sum")
                && list(raw, "ports")?
                    .iter()
                    .any(|p| p["portId"] == name.as_str())
            {
                continue;
            }
            if !list(cap, "inputs")?
                .iter()
                .chain(list(cap, "optionalInputs")?)
                .any(|s| s == name)
            {
                return Err(format!("connection.port 端口 {}.{name} 未声明。", block.id));
            }
        }
        for port in list(raw, "ports")? {
            scalar(port)?;
        }
    }
    // 先检查闭合路径，使包含 ISR 的环能指明故障端口。
    let mut stats = CacheStats {
        bound_blocks: blocks.len(),
        states: states.len() + extra_states,
        windows: windows.len(),
        ..CacheStats::default()
    };
    let previous = cache.lookup(&blocks, &tasks);
    for (i, task) in tasks.iter_mut().enumerate() {
        task.stages = graph::stages(
            &blocks,
            &task.members,
            previous.map(|old| old[i].stages.as_slice()),
            cache.policy.linear,
            &mut stats,
        )?;
    }
    for block in &blocks {
        if let Operator::Unsupported(kind) = &block.op {
            return Err(format!(
                "control.unsupported 控制块 {}（{kind}）未开放独立执行。",
                block.id
            ));
        }
    }
    if plan["requiresTrust"] != false || blocks.iter().all(|b| matches!(b.op, Operator::Scope)) {
        return Err("control.unsupported 计划需要授权或没有可执行的标量输出。".into());
    }
    let clocks = tasks
        .iter()
        .map(|t| Clock {
            sequence: 0,
            next: Some(t.phase),
        })
        .collect();
    let program = Arc::new(Program {
        tasks,
        blocks,
        policy: cache.policy,
    });
    cache.remember(&program);
    Ok(Machine {
        last_interrupt: None,
        program,
        stats,
        workspace: Arc::new(Mutex::new(runtime::Workspace::default())),
        state: State {
            clocks,
            memory,
            windows,
            states,
        },
    })
}
