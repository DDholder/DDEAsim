//! 电热降阶。以已验证的直流电位为坐标，在等电位区间上构造分段线性的校正电位。
//! 每个区间按单元损耗分配并联电导，多个区间串联。常温解逐单元回到原始 I²R，
//! 非均匀升温允许同一电位区间内的电流重分配。该近似不替代温变后的完整电场重剖分。
use super::geometry::{ABSENT, Model};
use super::*;

const BANDS: usize = 64;
fn band(v: f64) -> usize {
    ((v * BANDS as f64).floor() as usize).min(BANDS - 1)
}

#[derive(Clone, Copy)]
struct Sample {
    xy: Point,
    v: f64,
}
impl Sample {
    fn lerp(self, b: Self, voltage: f64) -> Self {
        let a = (voltage - self.v) / (b.v - self.v);
        Self {
            v: voltage,
            xy: std::array::from_fn(|i| self.xy[i] + a * (b.xy[i] - self.xy[i])),
        }
    }
}
fn clip(src: &[Sample], level: f64, above: bool) -> Vec<Sample> {
    let mut out = Vec::with_capacity(5);
    for (i, &a) in src.iter().enumerate() {
        let b = src[(i + 1) % src.len()];
        if (a.v >= level) == above {
            out.push(a);
        }
        if (a.v >= level) != (b.v >= level) {
            out.push(a.lerp(b, level));
        }
    }
    out
}

struct Band {
    /// 瓦数即以参考注流归一化前的功率权重。
    weights: Vec<(usize, f64)>,
    reference_w: f64,
}
pub(super) struct Conductor {
    pub path: usize,
    reference_a: f64,
    bands: Vec<Band>,
}

impl Conductor {
    pub fn build(
        m: &Model,
        src: &CopperLoss<'_>,
        study: &Study,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        let s = src.solution;
        let mesh = src.mesh;
        if s.potential_v.len() != mesh.nodes.len() || !s.potential_v.iter().all(|v| v.is_finite()) {
            return Err(err("potentialV", "温变电阻需要完整的直流节点电位"));
        }
        let mut bins: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); BANDS];
        let n = m.grid.len();
        for (k, (tri, f)) in mesh.triangles.iter().zip(&s.fields).enumerate() {
            if k % 1024 == 0 {
                poll(cancel)?
            }
            if f.loss_density_wpm2 == 0. {
                continue;
            }
            let vertices = tri.nodes.map(|u| Sample {
                xy: mesh.nodes[u],
                v: s.potential_v[u] / s.voltage_drop_v,
            });
            let ids = vertices.map(|p| band(p.v));
            let (lo, hi) = (*ids.iter().min().unwrap(), *ids.iter().max().unwrap());
            let mut integrate = |b: usize, points: [Point; 3]| -> Result<()> {
                m.grid.triangle(points, |i, a| {
                    let u = m.index[i + tri.layer * n];
                    if u != ABSENT && a > 0. {
                        *bins[b].entry(u).or_default() += a * f.loss_density_wpm2;
                    }
                    Ok(())
                })
            };
            if lo == hi {
                integrate(lo, vertices.map(|p| p.xy))?;
                continue;
            }
            for b in lo..=hi {
                let mut polygon = if b == 0 {
                    vertices.to_vec()
                } else {
                    clip(&vertices, b as f64 / BANDS as f64, true)
                };
                if b + 1 < BANDS {
                    polygon = clip(&polygon, (b + 1) as f64 / BANDS as f64, false)
                }
                for j in 2..polygon.len() {
                    integrate(b, [polygon[0].xy, polygon[j - 1].xy, polygon[j].xy])?;
                }
            }
        }
        for (v, wall) in s.vias.iter().zip(&mesh.barrels) {
            if v.loss_w == 0. {
                continue;
            }
            if wall.nodes.iter().any(|&i| i >= mesh.nodes.len()) {
                return Err(err(&v.id, "孔段缺少电位"));
            }
            let [a, b] = v.layers;
            let [v0, v1] = wall.nodes.map(|i| s.potential_v[i] / s.voltage_drop_v);
            let point = |l: usize| (m.z[l] - m.z[a]) / (m.z[b] - m.z[a]);
            for l in a..b {
                let (lo, hi) = (point(l), point(l + 1));
                let mut cuts = vec![lo, hi];
                for j in 1..BANDS {
                    let t = (j as f64 / BANDS as f64 - v0) / (v1 - v0);
                    if t > lo && t < hi {
                        cuts.push(t)
                    }
                }
                cuts.sort_by(f64::total_cmp);
                for pair in cuts.windows(2) {
                    let u = band(v0 + (v1 - v0) * (pair[0] + pair[1]) * 0.5);
                    for &(i, w) in &m.via[&v.id] {
                        for layer in [l, l + 1] {
                            *bins[u].entry(m.index[layer * n + i]).or_default() +=
                                0.5 * w * v.loss_w * (pair[1] - pair[0]);
                        }
                    }
                }
            }
        }
        let bands: Vec<_> = bins
            .into_iter()
            .filter(|w| !w.is_empty())
            .map(|w| Band {
                reference_w: w.values().sum(),
                weights: w.into_iter().collect(),
            })
            .collect();
        let total: f64 = bands.iter().map(|b| b.reference_w).sum();
        if (total / s.copper_loss_w - 1.).abs() > 1e-6 || !positive(total) {
            return Err(err("potentialV", "等电位分段损耗与冻结铜损不一致"));
        }
        Ok(Self {
            path: src.path,
            reference_a: study.paths[src.path].current_a,
            bands,
        })
    }

    /// 返回等效电阻并可将本次试算的实际耗散分摊到相应单元。
    pub fn evaluate(
        &self,
        temperature: Option<&[f64]>,
        ref_c: f64,
        alpha: f64,
        amps: f64,
        mut deposit: Option<&mut [f64]>,
        cancel: &AtomicBool,
    ) -> Result<f64> {
        let scale = |i: usize| {
            let a = temperature.map_or(1., |t| 1. + alpha * (t[i] - ref_c));
            if positive(a) {
                Ok(a)
            } else {
                Err(err("copperCoefficientPerK", "局部铜电阻降至零或负值"))
            }
        };
        let mut r = 0.;
        for band in &self.bands {
            poll(cancel)?;
            let mut conductance = 0.;
            for &(i, w) in &band.weights {
                conductance += w / scale(i)?;
            }
            let ratio = band.reference_w / conductance;
            r += band.reference_w * ratio / self.reference_a.powi(2);
            if let Some(nodes) = deposit.as_mut() {
                let factor = (amps * ratio / self.reference_a).powi(2);
                for &(i, w) in &band.weights {
                    nodes[i] += factor * w / scale(i)?;
                }
            }
        }
        if !positive(r) {
            return Err(err("resistanceOhm", "等效电阻失效，无法提交电气试算"));
        }
        Ok(r)
    }
}

/// 双相同步降压的周期平均模型。门极占比、导通电阻、每周期能量和电感均由工况声明。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PhaseDrive {
    pub switching_hz: f64,
    pub inductance_h: f64,
    pub supply_v: f64,
    pub legs: [Vec<PhasePart>; 2],
    /// 指定两相电感输出端，直流路径从此处出发时计入相应支路。
    pub output_references: [String; 2],
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PhasePart {
    pub reference: String,
    pub resistance_ohm: f64,
    pub duty: f64,
    pub cycle_j: f64,
}

impl PhaseDrive {
    pub fn eka() -> Self {
        Self {
            switching_hz: 250e3,
            inductance_h: 22e-6,
            supply_v: 24.,
            legs: std::array::from_fn(|k| {
                [
                    ("Q", "01", 0.005, 0.5, 2.32e-6),
                    ("Q", "02", 0.004, 0.5, 1.512e-6),
                    ("L", "01", 0.021875, 1., 0.),
                    ("R", "03", 0.01, 0.5, 0.),
                ]
                .into_iter()
                .map(|(p, suffix, resistance_ohm, duty, cycle_j)| PhasePart {
                    reference: format!("{p}{}{suffix}", k + 1),
                    resistance_ohm,
                    duty,
                    cycle_j,
                })
                .collect()
            }),
            output_references: ["L101".into(), "L201".into()],
            source: "EKA 双相周期平均试验，器件电阻与开关能量为演示假设，非厂商标定值".into(),
        }
    }

    pub(super) fn validate(&self, t: &ThermalStudy) -> Result<()> {
        if ![self.switching_hz, self.inductance_h, self.supply_v]
            .into_iter()
            .all(positive)
            || self.legs.iter().any(Vec::is_empty)
            || self.output_references[0] == self.output_references[1]
            || self.output_references.iter().any(|r| r.trim().is_empty())
            || self.source.trim().is_empty()
        {
            return Err(err(
                "phaseDrive",
                "双相驱动缺少输入电压、开关频率、电感、相别或模型依据",
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for part in self.legs.iter().flatten() {
            if !positive(part.resistance_ohm)
                || !positive(part.duty)
                || part.duty > 1.
                || !nonnegative(part.cycle_j)
                || !seen.insert(&part.reference)
                || !t
                    .devices
                    .iter()
                    .any(|d| d.reference == part.reference && d.loss_table.is_none())
            {
                return Err(err(
                    &part.reference,
                    "双相器件参数、参考位号无效或重复使用损耗表",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElectricalState {
    pub time_s: f64,
    pub load_a: f64,
    pub phase_current_a: Option<[f64; 2]>,
    pub phase_rms_a: Option<[f64; 2]>,
    pub phase_resistance_ohm: Option<[f64; 2]>,
    pub resistance_ohm: BTreeMap<String, f64>,
    pub voltage_drop_v: BTreeMap<String, f64>,
    pub cycles: u64,
}

/// 对称电感共用强制总电流。负载阶跃只改变共模，差模电流连续。
/// 精确积分相电流平方，避免在热步跨越电气时间常数时丢失 I²R。
pub(super) fn phase_step(
    d: &PhaseDrive,
    step: &ThermalTrial<'_>,
    r: [f64; 2],
) -> Result<([f64; 2], [f64; 2], [f64; 2])> {
    let previous = if step.start_s == 0. {
        0.
    } else {
        let state: ElectricalState = serde_json::from_value(step.committed.clone())
            .map_err(|_| err("committed", "双相电气检查点无法恢复"))?;
        let p = state
            .phase_current_a
            .ok_or_else(|| err("phaseCurrentA", "双相状态缺少电感电流"))?;
        p[0] - p[1]
    };
    let total = r[0] + r[1];
    let x = (step.end_s - step.start_s) * total / (2. * d.inductance_h);
    if !positive(x) {
        return Err(err("phaseResistanceOhm", "相电阻或时间尺度无效"));
    }
    let initial = 0.5 * (step.load_a + previous);
    let target = step.load_a * r[1] / total;
    let diff = initial - target;
    let decayed = diff * (-x).exp();
    let avg = -(-x).exp_m1() / x;
    let sq = -(-2. * x).exp_m1() / (2. * x);
    let p = [target, step.load_a - target];
    let (mut mean, mut rms) = ([0.; 2], [0.; 2]);
    for j in 0..2 {
        let a = if j == 0 { diff } else { -diff };
        mean[j] = p[j] + a * avg;
        rms[j] = (p[j].powi(2) + 2. * p[j] * a * avg + a.powi(2) * sq)
            .max(0.)
            .sqrt();
    }
    Ok(([p[0] + decayed, p[1] - decayed], mean, rms))
}
