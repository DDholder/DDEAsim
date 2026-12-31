//! 控制量只改变支路参数。器件状态通过已求解节点的差分电压判定。
use super::*;
use ddea_kernel::{Direction, Monitor, Network, Threshold, ThresholdHit};
use ddea_project::ControlSource;
use std::sync::Arc;

pub(super) fn gate_threshold(part: &Value) -> f64 {
    part["thresholdVoltage"].as_f64().unwrap_or(5.)
}

struct Sensor {
    device: String,
    quantity: Monitor,
    threshold: f64,
    root: String,
}

enum Input {
    Pwm { high: f64, low: f64 },
    Signal,
}

struct Branch {
    id: String,
    source: String,
    kind: Kind,
    input: Input,
    applied: f64,
}

impl Branch {
    fn value(&self, time: f64, gates: &Gates, outputs: &Storage) -> Result<f64> {
        let id = &self.id;
        let source = &self.source;
        let value = match self.input {
            Input::Pwm { high, low } => {
                if gates.get(source) == Some(&true) {
                    high
                } else {
                    low
                }
            }
            Input::Signal => *outputs
                .get(source)
                .with_context(|| format!("支路 {id} 的控制信号 {source} 没有输出。"))?,
        };
        ensure!(
            value.is_finite(),
            "时刻 {time} s，支路 {id} 的控制信号 {source} 不是有限值。"
        );
        ensure!(
            self.kind != Kind::R || (value > 0. && value.recip().is_finite()),
            "时刻 {time} s，可变电阻 {id} 的输入 {source} 给出无效阻值 {value} Ω，阻值须为正且电导有限。"
        );
        Ok(value)
    }
}

/// 调制器输出与器件导通许可分开保存。只有后者会提交给内核的模式求解器。
#[derive(Default)]
pub(super) struct Electrical {
    branches: Vec<Branch>,
    sensors: Vec<Sensor>,
    modes: Gates,
    logic_inputs: Vec<String>,
    dynamic: bool,
}

impl Electrical {
    pub fn new(plan: &Value, net: &mut Network, gates: &Gates, outputs: &Storage) -> Result<Self> {
        let mut result = Self {
            dynamic: net
                .linear
                .iter()
                .any(|e| matches!(e.kind, Kind::L | Kind::C) || e.signal.is_some()),
            ..Default::default()
        };
        let node = |s: &str| {
            if plan["referenceDomains"][s] == s {
                "0".into()
            } else {
                s.to_owned()
            }
        };
        for part in plan["components"].as_array().unwrap() {
            let id = part["id"].as_str().context("元件缺少标识。")?;
            if let Some(input) = part["drive"].as_str() {
                result.logic_inputs.push(input.into());
            }
            if let Some(g) = part["gate"].as_str() {
                let p = node(g);
                let n = node(part["n"].as_str().context("开关缺少参考端。")?);
                // 同网差分恒为零，内核模式保持关闭，无需注册连续事件。
                if p != n {
                    result.sensors.push(Sensor {
                        device: id.into(),
                        quantity: Monitor::Voltage { p, n },
                        threshold: gate_threshold(part),
                        root: format!("/gate/{id}"),
                    });
                }
                result.modes.insert(id.into(), false);
            }
            let (source, input) = if let Some(pwm) = part["pwmDrive"].as_str() {
                (
                    pwm,
                    Input::Pwm {
                        high: part["value"].as_f64().context("PWM 缺少高电平。")?,
                        low: part["lowVoltage"].as_f64().unwrap_or(0.),
                    },
                )
            } else if let Some(signal) = part["signalControl"].as_str() {
                (signal, Input::Signal)
            } else {
                continue;
            };
            let element = net
                .linear
                .iter_mut()
                .find(|e| e.id == id)
                .with_context(|| format!("控制信号 {source} 找不到支路 {id}。"))?;
            if matches!(input, Input::Signal)
                && let Some(raw) = plan["controls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|b| b["id"] == source && controls::continuous_source(b))
            {
                // 连续波形由每个 TR-BDF2 阶段在自身的物理时刻求值，
                // 不能再按记录时钟或控制拍对这条支路做零阶保持。
                let wave = ControlSource::parse(&raw["source"], &format!("/controls/{source}"))?;
                let initial = wave.sample(0.)?;
                ensure!(
                    element.kind != Kind::R || (initial > 0. && initial.recip().is_finite()),
                    "时刻 0 s，可变电阻 {id} 的输入 {source} 给出无效阻值 {initial} Ω。"
                );
                element.value = initial;
                element.signal_id = Some(source.into());
                element.signal = Some(Arc::new(move |t| wave.sample(t).unwrap_or(f64::NAN)));
                result.dynamic = true;
                continue;
            }
            let mut branch = Branch {
                id: id.into(),
                source: source.into(),
                kind: element.kind,
                input,
                applied: element.value,
            };
            // 在第一次求解前写入激励，避免短暂求解错误的理想源约束。
            // 组合控制块的输出需等零时刻预解后才有值。
            if element.kind != Kind::R || outputs.get(source).is_some_and(|r| *r > 0.) {
                branch.applied = branch.value(0., gates, outputs)?;
                element.value = branch.applied;
            }
            result.branches.push(branch);
        }
        result.seed(&net.linear, &net.initial);
        Ok(result)
    }

    // 由理想电压源和电容初值给出的约束构造首轮模式。先假定全部关闭
    // 可能人为切断有初始电流的支路。首轮之后仍统一读取 MNA 解进行复核。
    fn seed(&mut self, linear: &[ddea_kernel::Element], initial: &Storage) {
        if self.sensors.is_empty() {
            return;
        }
        let mut adjacency: BTreeMap<&str, Vec<(&str, f64)>> = BTreeMap::new();
        for element in linear {
            let v = match element.kind {
                Kind::Voltage => element.value,
                Kind::C => initial[&element.id],
                _ => continue,
            };
            adjacency
                .entry(&element.p)
                .or_default()
                .push((&element.n, -v));
            adjacency
                .entry(&element.n)
                .or_default()
                .push((&element.p, v));
        }
        let mut relative = BTreeMap::new();
        for &root in adjacency.keys() {
            if relative.contains_key(root) {
                continue;
            }
            let mut stack = vec![(root, 0.)];
            while let Some((id, voltage)) = stack.pop() {
                if relative.contains_key(id) {
                    continue;
                }
                relative.insert(id, (root, voltage));
                stack.extend(adjacency[id].iter().map(|&(to, dv)| (to, voltage + dv)));
            }
        }
        for sensor in &self.sensors {
            if let Monitor::Voltage { p, n } = &sensor.quantity
                && let (Some((a, left)), Some((b, right))) =
                    (relative.get(p.as_str()), relative.get(n.as_str()))
                && a == b
            {
                self.modes
                    .insert(sensor.device.clone(), left - right > sensor.threshold);
            }
        }
    }

    pub fn active(&self) -> bool {
        !self.branches.is_empty() || !self.modes.is_empty()
    }

    pub fn monitors(&self, plant: &Transient, monitors: &mut Vec<Threshold>) -> Result<()> {
        // 纯代数网络只有源项改变时才可能跨越阈值，由同刻重判处理。
        if !self.dynamic {
            return Ok(());
        }
        for sensor in &self.sensors {
            let on = self.modes[&sensor.device];
            let v = plant.monitor_value(&sensor.quantity)?;
            // 已消费的根可能正好落在阈值上。按根定位器的浮点舍入精度
            // 从另一侧重新布防，避免将恒值输入当成一次新穿越。
            let ulps = 128. * f64::EPSILON * v.abs().max(1.);
            let threshold = if on && v <= sensor.threshold + ulps {
                v - ulps
            } else if !on && v >= sensor.threshold - ulps {
                v + ulps
            } else {
                sensor.threshold
            };
            monitors.push(Threshold {
                id: sensor.root.clone(),
                quantity: sensor.quantity.clone(),
                direction: if on {
                    Direction::Falling
                } else {
                    Direction::Rising
                },
                threshold,
            });
        }
        Ok(())
    }

    pub fn plant_gates<'a>(&'a self, gates: &'a Gates) -> &'a Gates {
        if self.active() { &self.modes } else { gates }
    }

    pub fn update(
        &mut self,
        plant: &mut Transient,
        gates: &Gates,
        outputs: &Storage,
        events: &mut Vec<Value>,
    ) -> Result<()> {
        let mut changed = Vec::new();
        for b in &mut self.branches {
            let value = b.value(plant.time(), gates, outputs)?;
            if b.applied != value {
                // PWM 的边沿由门极日志记录。这里仅记录离散受控支路的实际变化。
                if matches!(b.input, Input::Signal) {
                    let mut change = event(&b.id, plant.time(), b.applied, value);
                    change["unit"] = match b.kind {
                        Kind::R => "Ω",
                        Kind::Voltage => "V",
                        Kind::Current => "A",
                        _ => unreachable!("受控支路只能是电源或电阻"),
                    }
                    .into();
                    events.push(change);
                }
                b.applied = value;
                changed.push((b.id.as_str(), b.kind, value));
            }
        }
        if !changed.is_empty() {
            plant.set_values(changed)?;
        }
        Ok(())
    }

    /// 相同物理时刻只改拓扑，不积分。多个器件先一起取样再一起换流。
    pub fn settle(
        &mut self,
        plant: &mut Transient,
        gates: &mut Gates,
        hits: &[ThresholdHit],
    ) -> Result<()> {
        let t = plant.time();
        if !self.active() {
            return plant.advance(t, gates);
        }
        let mut affected = String::new();
        if !self.logic_inputs.is_empty() {
            for id in &self.logic_inputs {
                self.modes.insert(id.clone(), gates.get(id) == Some(&true));
            }
            plant.advance(t, &self.modes)?;
        }
        let mut transitions = BTreeMap::new();
        for s in &self.sensors {
            if let Some(hit) = hits.iter().find(|h| h.id == s.root) {
                transitions.insert(&s.device, (hit.left, !self.modes[&s.device]));
            }
        }
        for _ in 0..32 {
            let mut changed = false;
            for sensor in &self.sensors {
                let id = &sensor.device;
                let v = plant
                    .monitor_value(&sensor.quantity)
                    .with_context(|| format!("器件 {id} 的栅极或参考端没有确定电位。"))?;
                let high = match transitions.get(id) {
                    Some(&(left, high))
                        if (v - left).abs() <= 64. * f64::EPSILON * v.abs().max(1.) =>
                    {
                        high
                    }
                    _ => v > sensor.threshold,
                };
                if self.modes[id] != high {
                    self.modes.insert(id.clone(), high);
                    affected.clone_from(id);
                    changed = true;
                }
            }
            if !changed {
                gates.extend(self.modes.clone());
                return Ok(());
            }
            plant.advance(t, &self.modes)?;
        }
        anyhow::bail!(
            "时刻 {t} s，器件 {affected} 的栅极判定与电气换流在同刻反复翻转，请检查栅极回路。"
        )
    }
}
