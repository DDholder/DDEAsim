//! 硬件驱动只读取冻结的端口和时钟。所有计数在创建定时器和分配波形前检查。
use super::*;

fn count(v: &Value, name: &str, at: &str) -> Result<u64> {
    v[name]
        .as_u64()
        .filter(|n| *n <= u32::MAX as u64)
        .ok_or_else(|| invalid(&format!("{at}/{name}"), "请输入非负的 32 位整数计数。"))
}

fn pair(period: u64, compare: u64, center: bool, at: &str) -> Result<()> {
    if period < 2 || period > u32::MAX as u64 || (center && !period.is_multiple_of(2)) {
        return Err(invalid(
            at,
            "周期至少为两个计数，中心对齐还要求周期为偶数。",
        ));
    }
    if compare > if center { period / 2 } else { period - 1 } {
        return Err(invalid(at, "硬件比较值量化后超出计数器峰值。"));
    }
    Ok(())
}

impl Joint {
    /// 绑定按实际连线查找。ADC 的结果寄存器和命令发布点只属于本 ISR。
    fn controller(&self, d: &Value, at: &str) -> Result<usize> {
        let routes = items(&self.plan, "routes")?;
        let root = |v: &Value| v["path"].as_array().is_some_and(Vec::is_empty);
        let path = &routes
            .iter()
            .find(|r| root(&r["to"]) && r["to"]["portId"] == d["dutyPort"])
            .ok_or_else(|| invalid(at, "占空比未连接实际控制实例。"))?["from"]["path"];
        if path.as_array().is_none_or(|p| p.len() != 1)
            || items(&self.plan, "tasks")?
                .iter()
                .filter(|t| t["path"] == *path)
                .count()
                != 1
        {
            return Err(invalid(at, "硬件控制实例须恰有一个离散任务。"));
        }
        let adc = &d["adc"]["portId"];
        let measurements = items(&self.bindings, "measurements")?;
        let mut found = false;
        let mut enable = d.get("enablePort").is_none();
        for route in routes {
            let (from, to) = (&route["from"], &route["to"]);
            if to["path"] == *path && root(from) {
                let id = &from["portId"];
                if routes
                    .iter()
                    .any(|r| r["from"] == *from && r["to"]["path"] != *path)
                {
                    return Err(invalid(at, "硬件测量和激励端口不能跨实例共享。"));
                }
                let m = measurements
                    .iter()
                    .find(|m| m["portId"] == *id)
                    .ok_or_else(|| invalid(at, "硬件输入缺少根测量端口。"))?;
                if id == adc && matches!(m["kind"].as_str(), Some("current" | "voltage")) {
                    found = true;
                } else if m["kind"] != "stimulus" || id == adc {
                    return Err(invalid(
                        at,
                        "每个硬件实例仅支持一个电压或电流 ADC，其余输入须为同步锁存的激励。",
                    ));
                }
            } else if from["path"] == *path && root(to) {
                if to["portId"] == d["enablePort"] {
                    enable = true;
                } else if to["portId"] != d["dutyPort"] {
                    return Err(invalid(at, "同一硬件实例不能同时写入其他驱动。"));
                }
            }
        }
        if !found || !enable {
            return Err(invalid(
                at,
                "ADC、占空比、使能须经实际接线连接同一硬件控制实例。",
            ));
        }
        Ok(items(&self.plan, "blocks")?
            .iter()
            .filter(|b| b["path"] == *path)
            .count())
    }

    pub(super) fn hardware(
        &self,
        d: &Value,
        at: &str,
        cycle: u64,
        end: u64,
        period: u64,
        exp: &Value,
    ) -> Result<u64> {
        allowed(
            d,
            &[
                "id",
                "mode",
                "dutyPort",
                "enablePort",
                "initialDuty",
                "frequency",
                "tickSeconds",
                "deadTicks",
                "alignment",
                "loadPoint",
                "lowDrive",
                "adc",
                "isr",
                "periodWrites",
                "protection",
            ],
            at,
        )?;
        if let Some(low) = d.get("lowDrive") {
            key(d, "lowDrive", at)?;
            if low == &d["id"] || items(exp, "faults")?.iter().any(|f| f["drive"] == *low) {
                return Err(invalid(at, "互补输出需要独立低管，故障须绑定驱动主标识。"));
            }
        }
        count(d, "deadTicks", at)?;
        let base = d["tickSeconds"]
            .as_f64()
            .and_then(|t| control_ticks(t).ok())
            .filter(|&v| v > 0 && cycle.is_multiple_of(v))
            .ok_or_else(|| invalid(at, "时基须为正整数皮秒，且能整除初始周期。"))?;
        let center = match d["alignment"].as_str() {
            Some("edge") if d["loadPoint"] == "zero" => false,
            Some("center")
                if matches!(
                    d["loadPoint"].as_str(),
                    Some("zero" | "peak" | "zeroAndPeak")
                ) =>
            {
                true
            }
            _ => {
                return Err(invalid(
                    at,
                    "边沿对齐只在零点装载。中心对齐可选零点、峰值或两者。",
                ));
            }
        };
        let mut shortest = cycle / base;
        let scale = if center { shortest / 2 } else { shortest };
        pair(
            shortest,
            (d["initialDuty"].as_f64().unwrap() * scale as f64).round() as u64,
            center,
            at,
        )?;
        let ticks = end.div_ceil(base);
        let mut previous = None;
        let writes = items(d, "periodWrites")?;
        if writes.len() > 10000 {
            return Err(invalid(at, "变频写入不得超过一万次。"));
        }
        for (index, w) in writes.iter().enumerate() {
            let at = &format!("{at}/periodWrites/{index}");
            allowed(w, &["tick", "periodTicks", "compareTicks"], at)?;
            let t = count(w, "tick", at)?;
            let p = count(w, "periodTicks", at)?;
            pair(p, count(w, "compareTicks", at)?, center, at)?;
            if t >= ticks || previous.is_some_and(|old| old >= t) {
                return Err(invalid(at, "变频写入须按时刻递增，且早于作业终点。"));
            }
            shortest = shortest.min(p);
            previous = Some(t);
        }
        let adc = &d["adc"];
        let port = &format!("{at}/adc");
        allowed(
            adc,
            &[
                "portId",
                "windowTicks",
                "conversionTicks",
                "bits",
                "lower",
                "upper",
                "side",
                "rounding",
            ],
            port,
        )?;
        key(adc, "portId", port)?;
        count(adc, "windowTicks", port)?;
        count(adc, "conversionTicks", port)?;
        if !(1..=32).contains(&count(adc, "bits", port)?)
            || !matches!(adc["side"].as_str(), Some("left" | "right"))
            || !matches!(adc["rounding"].as_str(), Some("nearest" | "floor"))
            || !adc["lower"]
                .as_f64()
                .zip(adc["upper"].as_f64())
                .is_some_and(|(a, b)| a < b && (b - a).is_finite())
        {
            return Err(invalid(
                port,
                "请检查 ADC 位数（1–32）、量程、采样侧和量化方式。",
            ));
        }
        let isr = &d["isr"];
        let irq = &format!("{at}/isr");
        allowed(isr, &["writeDelayTicks", "busy"], irq)?;
        count(isr, "writeDelayTicks", irq)?;
        if !matches!(isr["busy"].as_str(), Some("drop" | "coalesce")) {
            return Err(invalid(irq, "ISR 忙时请选择丢弃或保留最新挂起请求。"));
        }
        let blocks = self.controller(d, at)? as u64;
        let cost = blocks + 20;
        let events = ticks.div_ceil(shortest).saturating_mul(cost);
        if period
            .div_ceil(base)
            .div_ceil(shortest)
            .saturating_add(1)
            .saturating_mul(cost)
            > 8192
        {
            return Err(invalid(at, "单帧外设事件预算超限，请缩短记录间隔。"));
        }
        Ok(ticks.saturating_add(events))
    }

    pub(super) fn protection_inputs(
        bindings: &Value,
        flat: &Flat,
        voltage: &mut impl FnMut(&str, &str) -> Result<()>,
    ) -> Result<()> {
        for (i, d) in items(bindings, "drivers")?.iter().enumerate() {
            let Some(p) = d.get("protection") else {
                continue;
            };
            let at = &format!("/drivers/{i}/protection");
            let mut fields = vec!["kind", "direction", "release", "threshold", "latched"];
            match p["kind"].as_str() {
                Some("current") => {
                    fields.extend(["component", "sign"]);
                    let id = key(p, "component", at)?;
                    if !matches!(p["sign"].as_f64(), Some(1. | -1.))
                        || !flat
                            .parts
                            .get(id)
                            .is_some_and(|v| matches!(v["type"].as_str(), Some("L" | "R")))
                    {
                        return Err(invalid(
                            at,
                            "电流阈值只接受实际 L 或 R 支路，方向为 1 或 −1。",
                        ));
                    }
                }
                Some("voltage") => {
                    fields.extend(["p", "n"]);
                    let (a, b) = (key(p, "p", at)?, key(p, "n", at)?);
                    if a == b {
                        return Err(invalid(at, "比较器的电压两端须为不同节点。"));
                    }
                    voltage(a, b)?;
                }
                _ => return Err(invalid(at, "保护需要电压或电流测点。")),
            }
            allowed(p, &fields, at)?;
            let valid = p["threshold"]
                .as_f64()
                .zip(p["release"].as_f64())
                .is_some_and(|(t, r)| {
                    (p["direction"] == "rising" && r < t) || (p["direction"] == "falling" && r > t)
                });
            if !p["latched"].is_boolean() || !valid {
                return Err(invalid(
                    at,
                    "保护须声明是否锁存，上升触发的释放值须较低，下降触发的释放值须较高。",
                ));
            }
        }
        Ok(())
    }
}
