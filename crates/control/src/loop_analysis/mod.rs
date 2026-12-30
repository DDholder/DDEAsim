//! 按一条实际反馈边断环。保留其他闭合支路，解整个有效子图的复数小信号方程。
mod frequency;

use crate::{continuous::StateSpace, unified::linear_models};
use ddea_project::{canonical_json, control_ticks, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::PI,
};

#[derive(Deserialize, Serialize)]
struct Block {
    id: String,
    kind: String,
    params: Value,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Edge {
    from: String,
    to: String,
    from_port: String,
    to_port: String,
    gain: f64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Selection {
    plant_id: String,
    controller_id: String,
    injection_id: String,
    return_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    format: String,
    blocks: Vec<Block>,
    edges: Vec<Edge>,
    loop_selection: Selection,
    ts: f64,
    #[serde(default)]
    phase_s: f64,
    clock_id: String,
    method: Value,
    omega_rad_s: Vec<f64>,
    #[serde(default)]
    timing: Value,
}

struct Model {
    continuous: Option<StateSpace>,
    sampled: StateSpace,
    delay: bool,
}

struct Path {
    models: Vec<Model>,
    // 每个元组为目标、来源、带符号的端口权重。断开的来源标为 None。
    routes: Vec<(usize, Option<usize>, f64)>,
    plant: usize,
    feedback: usize,
    controller: usize,
    delay: f64,
}

struct Problem(&'static str, String, String);
type Result<T> = std::result::Result<T, Problem>;

fn error(code: &'static str, id: &str, reason: &str) -> Problem {
    Problem(code, id.into(), reason.into())
}

fn reachable(edges: &[Edge], start: &str, reverse: bool) -> BTreeSet<String> {
    let mut found = BTreeSet::from([start.to_owned()]);
    loop {
        let before = found.len();
        for e in edges.iter().filter(|e| e.gain != 0.) {
            let (a, b) = if reverse {
                (&e.to, &e.from)
            } else {
                (&e.from, &e.to)
            };
            if found.contains(a) {
                found.insert(b.clone());
            }
        }
        if found.len() == before {
            return found;
        }
    }
}

fn timing(value: &Value) -> Result<f64> {
    let bad = || {
        error(
            "tuning.timing",
            "",
            "延迟只能由等效模型或 L1 计入一次。请检查延迟类型、秒数和对象保持设置。",
        )
    };
    if value.is_null() {
        return Ok(0.);
    }
    let mut delay = 0.;
    for (key, v) in value.as_object().ok_or_else(bad)? {
        if !matches!(key.as_str(), "hold" | "computation" | "pwmUpdate") {
            return Err(bad());
        }
        if v["kind"] == "none" {
            continue;
        }
        let t = v["seconds"].as_f64().filter(|&t| t >= 0.).ok_or_else(bad)?;
        match v["kind"].as_str() {
            Some("inL1") if key != "hold" || t > 0. => (),
            Some("equivalent") if key != "hold" => delay += t,
            _ => return Err(bad()),
        }
    }
    Ok(delay)
}

fn validate_request(q: &Request) -> Result<()> {
    if q.format != "ddea.control-loop/1"
        || q.blocks.len() > 512
        || q.edges.len() > 2048
        || !(1..=4096).contains(&q.omega_rad_s.len())
    {
        return Err(error(
            "tuning.invalid_request",
            "",
            "请检查环路版本和规模，最多 512 个块、2048 条边、4096 个频点。",
        ));
    }
    if q.clock_id.is_empty()
        || control_ticks(q.ts).is_err()
        || q.ts <= 0.
        || control_ticks(q.phase_s).is_err()
        || !(0.0..q.ts).contains(&q.phase_s)
    {
        return Err(error(
            "control.clock",
            &q.clock_id,
            "需要有效时钟、正周期和周期内的采样相位。",
        ));
    }
    if q.omega_rad_s[0] <= 0. || q.omega_rad_s.windows(2).any(|w| w[0] >= w[1]) {
        return Err(error(
            "tuning.invalid_frequency",
            "",
            "频点必须是严格递增的正角频率。",
        ));
    }
    let prewarp = q.method.get("prewarpRadS");
    match q.method["kind"].as_str() {
        Some("zoh") if prewarp.is_none() => {}
        Some("tustin")
            if prewarp.is_none_or(|v| v.as_f64().is_some_and(|x| x > 0. && x < PI / q.ts)) => {}
        _ => {
            return Err(error(
                "control.prewarp",
                "",
                "仅 Tustin 可预畸变，角频率必须为正且严格低于奈奎斯特频率。",
            ));
        }
    }
    Ok(())
}

fn model(block: &Block, q: &Request) -> Result<Model> {
    let id = &block.id;
    let kind = block.kind.as_str();
    let p = &block.params;
    if !p.is_object() || p.get("clockId").is_some_and(|v| v != &q.clock_id) {
        return Err(error(
            "control.clock",
            id,
            "所选环路包含跨任务接线或无效的时钟参数。",
        ));
    }
    if kind == "Sum" {
        let one = StateSpace {
            a: vec![],
            b: vec![],
            c: vec![],
            d: 1.,
        };
        return Ok(Model {
            continuous: Some(one.clone()),
            sampled: one,
            delay: false,
        });
    }
    if !matches!(
        kind,
        "Gain"
            | "PI"
            | "PID"
            | "TransferFn"
            | "TransferFunction"
            | "StateSpace"
            | "BuckAveragePlant"
            | "Hold"
            | "ZOH"
            | "UnitDelay"
    ) {
        return Err(error(
            "tuning.nonlinear",
            id,
            "该块无法在当前工作点线性化，请检查所选回路。",
        ));
    }
    if *id == q.loop_selection.controller_id && matches!(kind, "PI" | "PID") {
        let default = json!({"kind":"zoh"});
        if p.get("method").unwrap_or(&default) != &q.method {
            return Err(error(
                "tuning.method",
                id,
                "所选离散化与实际控制器不一致，请更新控制器版本。",
            ));
        }
    }
    let (continuous, sampled) = linear_models(kind, p, q.ts).map_err(|s| {
        let code = match s.split_whitespace().next() {
            Some("control.prewarp") => "control.prewarp",
            Some("control.ccm") => "control.ccm",
            _ => "control.parameter",
        };
        error(code, id, &s)
    })?;
    Ok(Model {
        continuous,
        sampled,
        delay: kind == "UnitDelay",
    })
}

fn check_route(from: &Block, to: &Block, e: &Edge) -> Result<()> {
    let bad = || {
        error(
            "tuning.port",
            &to.id,
            "接线端口、符号或权重与块定义不一致。",
        )
    };
    let output = if from.kind == "BuckAveragePlant" {
        "vout"
    } else {
        "out"
    };
    if e.from_port != output {
        return Err(bad());
    }
    let expected = match to.kind.as_str() {
        "Sum" => {
            let n = e
                .to_port
                .strip_prefix("in")
                .filter(|s| !s.starts_with('0'))
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|n| (1..=256).contains(n))
                .ok_or_else(bad)?;
            let i = n - 1;
            to.params["weights"]
                .get(&e.to_port)
                .or_else(|| to.params["signs"].get(i))
                .map_or(Some(1.), Value::as_f64)
                .ok_or_else(bad)?
        }
        "BuckAveragePlant" if e.to_port == "duty" => 1.,
        _ if e.to_port == "in" && to.kind != "BuckAveragePlant" => 1.,
        _ => return Err(bad()),
    };
    if e.gain != expected {
        return Err(bad());
    }
    Ok(())
}

impl Request {
    fn solve(mut self) -> Result<Value> {
        validate_request(&self)?;
        self.blocks.sort_by(|a, b| a.id.cmp(&b.id));
        self.edges.sort_by(|a, b| {
            (&a.to, &a.to_port, &a.from, &a.from_port).cmp(&(
                &b.to,
                &b.to_port,
                &b.from,
                &b.from_port,
            ))
        });
        let sel = &self.loop_selection;
        let mut all = BTreeMap::new();
        for b in &self.blocks {
            if b.id.trim().is_empty() || all.insert(b.id.as_str(), b).is_some() {
                return Err(error("tuning.ambiguous", &b.id, "块标识为空或重复。"));
            }
        }
        let plant = all
            .get(sel.plant_id.as_str())
            .filter(|b| {
                matches!(
                    b.kind.as_str(),
                    "TransferFn" | "TransferFunction" | "StateSpace" | "BuckAveragePlant"
                )
            })
            .ok_or_else(|| error("tuning.plant", &sel.plant_id, "需要明确选择实际对象。"))?;
        if sel.controller_id == plant.id
            || !all.get(sel.controller_id.as_str()).is_some_and(|b| {
                matches!(
                    b.kind.as_str(),
                    "PI" | "PID" | "Gain" | "TransferFn" | "TransferFunction" | "StateSpace"
                )
            })
        {
            return Err(error(
                "tuning.controller",
                &sel.controller_id,
                "需要明确选择独立的控制器。",
            ));
        }
        let mut inputs = BTreeSet::new();
        let mut cuts = 0;
        for e in &self.edges {
            if !all.contains_key(e.from.as_str())
                || !all.contains_key(e.to.as_str())
                || !inputs.insert((&e.to, &e.to_port))
            {
                return Err(error(
                    "tuning.ambiguous",
                    &e.to,
                    "接线悬空或同一输入端口有多个驱动。",
                ));
            }
            if e.from == sel.return_id && e.to == sel.injection_id && e.gain != 0. {
                cuts += 1;
            }
        }
        if cuts != 1 {
            return Err(error(
                "tuning.cut",
                &sel.injection_id,
                "返回点到注入点之间必须有且仅有一条非零的有向接线。",
            ));
        }
        let forward = reachable(&self.edges, &sel.injection_id, false);
        let reverse = reachable(&self.edges, &sel.return_id, true);
        let nodes: Vec<_> = forward
            .intersection(&reverse)
            .map(|s| all[s.as_str()])
            .collect();
        let position: BTreeMap<_, _> = nodes
            .iter()
            .enumerate()
            .map(|(i, b)| (b.id.as_str(), i))
            .collect();
        let index = |id: &str| {
            position.get(id).copied().ok_or_else(|| {
                error(
                    "tuning.open_loop",
                    id,
                    "所选对象、控制器与断环点没有组成有向闭环。",
                )
            })
        };
        let plant = index(&sel.plant_id)?;
        let feedback = index(&sel.return_id)?;
        let controller = index(&sel.controller_id)?;
        let n = nodes.len();
        if n > 48 || n.pow(3) * self.omega_rad_s.len() > 24_000_000 {
            return Err(error(
                "tuning.limit",
                "",
                "环路方程超出预算，请缩小子图或减少频点。",
            ));
        }
        let models: Vec<_> = nodes
            .iter()
            .map(|b| model(b, &self))
            .collect::<Result<_>>()?;
        let state_work: usize = models.iter().map(|m| m.sampled.a.len().pow(3)).sum();
        if state_work * self.omega_rad_s.len() > 24_000_000 {
            return Err(error(
                "tuning.limit",
                "",
                "对象阶次和频点总量超出计算预算，请减少频点或降低阶次。",
            ));
        }
        let mut routes = Vec::new();
        let mut edges = Vec::new();
        for e in &self.edges {
            let Some(&to) = position.get(e.to.as_str()) else {
                continue;
            };
            if matches!(e.to_port.as_str(), "reset" | "enable") {
                return Err(error(
                    "tuning.nonlinear",
                    &e.to,
                    "含外部使能或复位的控制器需要明确线性化工作点。",
                ));
            }
            let Some(&from) = position.get(e.from.as_str()) else {
                continue;
            };
            check_route(nodes[from], nodes[to], e)?;
            let cut = e.from == sel.return_id && e.to == sel.injection_id;
            routes.push((to, (!cut).then_some(from), e.gain));
            edges.push(e);
        }
        let path = Path {
            models,
            routes,
            plant,
            feedback,
            controller,
            delay: timing(&self.timing)?,
        };
        let version = json!({
            "format":self.format, "blocks":nodes, "edges":edges, "loopSelection":sel,
            "clockId":self.clock_id, "ts":self.ts, "phaseS":self.phase_s,
            "method":self.method, "timing":self.timing
        });
        let digest = sha256(canonical_json(&version).as_bytes());
        let mut output = path.sweep(&self)?;
        output["parameterVersion"] = digest.into();
        output["loopSelection"] = json!(sel);
        output["pathIds"] = json!(nodes.iter().map(|b| &b.id).collect::<Vec<_>>());
        output["pathEdges"] = json!(edges);
        output["clock"] = json!({"clockId":self.clock_id,"period":self.ts,"phase":self.phase_s});
        Ok(output)
    }
}

/// 桌面与 CLI 共享。失败时只返回诊断，禁止显示之前的曲线。
pub fn analyze(raw: &Value) -> Value {
    let parsed = serde_json::from_value::<Request>(raw.clone()).map_err(|_| {
        error(
            "tuning.invalid_request",
            "",
            "请提供环路对象、控制器、断环点、接线、时钟和频率表。",
        )
    });
    let mut r = match parsed.and_then(Request::solve) {
        Ok(v) => v,
        Err(Problem(code, id, message)) => json!({"ok":false,"continuous":null,"discrete":null,
            "margins":{"continuous":null,"discrete":null},"discretePoles":[],
            "diagnostics":[{"code":code,"signalId":id,"pointer":"/loopSelection","message":message}]}),
    };
    if let Some(id) = raw.get("requestId") {
        r["requestId"] = id.clone();
    }
    r
}
