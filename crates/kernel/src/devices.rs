//! Piecewise-linear switch stamps and same-time active-set resolution.
use crate::{CircuitPlan, Element, Kind, State, from_storage};
use anyhow::{Result, bail, ensure};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Switch,
    Igbt,
    Mosfet,
    Diode,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    /// IGBT 门极已使能，但集射电压未达到导通所需的正向压降。
    Blocking,
    Channel,
    Diode,
}
impl Mode {
    pub(crate) fn toggle(self) -> Self {
        match self {
            Self::Off => Self::Diode,
            Self::Diode => Self::Off,
            Self::Blocking => Self::Channel,
            Self::Channel => Self::Blocking,
        }
    }
}
#[derive(Clone, Debug)]
pub struct Device {
    pub kind: DeviceKind,
    pub id: String,
    pub p: String,
    pub n: String,
    pub on_resistance: f64,
    pub off_conductance: f64,
    /// 二极管正向压降，或 IGBT 导通特性 Vce = Vsat + Ron × Ic 的截距。
    pub forward_voltage: f64,
    pub drive: String,
    pub body_resistance: f64,
}
impl Device {
    pub fn new(kind: DeviceKind, id: &str, p: &str, n: &str, drive: &str) -> Self {
        Self {
            kind,
            id: id.into(),
            p: p.into(),
            n: n.into(),
            drive: drive.into(),
            on_resistance: 0.,
            off_conductance: 0.,
            forward_voltage: 0.,
            body_resistance: 0.,
        }
    }
    fn validate(&self, m: Mode) -> Result<()> {
        ensure!(
            !matches!(
                (self.kind, m),
                (DeviceKind::Switch | DeviceKind::Igbt, Mode::Diode)
                    | (DeviceKind::Diode, Mode::Channel)
                    | (
                        DeviceKind::Switch | DeviceKind::Diode | DeviceKind::Mosfet,
                        Mode::Blocking
                    )
            ),
            "{}: invalid device kind or mode",
            self.id
        );
        for v in [
            self.on_resistance,
            self.off_conductance,
            self.forward_voltage,
            self.body_resistance,
        ] {
            ensure!(
                v.is_finite() && v >= 0.,
                "{}: invalid device parameter",
                self.id
            );
        }
        Ok(())
    }
}
pub type Storage = BTreeMap<String, f64>;
pub type Gates = BTreeMap<String, bool>;
pub type Modes = Vec<Mode>;
#[derive(Clone, Default)]
pub struct Network {
    pub linear: Vec<Element>,
    pub devices: Vec<Device>,
    pub initial: Storage,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Observation {
    pub current: f64,
    pub margin: f64,
}
#[derive(Clone, Copy, Debug)]
pub struct ModeOptions {
    pub voltage_tolerance: f64,
    pub current_tolerance: f64,
    pub max_iterations: usize,
}
impl Default for ModeOptions {
    fn default() -> Self {
        Self {
            voltage_tolerance: 1e-9,
            current_tolerance: 1e-10,
            max_iterations: 32,
        }
    }
}
impl ModeOptions {
    pub(crate) fn tolerance(self, m: Mode) -> f64 {
        if matches!(m, Mode::Off | Mode::Blocking) {
            self.voltage_tolerance
        } else {
            self.current_tolerance
        }
    }
}
pub struct Resolved {
    pub plan: CircuitPlan,
    pub state: State,
    pub modes: Modes,
    pub trace: Vec<Modes>,
}

pub fn assemble(net: &Network, modes: &[Mode]) -> Result<CircuitPlan> {
    ensure!(
        modes.len() == net.devices.len(),
        "device mode count mismatch"
    );
    let mut elements = net.linear.clone();
    let mut names = BTreeSet::new();
    for e in &elements {
        names.extend(
            [
                &e.id,
                &e.p,
                &e.n,
                &e.control_p,
                &e.control_n,
                &e.control_branch,
            ]
            .into_iter()
            .cloned(),
        );
    }
    for d in &net.devices {
        names.extend([d.id.clone(), d.p.clone(), d.n.clone()]);
    }
    for (d, &m) in net.devices.iter().zip(modes) {
        d.validate(m)?;
        if matches!(m, Mode::Off | Mode::Blocking) {
            elements.push(
                Element::new(Kind::VCCS, &d.id, &d.p, &d.n, d.off_conductance)
                    .voltage_control(&d.p, &d.n),
            );
            continue;
        }
        let body = m == Mode::Diode && d.kind == DeviceKind::Mosfet;
        let r = if body {
            d.body_resistance
        } else {
            d.on_resistance
        };
        let drop = if m == Mode::Channel && d.kind != DeviceKind::Igbt {
            0.
        } else if body {
            -d.forward_voltage
        } else {
            d.forward_voltage
        };
        if r == 0. {
            elements.push(Element::new(Kind::Voltage, &d.id, &d.p, &d.n, drop));
            continue;
        }
        // Keep the conducting current as an unknown even for small R. This
        // avoids subtracting two large Norton currents near diode release.
        let mut end = d.n.clone();
        if drop != 0. {
            end = format!("{}:Vf", d.id);
            while !names.insert(end.clone()) {
                end.push('_');
            }
            elements.push(Element::new(Kind::Voltage, &end, &end, &d.n, drop));
        }
        elements.push(Element::new(Kind::CCVS, &d.id, &d.p, &end, r).current_control(&d.id));
    }
    CircuitPlan::new(elements)
}
pub fn observe(plan: &CircuitPlan, state: &State, d: &Device, m: Mode) -> Result<Observation> {
    d.validate(m)?;
    plan.check_state(state)?;
    let sign = if d.kind == DeviceKind::Mosfet {
        -1.
    } else {
        1.
    };
    let (current, margin) = if matches!(m, Mode::Off | Mode::Blocking) {
        let v = |s: &str| -> Result<f64> { Ok(plan.node(s)?.map_or(0., |j| state.x[j])) };
        let voltage = v(&d.p)? - v(&d.n)?;
        (
            d.off_conductance * voltage,
            if d.kind == DeviceKind::Switch || (d.kind == DeviceKind::Igbt && m == Mode::Off) {
                0.
            } else {
                sign * voltage - d.forward_voltage
            },
        )
    } else {
        let i = state.x[plan.branch(&d.id)?];
        (
            i,
            if m == Mode::Diode || d.kind == DeviceKind::Igbt {
                -sign * i
            } else {
                0.
            },
        )
    };
    ensure!(
        current.is_finite() && margin.is_finite(),
        "{}: non-finite device observation",
        d.id
    );
    Ok(Observation { current, margin })
}

pub fn resolve(
    net: &Network,
    storage: &Storage,
    time: f64,
    gates: &Gates,
    seed: Modes,
    options: ModeOptions,
) -> Result<Resolved> {
    resolve_with(net, storage, time, gates, seed, options, |modes| {
        assemble(net, modes)
    })
}

/// 装配可复用，储能约束、当前时刻的独立源和模式一致性必须逐次重新求解。
pub(crate) fn resolve_with(
    net: &Network,
    storage: &Storage,
    time: f64,
    gates: &Gates,
    mut seed: Modes,
    options: ModeOptions,
    mut plan_for: impl FnMut(&[Mode]) -> Result<CircuitPlan>,
) -> Result<Resolved> {
    ensure!(
        options.max_iterations > 0
            && [options.voltage_tolerance, options.current_tolerance]
                .into_iter()
                .all(|x| x.is_finite() && x >= 0.),
        "invalid mode options"
    );
    if seed.is_empty() {
        seed.resize(net.devices.len(), Mode::Off);
    }
    ensure!(seed.len() == net.devices.len(), "seed mode count mismatch");
    let mut free = vec![];
    for (i, d) in net.devices.iter().enumerate() {
        let high = gates.get(&d.drive) == Some(&true);
        if d.kind == DeviceKind::Igbt {
            // 使能只允许 C → E 的正向电流；关断后两个方向都阻断，不引入体二极管。
            if high {
                if seed[i] != Mode::Channel {
                    seed[i] = Mode::Blocking;
                }
                free.push(i);
            } else {
                seed[i] = Mode::Off;
            }
        } else if d.kind != DeviceKind::Diode && high {
            seed[i] = Mode::Channel;
        } else if d.kind == DeviceKind::Switch {
            seed[i] = Mode::Off;
        } else {
            if d.kind == DeviceKind::Mosfet && seed[i] == Mode::Channel {
                seed[i] = Mode::Off;
            }
            free.push(i);
        }
    }
    let (mut trace, mut pending) = (vec![], VecDeque::from([seed]));
    let (mut limited, mut cycle) = (false, false);
    let mut details = String::new();
    let describe = |m: &Modes| {
        net.devices
            .iter()
            .zip(m)
            .map(|(d, v)| format!("{}={v:?}", d.id))
            .collect::<Vec<_>>()
            .join(", ")
    };
    while trace.len() < options.max_iterations {
        let Some(modes) = pending.pop_front() else {
            break;
        };
        trace.push(modes.clone());
        let plan = plan_for(&modes)?;
        let state = match from_storage(&plan, storage, time) {
            Ok(s) => s,
            Err(e) => {
                details += &format!(" [{}] ({e})", describe(&modes));
                // A cutset can leave the open state unsolvable. Explore
                // adjacent diode sets without adding parasitics or time.
                for &i in &free {
                    let mut candidate = modes.clone();
                    candidate[i] = modes[i].toggle();
                    if trace.contains(&candidate) || pending.contains(&candidate) {
                        continue;
                    }
                    if pending.len() >= options.max_iterations - trace.len() {
                        limited = true;
                        break;
                    }
                    pending.push_back(candidate);
                }
                continue;
            }
        };
        let mut next = modes.clone();
        for &i in &free {
            let d = &net.devices[i];
            let margin = observe(&plan, &state, d, modes[i])?.margin;
            if margin <= options.tolerance(modes[i]) {
                continue;
            }
            if next == modes {
                details += &format!(" [{}]", describe(&modes));
            }
            details += &format!(" (trigger {}, residual {margin})", d.id);
            next[i] = modes[i].toggle();
        }
        if next == modes {
            return Ok(Resolved {
                plan,
                state,
                modes,
                trace,
            });
        }
        if trace.contains(&next) {
            cycle = true;
            details += &format!(" -> repeated [{}]", describe(&next));
        } else {
            pending.retain(|m| *m != next);
            pending.push_front(next);
        }
    }
    let reason = if limited || !pending.is_empty() {
        "mode iteration limit"
    } else if cycle {
        "mode cycle"
    } else {
        "no consistent mode"
    };
    bail!("{reason} at t={time}, gates: {gates:?}, mode trace:{details}")
}
