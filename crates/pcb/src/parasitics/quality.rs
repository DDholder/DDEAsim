use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quality {
    pub full_order: usize,
    pub reduced_order: usize,
    pub max_magnitude_error: f64,
    pub max_phase_error_deg: f64,
    pub worst_frequency_hz: f64,
    pub held_out_hz: Vec<f64>,
    pub relative_asymmetry: f64,
    pub positive_real: bool,
    pub reduced: bool,
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Difference {
    pub max_magnitude_change: f64,
    pub max_phase_change_deg: f64,
    pub peak_frequency_hz: f64,
}

pub(super) fn compare(
    original: &[FrequencyPoint],
    candidate: &[FrequencyPoint],
    filter: impl Fn(usize) -> bool,
) -> Difference {
    let mut result = Difference::default();
    for (idx, (a, b)) in original.iter().zip(candidate).enumerate() {
        if !filter(idx) {
            continue;
        }
        for (ar, br) in a.z_ohm.iter().zip(&b.z_ohm) {
            for (v, w) in ar.iter().zip(br) {
                // 最小可比阻抗预设为 1 nΩ。低于绝对底噪不判断相位。
                let delta = (w.norm() - v.norm()).abs() / v.norm().max(1e-9);
                let phase = if v.norm() >= 1e-9 && w.norm() >= 1e-9 {
                    (w * v.conj()).arg().to_degrees().abs()
                } else {
                    0.
                };
                if delta.max(phase / 100.)
                    > result
                        .max_magnitude_change
                        .max(result.max_phase_change_deg / 100.)
                {
                    result.peak_frequency_hz = a.frequency_hz;
                }
                result.max_magnitude_change = result.max_magnitude_change.max(delta);
                result.max_phase_change_deg = result.max_phase_change_deg.max(phase);
            }
        }
    }
    result
}

// 固定规则留出至少 20% 的点。局部极值和首末点一并留出，降阶时不访问这些点。
pub(super) fn hold_out(points: &[FrequencyPoint]) -> BTreeSet<usize> {
    let mut out: BTreeSet<_> = (0..points.len()).step_by(5).collect();
    out.insert(points.len() - 1);
    for (idx, w) in points.windows(3).enumerate() {
        for i in 0..w[0].z_ohm.len() {
            for j in 0..=i {
                let [a, b, c] = std::array::from_fn(|k| w[k].z_ohm[i][j].norm());
                if (b - a) * (c - b) < 0. {
                    out.insert(idx + 1);
                }
            }
        }
    }
    out
}

impl Network {
    /// 将相近扩散极点分组，按阻值权重做匹配，保留直流斜率和高频电阻极限。
    /// 拟合只使用训练点，选定模型后独立检查留出点。未达标则只返回原网络。
    pub fn reduce(
        &self,
        hz: &[f64],
        reference_ohm: f64,
        cancel: &AtomicBool,
    ) -> Result<(Network, Quality)> {
        let original = self.sweep(hz, reference_ohm, cancel)?;
        let hold = hold_out(&original);
        let mut asym = 0_f64;
        for p in &original {
            let mut peak = 0_f64;
            let mut imbalance = 0_f64;
            for (i, row) in p.z_ohm.iter().enumerate() {
                for (j, v) in row.iter().enumerate() {
                    peak = peak.max(v.norm());
                    imbalance = imbalance.max((v - p.z_ohm[j][i]).norm());
                }
            }
            asym = asym.max(imbalance / peak.max(1e-9));
        }
        if asym > 1e-6 {
            return Err(problem("sweep", "端口响应超出互易误差预算"));
        }
        let order = |m: &Network| m.port_names.len() + m.skin.len();
        let mut quality = Quality {
            full_order: order(self),
            reduced_order: order(self),
            max_magnitude_error: 0.,
            max_phase_error_deg: 0.,
            worst_frequency_hz: hz[0],
            held_out_hz: hold.iter().map(|&i| hz[i]).collect(),
            relative_asymmetry: asym,
            positive_real: true,
            reduced: false,
        };
        if !self.skin.is_empty() && hz.len() > hold.len() {
            let groups: Vec<_> = (0..self.port_names.len())
                .map(|port| {
                    let mut g: Vec<_> = self.skin.iter().filter(|p| p.port == port).collect();
                    g.sort_by(|a, b| a.pole_rad_s.total_cmp(&b.pole_rad_s));
                    g
                })
                .collect();
            for count in [1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64] {
                poll(cancel)?;
                let mut model = self.clone();
                model.skin.clear();
                for (port, g) in groups.iter().enumerate() {
                    if g.is_empty() {
                        continue;
                    }
                    let ratio = (g.last().unwrap().pole_rad_s / g[0].pole_rad_s).ln();
                    let mut bins = vec![(0., 0.); count];
                    for t in g {
                        let i = ((count as f64 * (t.pole_rad_s / g[0].pole_rad_s).ln()
                            / ratio.max(1e-12)) as usize)
                            .min(count - 1);
                        bins[i].0 += t.delta_ohm;
                        bins[i].1 += t.delta_ohm / t.pole_rad_s;
                    }
                    for (r, l) in bins {
                        if r > 0. {
                            model.skin.push(FosterTerm {
                                port,
                                pole_rad_s: r / l,
                                delta_ohm: r,
                            });
                        }
                    }
                }
                if model.skin.len() >= self.skin.len() {
                    break;
                }
                let trial = model.sweep(hz, reference_ohm, cancel)?;
                let train = compare(&original, &trial, |i| !hold.contains(&i));
                if train.max_magnitude_change > 0.03 || train.max_phase_change_deg > 3. {
                    continue;
                }
                let test = compare(&original, &trial, |i| hold.contains(&i));
                quality.max_magnitude_error = test.max_magnitude_change;
                quality.max_phase_error_deg = test.max_phase_change_deg;
                quality.worst_frequency_hz = test.peak_frequency_hz;
                if quality.max_magnitude_error <= 0.03 && quality.max_phase_error_deg <= 3. {
                    quality.reduced = true;
                    quality.reduced_order = order(&model);
                    return Ok((model, quality));
                }
                break;
            }
        }
        Ok((self.clone(), quality))
    }
}
