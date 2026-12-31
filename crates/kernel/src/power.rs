//! 按求解器接受的子步积分。开关、源阶跃和换流两侧分别取值，不跨越跳变插值。
use crate::{DeviceKind, Kind, Mode, Network, Resolved, State, observe};
use anyhow::{Result, ensure};
use std::collections::BTreeMap;

/// 统计实际执行的观测运算，便于检查接线变化是否引入额外开销。
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct MeasurementWork {
    pub currents: usize,
    pub capacitor_derivatives: usize,
    pub terminal_power: usize,
    pub energy_steps: usize,
    pub analysis_steps: usize,
}

#[derive(Clone, Default)]
pub(crate) struct TerminalEnergy {
    pub ports: BTreeMap<String, (String, String, String)>,
    pub joules: BTreeMap<String, Joules>,
}

/// 按接受步累积带符号的能量。Neumaier 补偿也覆盖回馈电能大于当前净值的情况。
#[derive(Clone, Copy, Default)]
pub(crate) struct Joules {
    sum: f64,
    correction: f64,
}

impl Joules {
    pub(crate) fn add(&mut self, delta: f64) {
        let next = self.sum + delta;
        self.correction += if self.sum.abs() >= delta.abs() {
            (self.sum - next) + delta
        } else {
            (delta - next) + self.sum
        };
        self.sum = next;
    }

    pub(crate) fn total(&self) -> f64 {
        self.sum + self.correction
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub struct PowerReading {
    pub watts: f64,
    pub joules: f64,
}

#[derive(Default, Debug)]
pub struct ComponentPower {
    /// 电源从内部电动势向外供电为正，吸收电能时为负。
    pub supplied: PowerReading,
    /// 电阻发热、器件导通和漏电损耗，不含电磁储能变化。
    pub dissipated: PowerReading,
}

#[derive(Clone)]
pub(crate) struct Meter {
    // 拓扑不变，调阻与驱动切换均不改变原始支路的排列。
    joules: Vec<Joules>,
}

impl Meter {
    pub fn new(net: &Network) -> Self {
        Self {
            joules: vec![Joules::default(); net.linear.len() + net.devices.len()],
        }
    }

    pub fn integrate(
        &mut self,
        net: &Network,
        point: &Resolved,
        start: &State,
        mid: &State,
        end: &State,
    ) -> Result<()> {
        let h = (end.time - start.time) / 6.;
        for (state, weight) in [(start, h), (mid, 4. * h), (end, h)] {
            visit(net, point, state, |i, _, _, watts| {
                self.joules[i].add(weight * watts);
            })?;
        }
        ensure!(
            self.joules.iter().all(|x| x.total().is_finite()),
            "支路累计能量超出数值范围。"
        );
        Ok(())
    }

    pub fn readings(
        &self,
        net: &Network,
        point: &Resolved,
    ) -> Result<BTreeMap<String, ComponentPower>> {
        let mut result = BTreeMap::<String, ComponentPower>::new();
        visit(net, point, &point.state, |i, id, supply, watts| {
            // 内部支路以 /类别/原始标识 命名，原始标识可含实例路径。
            let owner = id
                .strip_prefix('/')
                .and_then(|s| s.split_once('/'))
                .map_or(id, |(_, name)| name);
            let part = result.entry(owner.to_owned()).or_default();
            let value = if supply {
                &mut part.supplied
            } else {
                &mut part.dissipated
            };
            value.watts += watts;
            value.joules += self.joules[i].total();
        })?;
        Ok(result)
    }
}

fn visit(
    net: &Network,
    point: &Resolved,
    state: &State,
    mut emit: impl FnMut(usize, &str, bool, f64),
) -> Result<()> {
    let plan = &point.plan;
    let v = |node: &str| -> Result<f64> { Ok(plan.node(node)?.map_or(0., |j| state.x[j])) };
    for (i, e) in net.linear.iter().enumerate() {
        // 连续控制块的状态方程只用于建模，输出端两段受控电压源才参与供能。
        if e.kind == Kind::Mutual
            || e.id.starts_with("/a/")
            || e.id.starts_with("/b/")
            || (e.kind == Kind::C && e.id.starts_with("/state/"))
        {
            continue;
        }
        let volts = v(&e.p)? - v(&e.n)?;
        let (supply, watts) = match e.kind {
            Kind::L | Kind::C => (false, 0.),
            Kind::R => (false, volts * (volts / e.value_at(state.time)?)),
            Kind::Current => (true, -volts * e.value_at(state.time)?),
            Kind::VCCS => (
                true,
                -volts * ((v(&e.control_p)? - v(&e.control_n)?) * e.value),
            ),
            Kind::CCCS => (
                true,
                -volts * (state.x[plan.branch(&e.control_branch)?] * e.value),
            ),
            Kind::Voltage | Kind::VCVS | Kind::CCVS => {
                (true, -volts * state.x[plan.branch(&e.id)?])
            }
            Kind::Mutual => continue,
        };
        ensure!(watts.is_finite(), "{} 的功率超出数值范围。", e.id);
        emit(i, &e.id, supply, watts);
    }
    for (i, d) in net.devices.iter().enumerate() {
        let mode = point.modes[i];
        let amps = observe(plan, state, d, mode)?.current;
        // 导通电流是独立未知量。按盖章方程计算器件压降，避免大共模下两端电位相减丢失小压降。
        // 外接功率表仍使用实际接线两端的电压，可跨越多个元件。
        let drop = match mode {
            Mode::Off | Mode::Blocking => v(&d.p)? - v(&d.n)?,
            Mode::Diode if d.kind == DeviceKind::Mosfet => {
                d.body_resistance * amps - d.forward_voltage
            }
            Mode::Diode => d.on_resistance * amps + d.forward_voltage,
            Mode::Channel if d.kind == DeviceKind::Igbt => {
                d.on_resistance * amps + d.forward_voltage
            }
            Mode::Channel => d.on_resistance * amps,
        };
        let watts = drop * amps;
        ensure!(watts.is_finite(), "{} 的损耗超出数值范围。", d.id);
        emit(net.linear.len() + i, &d.id, false, watts.max(0.));
    }
    Ok(())
}
