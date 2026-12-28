use super::*;

type Key = (String, String);

impl Scope<'_> {
    fn endpoint(&self, raw: &Value, at: &str, source: bool) -> Result<Key> {
        if raw
            .get("componentId")
            .is_some_and(|id| id.as_str().is_none_or(|s| s.trim().is_empty()))
            || raw.get("instanceId").is_some()
        {
            return Err(self.error(
                "control.schema",
                at,
                None,
                "内部接线须指定有效的组件标识，连接工程端口时请省略组件标识。",
            ));
        }
        let owner = raw
            .get("componentId")
            .map_or(Some(""), Value::as_str)
            .unwrap_or_default();
        let port = raw["portId"].as_str().unwrap_or("");
        let key = (owner.to_owned(), port.to_owned());
        let label = if owner.is_empty() { "本工程" } else { owner };
        let pointer = format!("{at}/portId");
        let Some(definition) = self.terminals.get(&key) else {
            return Err(self.error(
                "connection.port",
                &pointer,
                Some(port),
                &format!("未找到 {label} 的端口 {port}，请重新选择接线端口。"),
            ));
        };
        // 从内部看，工程输入是数据源，工程输出是数据接收端。
        let expected = if source != owner.is_empty() {
            "output"
        } else {
            "input"
        };
        if definition["direction"] != expected {
            return Err(self.error(
                "connection.direction",
                &pointer,
                Some(port),
                &format!("{label} 的端口 {port} 方向不符，请核对信号的发送端和接收端。"),
            ));
        }
        Ok(key)
    }

    pub(super) fn link(&mut self, plan: &mut Plan, link: &Value, at: &str) -> Result<()> {
        let from = self.endpoint(&link["from"], &format!("{at}/from"), true)?;
        let to = self.endpoint(&link["to"], &format!("{at}/to"), false)?;
        let a = &self.terminals[&from];
        let mut b = self.terminals[&to].clone();
        // 只读通道按源记录，不需要把不同单位、时钟的信号转换到同一个任务。
        if let Some(&index) = self.observers.get(&to.0)
            && link.get("transfer").is_none()
            && a["kind"] == "signal"
        {
            for field in ["clockId", "unit", "width", "dtype"] {
                b[field] = a[field].clone();
            }
            if let Some(port) = plan.blocks[index]["ports"]
                .as_array_mut()
                .and_then(|ports| ports.iter_mut().find(|p| p["portId"] == to.1))
            {
                *port = b.clone();
            }
        }
        let error = |code: &str, reason: &str| {
            self.error(
                code,
                &format!("{at}/to/portId"),
                Some(&to.1),
                &format!(
                    "{} 的 {} 接到 {} 的 {}，{reason}。",
                    from.0, from.1, to.0, to.1
                ),
            )
        };
        for (key, code, message) in [
            ("width", "connection.width", "请匹配信号宽度"),
            ("unit", "connection.unit", "请匹配单位"),
            ("dtype", "connection.dtype", "请匹配数据类型"),
            ("kind", "connection.kind", "请匹配信号类别"),
        ] {
            if a[key] != b[key] {
                return Err(error(code, message));
            }
        }
        let mut route = json!({"from":self.address(&from),"to":self.address(&to)});
        if let Some(rule) = link.get("transfer") {
            if !self.legacy && a["clockId"] == b["clockId"] {
                return Err(error(
                    "control.transfer",
                    "同一任务内请直接接线，若需延迟一拍请显式加入单位延时块",
                ));
            }
            let period = |p: &Value| {
                self.clocks
                    .get(p["clockId"].as_str().unwrap())
                    .map_or(0., |c| c.0)
            };
            let (source, target) = (period(a), period(&b));
            let valid = match rule["kind"].as_str() {
                Some("hold") => {
                    source >= target && target > 0. && rule.as_object().unwrap().len() == 1
                }
                Some("decimate") if target > source && source > 0. => {
                    let ratio = target / source;
                    ratio.is_finite()
                        && ratio.round() >= 2.
                        && ratio <= (1_u64 << 53) as f64
                        && (ratio - ratio.round()).abs() <= 4. * f64::EPSILON * ratio
                        && rule["phase"]
                            .as_u64()
                            .is_some_and(|n| n < ratio.round() as u64)
                        && matches!(rule["filter"].as_str(), Some("none" | "boxcar"))
                }
                _ => false,
            };
            if !valid {
                return Err(error(
                    "control.transfer",
                    "请声明有效的保持或整数比抽取相位与滤波方式",
                ));
            }
            route["transfer"] = rule.clone();
        } else if a["clockId"] != b["clockId"] {
            return Err(error("connection.clock", "跨任务接线需显式声明保持或抽取"));
        }
        if self.driven.contains(&to) {
            return Err(error(
                "connection.drivers",
                "该端口已有驱动，请保留一个信号源",
            ));
        }
        self.driven.insert(to);
        plan.sources
            .push(self.source("route", &canonical_json(&route), at));
        plan.routes.push(route);
        Ok(())
    }

    fn address(&self, key: &Key) -> Value {
        let mut address = json!({"path":self.path,"portId":key.1});
        if !key.0.is_empty() {
            address["componentId"] = json!(key.0);
        }
        address
    }

    pub(super) fn check_inputs(&mut self, plan: &mut Plan) -> Result<()> {
        if self.path.is_empty()
            && let Some(values) = self.doc["experiment"].get("inputs")
        {
            let Some(values) = values.as_object() else {
                return Err(self.error(
                    "control.input",
                    "/experiment/inputs",
                    None,
                    "请按输入端口声明外部输入。",
                ));
            };
            for (id, policy) in values {
                let key = (String::new(), id.clone());
                let at = format!(
                    "/experiment/inputs/{}",
                    id.replace('~', "~0").replace('/', "~1")
                );
                let Some(port) = self
                    .terminals
                    .get(&key)
                    .filter(|p| p["direction"] == "input")
                else {
                    return Err(self.error(
                        "connection.port",
                        &at,
                        Some(id),
                        &format!("端口 {id} 不是工程输入，请检查输入来源。"),
                    ));
                };
                let width = port["width"].as_u64().unwrap();
                let valid = |v: &Value| match port["dtype"].as_str() {
                    Some("uint8_t") => v.as_u64().is_some_and(|x| u8::try_from(x).is_ok()),
                    Some("int32_t") => v.as_i64().is_some_and(|x| i32::try_from(x).is_ok()),
                    Some("float") => v.as_f64().is_some_and(|x| (x as f32).is_finite()),
                    _ => v.as_f64().is_some_and(f64::is_finite),
                };
                let initial = &policy["initial"];
                if policy.as_object().is_none_or(|v| v.len() != 1)
                    || !(width == 1 && valid(initial)
                        || initial
                            .as_array()
                            .is_some_and(|a| a.len() as u64 == width && a.iter().all(valid)))
                {
                    return Err(self.error(
                        "control.input",
                        &at,
                        Some(id),
                        &format!("请为端口 {id} 提供宽度为 {width} 的有限初值。"),
                    ));
                }
                if !self.driven.insert(key.clone()) {
                    return Err(self.error(
                        "connection.drivers",
                        &at,
                        Some(id),
                        &format!("端口 {id} 已有连接，请移除重复激励。"),
                    ));
                }
                plan.routes
                    .push(json!({"from":{"initial":initial},"to":self.address(&key)}));
                plan.sources.push(self.source("input", id, &at));
            }
        }
        if self.doc["kind"] == "control" {
            for (i, b) in items(&self.doc["components"]).enumerate() {
                let id = b["id"].as_str().unwrap();
                for (key, p) in self
                    .terminals
                    .range((id.to_owned(), String::new())..)
                    .take_while(|(k, _)| k.0 == id)
                {
                    if !self.driven.contains(key) && p["required"] == true {
                        return Err(self.error(
                            "control.input",
                            &format!("/components/{i}"),
                            Some(&key.1),
                            &format!("控制块 {id} 缺少必需输入 {}，请连接信号。", key.1),
                        ));
                    }
                }
            }
        }
        for (i, p) in items(&self.doc["ports"]).enumerate() {
            let id = p["portId"].as_str().unwrap();
            if (p["direction"] == "input"
                || (self.doc["kind"] == "control" && p["direction"] == "output"))
                && !self.driven.contains(&(String::new(), id.to_owned()))
            {
                return Err(self.error(
                    "control.input",
                    &format!("/ports/{i}/portId"),
                    Some(id),
                    &format!("工程端口 {id} 缺少驱动，请连接信号或声明根输入的初值。"),
                ));
            }
        }
        Ok(())
    }
}
