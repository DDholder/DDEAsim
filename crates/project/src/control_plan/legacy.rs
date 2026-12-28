//! 旧电路的实验控制块以局部 ID 顺序引用输入。省略周期时冻结实际采用的记录间隔。
use super::*;

/// 旧版单 PI 模板在父电路中由端口契约隐式连线。单独打开时保留只读投影。
pub(super) fn implicit_pi_template(model: &Value) -> bool {
    if model["kind"] != "control"
        || model.get("experiment").is_some()
        || model.get("controlLinks").is_some()
        || items(&model["connections"]).next().is_some()
        || items(&model["instances"]).next().is_some()
    {
        return false;
    }
    let (Some([pi]), Some([clock]), Some([a, b])) = (
        model["components"].as_array().map(Vec::as_slice),
        model["clocks"].as_array().map(Vec::as_slice),
        model["ports"].as_array().map(Vec::as_slice),
    ) else {
        return false;
    };
    let port = |p: &Value, direction: &str, unit: &str| {
        p["clockId"] == clock["clockId"]
            && p["direction"] == direction
            && p["kind"] == "signal"
            && p["dtype"] == "double"
            && p["width"].as_f64() == Some(1.)
            && p["unit"] == unit
    };
    pi["type"] == "PI"
        && pi["target"].is_number()
        && pi.get("clockId").is_none()
        && ((port(a, "input", "V") && port(b, "output", "1"))
            || (port(b, "input", "V") && port(a, "output", "1")))
}

impl Scope<'_> {
    pub(super) fn legacy_controls(&mut self, plan: &mut Plan, circuit: &Value) -> Result<()> {
        let ids: BTreeSet<_> = items(&circuit["controls"])
            .filter_map(|b| b["id"].as_str())
            .collect();
        for (i, block) in items(&circuit["controls"]).enumerate() {
            let at = format!("/experiment/controls/{i}");
            let id = block["id"].as_str().unwrap();
            let clock = format!("legacy:{id}");
            let period = block
                .get("period")
                .unwrap_or(&circuit["samplePeriod"])
                .as_f64()
                .unwrap_or_default();
            self.clock(plan, &clock, block, &at, period)?;
            let kind = block["type"].as_str().unwrap_or_default();
            let n = items(&block["inputs"]).count();
            let valid = match kind {
                "Constant" => n == 0,
                "Sum" => n > 0,
                "Gain" | "Limit" | "PI" | "PID" | "UnitDelay" | "ZOH" | "StateSpace" => n == 1,
                _ => false,
            };
            if !valid || block.get("inputs").is_some_and(|v| !v.is_array()) {
                return Err(self.error(
                    "control.unsupported",
                    &at,
                    None,
                    &format!("旧控制块 {id} 的类型 {kind} 或输入数量无效，请核对原始声明。"),
                ));
            }
            let mut ports = Vec::new();
            let mut direct = Vec::new();
            for (j, source) in items(&block["inputs"]).enumerate() {
                let port = if kind == "Sum" {
                    format!("in{}", j + 1)
                } else {
                    "in".to_owned()
                };
                let name = source.as_str().unwrap_or_default();
                let from = if ids.contains(name) {
                    json!({"path":self.path,"componentId":name,"portId":"out"})
                } else if items(&circuit["channels"])
                    .chain(items(&circuit["feedbackChannels"]))
                    .any(|c| c["id"] == name && (c["kind"] == "voltage" || c["kind"] == "current"))
                {
                    json!({"path":self.path,"channelId":name})
                } else {
                    return Err(self.error(
                        "connection.port",
                        &format!("{at}/inputs/{j}"),
                        Some(name),
                        &format!("旧控制块 {id} 未找到输入 {name}，请绑定通道或控制块。"),
                    ));
                };
                ports.push(
                    json!({"portId":port,"direction":"input","kind":"signal","dtype":"double",
                    "width":1,"unit":"1","clockId":clock,"required":true}),
                );
                if kind != "UnitDelay"
                    && (kind != "StateSpace" || block["d"].as_f64().unwrap_or_default() != 0.)
                {
                    direct.push(port.clone());
                }
                plan.routes.push(
                    json!({"from":from,"to":{"path":self.path,"componentId":id,"portId":port}}),
                );
                plan.sources
                    .push(self.source("route", id, &format!("{at}/inputs/{j}")));
            }
            ports.push(
                json!({"portId":"out","direction":"output","kind":"signal","dtype":"double",
                "width":1,"unit":"1","clockId":clock,"directInputs":direct}),
            );
            let mut parameters = block.as_object().unwrap().clone();
            for key in ["id", "type", "period", "phase", "inputs"] {
                parameters.remove(key);
            }
            plan.blocks
                .push(json!({"path":self.path,"id":id,"type":kind,"clockId":clock,
                "parameters":parameters,"ports":ports,"stage":"legacy"}));
            plan.sources.push(self.source("block", id, &at));
        }
        Ok(())
    }
}
