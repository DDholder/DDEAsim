//! 电源完整性。用改进节点法计算多端口阻抗，复数按 [实部, 虚部] 交换。
use crate::{
    ac::{self, Matrix, Result, blank, error},
    poll,
};
use num_complex::Complex64 as C;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::TAU,
    sync::atomic::AtomicBool,
};
mod link;
pub use link::{Interconnect, eka_output, eka_pdn};
mod step;
mod sweep;
pub use step::*;
pub use sweep::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PdnPort {
    pub name: String,
    pub nodes: [usize; 2],
    pub pads: [String; 2],
}

/// 无电容时 capacitanceF 为 0。偏置表是电压和剩余容量比例的有序数对。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Branch {
    pub name: String,
    pub nodes: [usize; 2],
    pub resistance_ohm: f64,
    pub inductance_h: f64,
    pub capacitance_f: f64,
    #[serde(default)]
    pub mounting_h: f64,
    #[serde(default)]
    pub includes_mounting: bool,
    #[serde(default)]
    pub bias_curve: Vec<[f64; 2]>,
    #[serde(default)]
    pub resistance_alpha_per_k: f64,
    #[serde(default)]
    pub tolerance: f64,
    #[serde(default)]
    pub optional_cost: Option<f64>,
    pub source: String,
}
impl Branch {
    pub fn series(name: &str, nodes: [usize; 2], r: f64, l: f64, c: f64, source: &str) -> Self {
        Self {
            name: name.into(),
            nodes,
            resistance_ohm: r,
            inductance_h: l,
            capacitance_f: c,
            source: source.into(),
            mounting_h: 0.,
            includes_mounting: false,
            bias_curve: vec![],
            resistance_alpha_per_k: 0.,
            tolerance: 0.,
            optional_cost: None,
        }
    }
    fn effective(&self, study: &PdnStudy) -> Result<Self> {
        let mut b = self.clone();
        let bad = |message: &str| error(&self.name, message);
        if [
            self.resistance_ohm,
            self.inductance_h,
            self.capacitance_f,
            self.mounting_h,
        ]
        .iter()
        .any(|x| !x.is_finite() || *x < 0.)
            || self.name.trim().is_empty()
            || self.source.trim().is_empty()
            || !(0.0..1.).contains(&self.tolerance)
            || self
                .optional_cost
                .is_some_and(|v| !v.is_finite() || v < 0. || self.capacitance_f == 0.)
        {
            return Err(bad("支路参数、容差、成本或数据来源无效"));
        }
        if self.includes_mounting && self.mounting_h != 0. {
            return Err(bad("模型已含安装寄生，不能再次串入安装电感"));
        }
        b.inductance_h += self.mounting_h;
        b.mounting_h = 0.;
        b.resistance_ohm *= 1. + (study.temperature_c - 20.) * self.resistance_alpha_per_k;
        if !b.resistance_ohm.is_finite()
            || b.resistance_ohm < 0.
            || !b.inductance_h.is_finite()
            || (b.resistance_ohm == 0. && b.inductance_h == 0. && b.capacitance_f == 0.)
        {
            return Err(bad("支路是理想短路、温度超出适用域或等效值无效"));
        }
        if !b.bias_curve.is_empty() {
            let bias = study
                .bias_v
                .ok_or_else(|| bad("降容模型需要实际直流偏置"))?
                .abs();
            if self.capacitance_f <= 0.
                || b.bias_curve
                    .iter()
                    .any(|[v, k]| !v.is_finite() || *v < 0. || !k.is_finite() || *k <= 0.)
                || b.bias_curve.windows(2).any(|w| w[0][0] >= w[1][0])
            {
                return Err(bad("降容曲线必须按电压严格递增，容量比例必须为正"));
            }
            let pair = b
                .bias_curve
                .windows(2)
                .find(|w| w[0][0] <= bias && bias <= w[1][0])
                .ok_or_else(|| bad("偏置超出电容降额表，禁止外推"))?;
            let [[x, y], [u, v]] = [pair[0], pair[1]];
            b.capacitance_f *= y + (bias - x) * (v - y) / (u - x);
        }
        Ok(b)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetBand {
    pub frequency_hz: [f64; 2],
    pub allowed_v: f64,
    pub delta_a: f64,
}
impl TargetBand {
    pub fn target_ohm(&self) -> Result<f64> {
        let [lo, hi] = self.frequency_hz;
        if [lo, hi, self.allowed_v, self.delta_a]
            .iter()
            .any(|v| !v.is_finite() || *v <= 0.)
            || hi <= lo
            || !(self.allowed_v / self.delta_a).is_normal()
        {
            return Err(error(
                "targets",
                "频带、允许跌落和电流增量必须为正，频带上限须大于下限",
            ));
        }
        Ok(self.allowed_v / self.delta_a)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PdnStudy {
    pub schema_version: u32,
    pub rail: String,
    pub reference_plane: String,
    pub loop_state: String,
    pub bias_v: Option<f64>,
    pub temperature_c: f64,
    pub temperature_range_c: [f64; 2],
    pub model_frequency_hz: [f64; 2],
    pub ports: Vec<PdnPort>,
    pub branches: Vec<Branch>,
    pub targets: Vec<TargetBand>,
    pub points_per_decade: usize,
    #[serde(default)]
    pub max_cost: Option<f64>,
    #[serde(default)]
    pub step: Option<LoadStep>,
    #[serde(default)]
    pub interconnect: Option<Interconnect>,
}
#[derive(Clone)]
struct Circuit {
    interconnect: Option<Interconnect>,
    n: usize,
    ports: Vec<PdnPort>,
    branches: Vec<Branch>,
}

fn valid_pair([a, b]: [usize; 2]) -> bool {
    a != b && a.max(b) <= 48
}
impl PdnStudy {
    pub fn validate(&self) -> Result<()> {
        let [lo, hi] = self.model_frequency_hz;
        let [t0, t1] = self.temperature_range_c;
        if self.schema_version != 1
            || self.rail.trim().is_empty()
            || self.reference_plane.trim().is_empty()
            || self.loop_state.trim().is_empty()
            || !lo.is_finite()
            || lo < 0.
            || !hi.is_finite()
            || lo >= hi
            || self.bias_v.is_some_and(|v| !v.is_finite())
            || !t0.is_finite()
            || !t1.is_finite()
            || t0 <= -273.15
            || !(t0..=t1).contains(&self.temperature_c)
        {
            return Err(error(
                "rail",
                "请确认分析版本、电源轨、参考面、控制状态、偏置、温度与模型频带",
            ));
        }
        if self.targets.is_empty()
            || self.targets.len() > 32
            || !(2..=256).contains(&self.points_per_decade)
            || self.max_cost.is_some_and(|v| !v.is_finite() || v < 0.)
        {
            return Err(error(
                "targets",
                "须提供 1～32 段目标，合理的成本预算与每十倍频 2～256 个采样点",
            ));
        }
        let mut last = None;
        for target in &self.targets {
            target.target_ohm()?;
            let [a, b] = target.frequency_hz;
            if a < lo || b > hi || last.is_some_and(|v| v != a) || b / a > 1e12 {
                return Err(error("targets", "目标区间必须连续、递增且位于模型适用频带"));
            }
            last = Some(b);
        }
        if self.ports.is_empty()
            || self.ports.len() > 8
            || self.branches.is_empty()
            || self.branches.len() > 48
        {
            return Err(error("ports", "仅支持 1～8 个端口和 1～48 个支路"));
        }
        let mut labels = BTreeSet::new();
        for p in &self.ports {
            if !valid_pair(p.nodes)
                || p.name.trim().is_empty()
                || !labels.insert(&p.name)
                || p.pads[0] == p.pads[1]
                || p.pads.iter().any(|s| s.trim().is_empty())
            {
                return Err(error(&p.name, "端口名称重复或缺少独立的测点与回流点"));
            }
        }
        labels.clear();
        let mut fixed = BTreeSet::new();
        for b in &self.branches {
            if !valid_pair(b.nodes) || !labels.insert(&b.name) {
                return Err(error(&b.name, "支路名称重复或端点无效"));
            }
            b.effective(self)?;
            if b.optional_cost.is_none() {
                fixed.extend(b.nodes);
            }
        }
        if let Some(board) = &self.interconnect {
            board.validate(self)?;
            for pair in &board.nodes {
                fixed.extend(pair);
            }
            if board
                .network
                .port_names
                .iter()
                .any(|name| labels.contains(name))
            {
                return Err(error("interconnect", "板上提取端口与已有支路重名"));
            }
        }
        if fixed.iter().copied().ne(0..fixed.len())
            || self
                .ports
                .iter()
                .any(|p| !p.nodes.iter().all(|n| fixed.contains(n)))
            || self
                .branches
                .iter()
                .any(|b| !b.nodes.iter().all(|n| fixed.contains(n)))
        {
            return Err(error(
                "nodes",
                "节点从 0 连续编号，候选焊位和端口均须落在固定网络上",
            ));
        }
        let candidates = self
            .branches
            .iter()
            .filter(|b| b.optional_cost.is_some())
            .count();
        let uncertain = self.branches.iter().filter(|b| b.tolerance > 0.).count();
        let points = (self.targets.last().unwrap().frequency_hz[1]
            / self.targets[0].frequency_hz[0])
            .log10();
        let order = (fixed.len() + self.branches.len()) as f64;
        if candidates + uncertain > 10
            || !points.is_finite()
            || points > 12.
            || (1u64 << (candidates + uncertain)) as f64
                * order.powi(3)
                * self.points_per_decade as f64
                * points.max(1.)
                > 2.0e9
        {
            return Err(error(
                "branches",
                "方案枚举、容差角点与扫频规模超出预算，请缩小网络或候选集",
            ));
        }
        if let Some(step) = &self.step {
            step.validate(self)?;
        }
        Ok(())
    }
    pub fn target_at(&self, f: f64) -> Result<f64> {
        for (i, b) in self.targets.iter().enumerate() {
            if f >= b.frequency_hz[0]
                && (f < b.frequency_hz[1]
                    || (i + 1 == self.targets.len() && f == b.frequency_hz[1]))
            {
                return b.target_ohm();
            }
        }
        Err(error("frequencyHz", "所选频率超出目标频段"))
    }
    fn circuit(&self, mask: usize, corner: Option<usize>) -> Result<Circuit> {
        let mut bits = mask;
        let mut variation = corner.unwrap_or(0);
        let mut branches = vec![];
        for b in &self.branches {
            if b.optional_cost.is_some() {
                let enabled = bits & 1 != 0;
                bits >>= 1;
                if !enabled {
                    continue;
                }
            }
            let mut e = b.effective(self)?;
            if corner.is_some() && e.tolerance > 0. {
                let factor = if variation & 1 == 0 {
                    1. - e.tolerance
                } else {
                    1. + e.tolerance
                };
                variation >>= 1;
                if e.capacitance_f > 0. {
                    e.capacitance_f *= factor;
                } else if e.inductance_h > 0. {
                    e.inductance_h *= factor;
                } else {
                    e.resistance_ohm *= factor;
                }
            }
            branches.push(e);
        }
        let n = branches
            .iter()
            .flat_map(|b| b.nodes)
            .chain(
                self.interconnect
                    .iter()
                    .flat_map(|v| v.nodes.iter().flatten().copied()),
            )
            .max()
            .unwrap_or(0);
        Ok(Circuit {
            interconnect: self.interconnect.clone(),
            n,
            ports: self.ports.clone(),
            branches,
        })
    }
    pub fn response(&self, f: f64, cancel: &AtomicBool) -> Result<PdnPoint> {
        self.validate()?;
        self.circuit(0, None)?.sample(self, f, cancel)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PdnPoint {
    pub frequency_hz: f64,
    pub target_ohm: f64,
    pub z_ohm: Matrix,
    pub currents_a: Vec<C>,
    pub magnitude_ohm: f64,
    pub phase_deg: f64,
    pub margin_db: f64,
    pub condition: f64,
}

impl Circuit {
    fn stamp(&self) -> (Matrix, Matrix) {
        let k = self.n + self.branches.len();
        let total = k + self.interconnect.as_ref().map_or(0, |b| b.nodes.len());
        let mut a = blank(total, total);
        let mut b = blank(total, self.ports.len());
        for (j, port) in self.ports.iter().enumerate() {
            ac::excite(&mut b, j, port.nodes);
        }
        for (i, br) in self.branches.iter().enumerate() {
            ac::stamp(&mut a, self.n + i, br.nodes);
        }
        if let Some(link) = &self.interconnect {
            link.stamp(&mut a, k);
        }
        (a, b)
    }
    fn names(&self) -> impl Iterator<Item = String> + '_ {
        self.branches.iter().map(|b| b.name.clone()).chain(
            self.interconnect
                .iter()
                .flat_map(|b| b.network.port_names.iter().cloned()),
        )
    }
    fn phasor(&self, omega: f64, cancel: &AtomicBool) -> Result<(Matrix, f64)> {
        let (mut a, b) = self.stamp();
        for (i, br) in self.branches.iter().enumerate() {
            let k = self.n + i;
            let reactance = if br.capacitance_f > 0. {
                if omega == 0. {
                    a[k].fill(C::ZERO);
                    a[k][k] = C::ONE;
                    continue;
                }
                omega * br.inductance_h - 1. / (omega * br.capacitance_f)
            } else {
                omega * br.inductance_h
            };
            a[k][k] = -C::new(br.resistance_ohm, reactance);
        }
        if let Some(link) = &self.interconnect {
            link.stamp_frequency(&mut a, self.n + self.branches.len(), omega / TAU)?;
        }
        ac::solve(&a, &b, cancel)
    }
    fn sample(&self, study: &PdnStudy, f: f64, cancel: &AtomicBool) -> Result<PdnPoint> {
        let target = study.target_at(f)?;
        let (x, condition) = self
            .phasor(TAU * f, cancel)
            .map_err(|d| d.at(format!("{f} Hz")))?;
        let z_ohm: Matrix = self
            .ports
            .iter()
            .map(|p| {
                (0..self.ports.len())
                    .map(|col| ac::voltage(&x, col, p.nodes))
                    .collect()
            })
            .collect();
        let z = z_ohm[0][0];
        let magnitude = z.norm();
        let currents_a = x[self.n..].iter().map(|row| row[0]).collect();
        Ok(PdnPoint {
            frequency_hz: f,
            target_ohm: target,
            z_ohm,
            currents_a,
            magnitude_ohm: magnitude,
            phase_deg: z.arg().to_degrees(),
            margin_db: 20. * (target.log10() - magnitude.max(1e-300).log10()),
            condition,
        })
    }
}
