//! 每个驱动持有独立的保护状态。比较器只切换阈值和封波请求，死区及实际门极由外设统一提交。
use anyhow::{Context, Result, bail, ensure};
use ddea_kernel::{Direction, Monitor, Threshold, ThresholdHit, Transient};
use serde_json::{Value, json};

#[derive(Clone)]
struct Comparator {
    trip: Threshold,
    release: f64,
    latched: bool,
    blocked: bool,
}

impl Comparator {
    fn active(&self) -> Option<(Direction, f64)> {
        if !self.blocked {
            Some((self.trip.direction, self.trip.threshold))
        } else if self.latched {
            None
        } else {
            let reverse = match self.trip.direction {
                Direction::Rising => Direction::Falling,
                Direction::Falling => Direction::Rising,
            };
            Some((reverse, self.release))
        }
    }
}

#[derive(Default, Clone)]
pub(crate) struct Protection {
    comparators: Vec<Comparator>,
    last_change: Option<f64>,
    iterations: u32,
}

impl Protection {
    pub(crate) fn new(plan: &Value) -> Result<Self> {
        let mut result = Self::default();
        for drive in plan["coupling"]["drivers"].as_array().into_iter().flatten() {
            let Some(p) = drive.get("protection") else {
                continue;
            };
            let id = drive["id"].as_str().context("缺少保护驱动标识。")?;
            let number = |k: &str| {
                p[k].as_f64()
                    .filter(|x| x.is_finite())
                    .with_context(|| format!("驱动 {id} 保护参数 {k} 无效。"))
            };
            let terminal = |k: &str| -> Result<String> {
                let name = p[k].as_str().context("缺少比较器测量端子。")?;
                Ok(if plan["referenceDomains"][name] == name {
                    "0"
                } else {
                    name
                }
                .into())
            };
            let quantity = match p["kind"].as_str() {
                Some("voltage") => Monitor::Voltage {
                    p: terminal("p")?,
                    n: terminal("n")?,
                },
                Some("current") => Monitor::Current {
                    component: p["component"]
                        .as_str()
                        .context("缺少比较器测量支路。")?
                        .into(),
                    sign: number("sign")?,
                },
                _ => bail!("驱动 {id} 的保护量不受支持。"),
            };
            let threshold = number("threshold")?;
            let release = number("release")?;
            let direction = match p["direction"].as_str() {
                Some("rising") if release < threshold => Direction::Rising,
                Some("falling") if release > threshold => Direction::Falling,
                _ => bail!("驱动 {id} 的释放阈值与触发方向不符。"),
            };
            result.comparators.push(Comparator {
                trip: Threshold {
                    id: id.into(),
                    quantity,
                    direction,
                    threshold,
                },
                release,
                latched: p["latched"].as_bool().context("保护锁存配置须为布尔值。")?,
                blocked: false,
            });
        }
        Ok(result)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.comparators.is_empty()
    }

    pub(crate) fn monitors(&self) -> Vec<Threshold> {
        self.comparators
            .iter()
            .filter_map(|c| {
                let (direction, threshold) = c.active()?;
                Some(Threshold {
                    direction,
                    threshold,
                    ..c.trip.clone()
                })
            })
            .collect()
    }

    pub(crate) fn blocked(&self, drive: &str) -> bool {
        self.comparators
            .iter()
            .any(|c| c.trip.id == drive && c.blocked)
    }

    /// 先按根定位结果处理左极限。源项、门极及换流造成的跳变由下一次同刻复查处理。
    pub(crate) fn update(
        &mut self,
        plant: &Transient,
        hits: &[ThresholdHit],
        events: &mut Vec<Value>,
    ) -> Result<bool> {
        let mut changes = Vec::new();
        for (i, c) in self.comparators.iter().enumerate() {
            let Some((direction, threshold)) = c.active() else {
                continue;
            };
            let hit = hits.iter().find(|v| v.id == c.trip.id);
            let (value, tolerance) = if let Some(hit) = hit {
                (hit.left, hit.time_tolerance)
            } else {
                let value = plant.monitor_value(&c.trip.quantity)?;
                let reached = match direction {
                    Direction::Rising => value >= threshold,
                    Direction::Falling => value <= threshold,
                };
                if !reached {
                    continue;
                }
                (value, 0.)
            };
            let (quantity, unit) = match c.trip.quantity {
                Monitor::Current { .. } => ("current", "A"),
                Monitor::Voltage { .. } => ("voltage", "V"),
            };
            changes.push((i,json!({
                "source":format!("protection.{}",c.trip.id),"kind":"protection","eventTime":plant.time(),
                "left":u8::from(c.blocked),"right":u8::from(!c.blocked),"quantity":quantity,
                "unit":unit,"value":value,"threshold":threshold,"timeTolerance":tolerance
            })));
        }
        if changes.is_empty() {
            return Ok(false);
        }
        let count = if self.last_change == Some(plant.time()) {
            self.iterations + 1
        } else {
            1
        };
        ensure!(
            count <= 32,
            "时刻 {} s 保护动作未稳定，驱动 {} 的同刻翻转已达 32 次，请检查回差及测量接线。",
            plant.time(),
            self.comparators[changes[0].0].trip.id
        );
        self.iterations = count;
        self.last_change = Some(plant.time());
        for (i, event) in changes {
            self.comparators[i].blocked = !self.comparators[i].blocked;
            events.push(event);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ddea_kernel::{Element, Gates, Kind, Network};

    #[test]
    fn uc21_same_time_chatter_is_bounded_without_publishing_the_failed_change() -> Result<()> {
        let net = Network {
            linear: vec![Element::new(Kind::Voltage, "test", "a", "0", 0.)],
            ..Default::default()
        };
        let mut plant = Transient::new(net, Default::default())?;
        let mut bank = Protection::new(&json!({
            "referenceDomains":{"0":"0","a":"0"},
            "coupling":{"drivers":[{"id":"gate","protection":{"kind":"voltage","p":"a","n":"0",
                "direction":"rising","threshold":1.,"release":0.5,"latched":false}}]}
        }))?;
        let mut events = Vec::new();
        for k in 0..32 {
            let high = k % 2 == 0;
            plant.set_values([("test", Kind::Voltage, f64::from(high))])?;
            assert!(bank.update(&plant, &[], &mut events)?);
            assert_eq!(bank.blocked("gate"), high);
            assert!(!bank.update(&plant, &[], &mut events)?);
        }
        plant.set_values([("test", Kind::Voltage, 1.)])?;
        assert!(bank.update(&plant, &[], &mut events).is_err());
        assert!(!bank.blocked("gate"));
        assert_eq!(events.len(), 32);
        plant.advance(1e-6, &Gates::new())?;
        assert!(bank.update(&plant, &[], &mut events)?);
        assert_eq!(events.len(), 33);
        Ok(())
    }
}
