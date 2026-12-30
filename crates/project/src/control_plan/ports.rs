use super::*;
use crate::validation::{UNITS, normalize_unit};

impl Scope<'_> {
    pub(super) fn interfaces(&mut self, plan: &mut Plan) -> Result<()> {
        for (i, raw) in items(&self.doc["ports"]).enumerate() {
            let id = raw["portId"].as_str().unwrap();
            if raw["width"].as_u64().unwrap() > crate::MAX_CONNECTIONS as u64 {
                return Err(self.error(
                    "control.limit",
                    &format!("/ports/{i}/width"),
                    Some(id),
                    &format!("端口 {id} 的向量宽度超过结构预算，请减少通道。"),
                ));
            }
            let mut port = raw.clone();
            port.as_object_mut().unwrap().retain(|k, _| {
                matches!(
                    k.as_str(),
                    "portId"
                        | "direction"
                        | "kind"
                        | "dtype"
                        | "width"
                        | "unit"
                        | "clockId"
                        | "directInputs"
                )
            });
            port["unit"] = normalize_unit(raw["unit"].as_str().unwrap()).into();
            if let Some(direct) = port.get_mut("directInputs").and_then(Value::as_array_mut) {
                direct.sort_by_cached_key(|v| v.as_str().unwrap().to_owned());
            }
            self.terminals
                .insert((String::new(), id.to_owned()), port.clone());
            port["path"] = json!(self.path);
            plan.ports.push(port);
            plan.sources
                .push(self.source("port", id, &format!("/ports/{i}")));
        }
        Ok(())
    }

    pub(super) fn block_ports(
        &self,
        block: &Value,
        cap: &Value,
        clock: &str,
        at: &str,
    ) -> Result<Vec<Value>> {
        let block_id = block["id"].as_str().unwrap();
        let kind = block["type"].as_str().unwrap();
        let bad = |id: &str, msg: &str| {
            self.error(
                "control.port",
                at,
                Some(id),
                &format!("控制块 {block_id} 的端口 {id} {msg}。"),
            )
        };
        let mut declarations = BTreeMap::new();
        if block.get("ports").is_some_and(|a| !a.is_array()) {
            return Err(bad("", "须以数组声明"));
        }
        for p in items(&block["ports"]) {
            let id = p["portId"].as_str().unwrap_or("");
            if id.is_empty() || declarations.insert(id, p).is_some() {
                return Err(bad(id, "缺少标识或重复"));
            }
        }
        let native = kind == "CBlock";
        let dynamic_spec;
        let spec = if kind == "Scope" && block.get("inputCount").is_some() {
            let count = block["inputCount"]
                .as_u64()
                .filter(|n| (1..=256).contains(n))
                .ok_or_else(|| bad("inputCount", "数量须为 1 至 256 的整数"))?;
            let inputs: Vec<_> = (1..=count).map(|n| format!("in{n}")).collect();
            dynamic_spec = json!({"inputs":[],"optionalInputs":inputs,"outputs":[]});
            &dynamic_spec
        } else if kind == "Sum" {
            let mut count = 4usize;
            if let Some(signs) = block.get("signs").and_then(Value::as_array) {
                count = count.max(signs.len().min(256));
            }
            if let Some(weights) = block.get("weights").and_then(Value::as_object) {
                for key in weights.keys() {
                    if let Some(n) = key
                        .strip_prefix("in")
                        .filter(|s| !s.starts_with('0'))
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|n| (1..=256).contains(n))
                    {
                        count = count.max(n);
                    }
                }
            }
            let optional: Vec<_> = (3..=count).map(|n| format!("in{n}")).collect();
            dynamic_spec =
                json!({"inputs":["in1","in2"],"optionalInputs":optional,"outputs":["out"]});
            &dynamic_spec
        } else if native {
            &block["cblock"]
        } else {
            cap
        };
        let mut ids = BTreeSet::new();
        if native
            && items(&spec["inputs"])
                .count()
                .max(1)
                .saturating_mul(items(&spec["outputs"]).count().max(1))
                > crate::MAX_CONNECTIONS
        {
            return Err(bad("", "输入输出依赖数量超出结构预算"));
        }
        let mut ports = Vec::<Value>::new();
        for (field, direction, required) in [
            ("inputs", "input", true),
            ("optionalInputs", "input", false),
            ("outputs", "output", false),
        ] {
            if native && field == "optionalInputs" {
                continue;
            }
            if !spec[field].is_array() {
                return Err(bad(field, "缺少端口数组"));
            }
            for item in items(&spec[field]) {
                let id = if native {
                    item["id"].as_str()
                } else {
                    item.as_str()
                }
                .unwrap_or("");
                if id.trim().is_empty() || id.contains(char::is_control) || !ids.insert(id) {
                    return Err(bad(id, "缺少标识或重复"));
                }
                let descriptor = declarations.remove(id).unwrap_or(&Value::Null);
                let attribute = |name: &str| {
                    descriptor
                        .get(name)
                        .or_else(|| item.get(name))
                        .or_else(|| block.get(name))
                };
                let trigger = id == "trig" && !native;
                let class = descriptor.get("kind").map_or(
                    Some(if trigger { "trigger" } else { "signal" }),
                    Value::as_str,
                );
                let dtype = attribute("dtype").map_or(Some("double"), Value::as_str);
                let width = attribute("width").map_or(Some(1), Value::as_u64);
                let default_unit = match (kind, id) {
                    ("Clock", "out") => "s",
                    ("BuckAveragePlant", "vout") => "V",
                    _ => "1",
                };
                let unit = normalize_unit(
                    attribute("unit").map_or(default_unit, |v| v.as_str().unwrap_or("")),
                );
                if !self.legacy
                    && clock != "continuous"
                    && kind == "BuckAveragePlant"
                    && unit != default_unit
                {
                    return Err(bad(id, "须将占空比设为无量纲 1，输出电压设为 V"));
                }
                if descriptor.get("direction").is_some_and(|d| d != direction)
                    || descriptor.get("clockId").is_some_and(|d| d != clock)
                    || class != Some(if trigger { "trigger" } else { "signal" })
                    || !matches!(dtype, Some("double" | "float" | "int32_t" | "uint8_t"))
                    || !width.is_some_and(|n| (1..=crate::MAX_CONNECTIONS as u64).contains(&n))
                    || !UNITS.contains(&unit)
                    || (native
                        && ["width", "dtype", "unit"].iter().any(|k| {
                            item.get(k).is_some()
                                && descriptor.get(k).is_some_and(|v| v != &item[*k])
                        }))
                {
                    return Err(bad(id, "方向、时钟、信号类别、类型、宽度或单位与声明不符"));
                }
                let mut p = json!({"portId":id,"direction":direction,"clockId":clock,"kind":class,
                    "unit":unit,"width":width,"dtype":dtype,"required":required});
                if direction == "output" {
                    let mut direct = vec![];
                    if has_feedthrough(block, &self.instance.effective.parameters, self.legacy) {
                        direct.extend(
                            ports
                                .iter()
                                .filter(|p| p["direction"] == "input")
                                .map(|p| p["portId"].clone()),
                        );
                    }
                    p["directInputs"] = direct.into();
                }
                ports.push(p);
            }
        }
        if let Some(id) = declarations.keys().next() {
            return Err(bad(id, "不在能力目录中"));
        }
        Ok(ports)
    }
}

// 只描述瞬时输出依赖。D=0 仍保留输入路由，后续计算状态导数时使用。
fn has_feedthrough(block: &Value, parameters: &BTreeMap<String, f64>, legacy: bool) -> bool {
    fn nonzero(value: &Value) -> bool {
        match value {
            Value::Array(row) => row.iter().any(nonzero),
            _ => value.as_f64().is_none_or(|v| v != 0.),
        }
    }
    // Tustin 可能把状态通道变成离散直通项。结构检查保守保留依赖，执行层用实际离散 D 判环。
    let bilinear =
        !legacy && block["clockId"] != "continuous" && block["method"]["kind"] == "tustin";
    match block["type"].as_str() {
        // 保持器在本任务触发时读取本拍输入，只有拍间才沿用上次发布值。
        Some("UnitDelay" | "BuckAveragePlant") => false,
        Some("StateSpace") => {
            (bilinear && nonzero(&block["b"]) && nonzero(&block["c"]))
                || ["d", "D"].iter().any(|key| {
                    block.get(key).is_some_and(|d| {
                        parameters
                            .get(*key)
                            .map_or_else(|| nonzero(d), |v| *v != 0.)
                    })
                })
        }
        Some("TransferFn" | "TransferFunction") => {
            let num = block.get("num").unwrap_or(&block["numerator"]);
            let den = block.get("den").unwrap_or(&block["denominator"]);
            (bilinear && nonzero(num))
                || items(num).skip_while(|x| !nonzero(x)).count() >= items(den).count()
        }
        _ => true,
    }
}
