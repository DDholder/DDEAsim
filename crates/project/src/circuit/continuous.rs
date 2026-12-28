//! 连续控制实例在电路阶段内求解。这里只把已核验的端口和有效参数映射到既有线性支路。
use super::{BTreeSet, Flat, Result, Value, error, items, json, name};

const ROOT: &str = "/experiment/coupling/continuous";

fn invalid(at: &str, message: impl Into<String>) -> anyhow::Error {
    error("control.binding", at, message)
}

fn one<'a>(mut values: impl Iterator<Item = &'a Value>, at: &str, what: &str) -> Result<&'a Value> {
    match (values.next(), values.next()) {
        (Some(v), None) => Ok(v),
        _ => Err(invalid(at, format!("连续控制需要唯一的{what}。"))),
    }
}

fn voltage(port: &Value, direction: &str, at: &str) -> Result<()> {
    if port["direction"] != direction
        || port["kind"] != "signal"
        || port["unit"] != "V"
        || port["dtype"] != "double"
        || port["width"] != 1
        || port["clockId"] != "continuous"
    {
        return Err(invalid(
            at,
            format!("端口 {} 必须是方向正确的连续标量电压信号。", port["portId"]),
        ));
    }
    Ok(())
}

// 从电路外部端口沿 P3 连线定位控制实例。不以端口名或遍历次序猜测反馈目标。
fn endpoint<'a>(plan: &'a Value, id: &Value, sense: bool, at: &str) -> Result<&'a Value> {
    let (local, remote, direction) = if sense {
        ("from", "to", "output")
    } else {
        ("to", "from", "input")
    };
    let port = one(
        items(plan, "ports")?
            .iter()
            .filter(|p| p["path"] == json!([]) && &p["portId"] == id),
        at,
        "电路端口",
    )?;
    voltage(port, direction, at)?;
    let address = json!({"path":[],"portId":id});
    let route = one(
        items(plan, "routes")?
            .iter()
            .filter(|r| r[local] == address),
        at,
        "跨实例连线",
    )?;
    Ok(&route[remote])
}

fn coefficients(block: &Value, instance: &Value, at: &str) -> Result<[f64; 5]> {
    let params = &block["parameters"];
    let fail = |reason: &str| {
        error(
            "control.parameter",
            at,
            format!(
                "实例 {} 的连续块 {}，{reason}。",
                instance["path"], block["id"]
            ),
        )
    };
    let pi = block["type"] == "PI";
    let keys: &[&str] = match block["type"].as_str() {
        Some("PI") => &["kp", "ki", "initialIntegral", "initial"],
        Some("StateSpace") => &["a", "b", "c", "d", "initial", "initialState"],
        _ => {
            return Err(error(
                "control.unsupported",
                at,
                format!(
                    "连续环路 {} → {} → {} 仅支持单个线性 PI 或一阶状态空间块。",
                    instance["path"], block["id"], instance["path"]
                ),
            ));
        }
    };
    for key in params.as_object().unwrap().keys() {
        if !keys.contains(&key.as_str())
            && !matches!(key.as_str(), "dtype" | "width" | "unit" | "domain")
        {
            return Err(fail(&format!(
                "不支持参数 {key}，请移除限幅、离散化或其他附加行为"
            )));
        }
    }
    if params.get("domain").is_some_and(|v| v != "continuous") {
        return Err(fail("不能在连续环路中使用离散模型"));
    }
    for key in instance["parameters"].as_object().unwrap().keys() {
        if !keys.contains(&key.as_str()) || params.get(key).is_none() {
            return Err(fail(&format!("实例参数 {key} 没有对应的连续参数")));
        }
    }
    let number = |key: &str, depth: usize| {
        let mut v = &params[key];
        for _ in 0..depth {
            let Some([entry]) = v.as_array().map(Vec::as_slice) else {
                return Err(fail(&format!("{key} 仅支持一阶标量模型")));
            };
            v = entry;
        }
        v.as_f64()
            .filter(|x| x.is_finite())
            .ok_or_else(|| fail(&format!("{key} 须为有限数值")))
    };
    let initial = if pi {
        "initialIntegral"
    } else {
        "initialState"
    };
    let x = match (params.get("initial"), params.get(initial)) {
        (Some(_), Some(_)) => return Err(fail("初值不可重复声明")),
        (Some(_), None) => number("initial", 0)?,
        (None, Some(_)) => number(initial, usize::from(!pi))?,
        (None, None) => 0.,
    };
    if pi {
        // x 是积分项对输出的贡献。直通系数为零时仍需装配输入对导数的贡献。
        Ok([0., number("ki", 0)?, 1., number("kp", 0)?, x])
    } else {
        let dims = usize::from(params["a"].is_array());
        Ok([
            number("a", 2 * dims)?,
            number("b", dims)?,
            number("c", dims)?,
            number("d", 0)?,
            x,
        ])
    }
}

pub(super) fn assemble(flat: &mut Flat, plan: &Value, bindings: &Value) -> Result<()> {
    let links = items(bindings, "continuous")?;
    let mut pending = BTreeSet::new();
    for inst in items(plan, "instances")?
        .iter()
        .filter(|i| i["kind"] == "control")
    {
        if items(plan, "tasks")?
            .iter()
            .any(|t| t["path"] == inst["path"] && t["clockId"] == "continuous")
        {
            pending.insert(inst["path"].to_string());
        }
    }
    if links.len() != pending.len() || links.len() > 128 {
        return Err(invalid(
            ROOT,
            format!(
                "每个连续控制实例须恰好绑定一次，每块占用四个附加方程。待绑定实例为 {pending:?}。"
            ),
        ));
    }
    let mut root_ports = items(plan, "ports")?
        .iter()
        .filter(|p| p["path"] == json!([]) && p["kind"] == "signal" && p["clockId"] == "continuous")
        .map(|p| &p["portId"])
        .collect::<Vec<_>>();
    for (index, link) in links.iter().enumerate() {
        let at = &format!("{ROOT}/{index}");
        let bad = |reason: &str| invalid(at, format!("连续绑定 {}，{reason}。", link["id"]));
        if link.as_object().is_none_or(|o| o.len() != 7) {
            return Err(bad("须指定标识、测量和命令端口及两对电气端子"));
        }
        let id = name(&link["id"], &format!("{at}/id"))?;
        if flat.sources.contains_key(id) {
            return Err(bad("支路标识重复"));
        }
        let input = endpoint(plan, &link["sensePort"], true, &format!("{at}/sensePort"))?;
        let output = endpoint(
            plan,
            &link["commandPort"],
            false,
            &format!("{at}/commandPort"),
        )?;
        let path = &input["path"];
        if output["path"] != *path || !pending.remove(&path.to_string()) {
            return Err(bad("测量和命令必须接入同一个未绑定的连续控制实例"));
        }
        root_ports.retain(|p| **p != link["sensePort"] && **p != link["commandPort"]);
        let same = |v: &&Value| v["path"] == *path;
        let instance = one(
            items(plan, "instances")?.iter().filter(same),
            at,
            "控制实例",
        )?;
        let block = one(items(plan, "blocks")?.iter().filter(same), at, "线性控制块")?;
        if instance["fidelity"] != "L1" || block["clockId"] != "continuous" {
            return Err(bad("须选择 L1 连续控制实例"));
        }
        let ports = items(plan, "ports")?
            .iter()
            .filter(same)
            .collect::<Vec<_>>();
        if ports.len() != 2 {
            return Err(bad("控制实例只允许一对输入输出端口"));
        }
        for (ep, direction) in [(input, "input"), (output, "output")] {
            let port = one(
                ports
                    .iter()
                    .copied()
                    .filter(|p| p["portId"] == ep["portId"]),
                at,
                "控制端口",
            )?;
            voltage(port, direction, at)?;
        }
        let internal = |port: &str| json!({"path":path,"componentId":block["id"],"portId":port});
        let routes = items(plan, "routes")?
            .iter()
            .filter(|r| r["from"]["path"] == *path || r["to"]["path"] == *path)
            .collect::<Vec<_>>();
        let wire_in = json!({"from":input,"to":internal("in")});
        let wire_out = json!({"from":internal("out"),"to":output});
        if routes.len() != 4 || !routes.contains(&&wire_in) || !routes.contains(&&wire_out) {
            return Err(bad(&format!(
                "实例 {path} 的内部接线必须由 {} 直连 {}.in，再由该块 out 直连 {}",
                input["portId"], block["id"], output["portId"]
            )));
        }
        let [a, b, c, d, x] = coefficients(block, instance, at)?;
        for key in ["controlP", "controlN", "p", "n"] {
            let node = link[key]
                .as_str()
                .and_then(|n| flat.nets.get_mut(n))
                .ok_or_else(|| {
                    invalid(
                        &format!("{at}/{key}"),
                        format!("{id}.{key} 必须连接已存在的电路节点。"),
                    )
                })?;
            node.push(format!("{id}.{key}"));
            node.sort();
        }
        if link["p"] == link["n"] || link["controlP"] == link["controlN"] {
            return Err(bad("测量或驱动的两个端子不得短接"));
        }
        let source = one(
            items(plan, "sources")?
                .iter()
                .filter(same)
                .filter(|s| s["kind"] == "block" && s["id"] == block["id"]),
            at,
            "块来源",
        )?;
        let origin = path
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("/");
        flat.sources.insert(
            id.into(),
            json!({"path":origin,"source":source["source"],"pointer":source["pointer"],
            "binding":at,"block":block["id"]}),
        );
        flat.parts.insert(
            id.into(),
            json!({"id":id,"type":"StateSpace","a":a,"b":b,"c":c,"d":d,"initial":x,
            "p":link["p"],"n":link["n"],"controlP":link["controlP"],"controlN":link["controlN"]}),
        );
    }
    if !root_ports.is_empty() {
        return Err(invalid(
            ROOT,
            format!("连续电压端口 {root_ports:?} 缺少测量或命令绑定。"),
        ));
    }
    Ok(())
}
