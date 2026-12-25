use super::*;
use crate::Diagnostic;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Extremum {
    pub frequency_hz: f64,
    pub magnitude_ohm: f64,
    pub min: bool,
    pub branch_current_a: BTreeMap<String, f64>,
    pub half_power_width_hz: Option<f64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub mask: usize,
    pub installed: Vec<String>,
    pub cost: f64,
    pub worst_margin_db: f64,
    pub worst_hz: f64,
    pub worst_corner: Option<usize>,
    pub feasible: bool,
    pub reasons: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PdnResult {
    pub schema_version: u32,
    pub input_digest: String,
    pub branch_names: Vec<String>,
    pub ports: Vec<PdnPort>,
    pub points: Vec<PdnPoint>,
    pub extrema: Vec<Extremum>,
    pub violations_hz: Vec<[f64; 2]>,
    pub unbounded_hz: Vec<f64>,
    pub candidates: Vec<Choice>,
    pub optimal_masks: Vec<usize>,
    pub step: Option<StepResult>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Default)]
struct Sweep {
    points: Vec<PdnPoint>,
    unbounded: Vec<f64>,
}
impl Sweep {
    fn add(&mut self, c: &Circuit, p: &PdnStudy, f: f64, cancel: &AtomicBool) -> Result<()> {
        match c.sample(p, f, cancel) {
            Ok(point) => self.points.push(point),
            Err(d) if d.code == "pcb.ac.singular" && c.parallel_pole(f) => self.unbounded.push(f),
            Err(e) => return Err(e),
        }
        Ok(())
    }
    fn sort(&mut self) {
        self.points
            .sort_by(|a, b| a.frequency_hz.total_cmp(&b.frequency_hz));
        self.points
            .dedup_by(|a, b| (a.frequency_hz - b.frequency_hz).abs() < b.frequency_hz * 1e-12);
        self.unbounded.sort_by(f64::total_cmp);
        self.unbounded.dedup_by(|a, b| (*a - *b).abs() < *b * 1e-10);
    }
    fn crossings(&self) -> Vec<[f64; 2]> {
        let mut out = vec![];
        let Some(first) = self.points.first() else {
            return out;
        };
        let mut start = (first.margin_db < 0.).then_some(first.frequency_hz);
        for w in self.points.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            if (a.margin_db < 0.) == (b.margin_db < 0.) {
                continue;
            }
            let cutoff = if a.target_ohm != b.target_ohm {
                b.frequency_hz
            } else {
                a.frequency_hz
                    * (b.frequency_hz / a.frequency_hz)
                        .powf(a.margin_db / (a.margin_db - b.margin_db))
            };
            if b.margin_db < 0. {
                start = Some(cutoff);
            } else if let Some(x) = start.take() {
                out.push([x, cutoff]);
            }
        }
        if let Some(x) = start {
            out.push([x, self.points.last().unwrap().frequency_hz]);
        }
        out
    }
    fn extrema(&self, c: &Circuit) -> Vec<Extremum> {
        let mut result = vec![];
        for (i, triplet) in self.points.windows(3).enumerate() {
            let p = &triplet[1];
            let [a, b, d] = [
                triplet[0].magnitude_ohm,
                p.magnitude_ohm,
                triplet[2].magnitude_ohm,
            ];
            let min = b < a && b <= d;
            if !(min || b > a && b >= d) {
                continue;
            }
            if self
                .unbounded
                .iter()
                .any(|v| *v >= triplet[0].frequency_hz && *v <= triplet[2].frequency_hz)
            {
                continue;
            }
            let level = b / 2.0_f64.sqrt();
            let left = self.points[..=i]
                .iter()
                .rev()
                .find(|v| v.magnitude_ohm <= level);
            let right = self.points[i + 2..]
                .iter()
                .find(|v| v.magnitude_ohm <= level);
            let width = if min {
                None
            } else {
                left.zip(right)
                    .map(|(a, b)| b.frequency_hz - a.frequency_hz)
            };
            result.push(Extremum {
                frequency_hz: p.frequency_hz,
                magnitude_ohm: b,
                min,
                half_power_width_hz: width,
                branch_current_a: c
                    .names()
                    .zip(&p.currents_a)
                    .map(|(br, a)| (br, a.norm()))
                    .collect(),
            });
        }
        result
    }
}

impl Circuit {
    fn parallel_pole(&self, hz: f64) -> bool {
        if self.n != 1 || self.branches.iter().any(|b| b.resistance_ohm != 0.) {
            return false;
        }
        let w = TAU * hz;
        let mut y = 0.;
        let mut scale = 0.;
        for b in &self.branches {
            let x = w * b.inductance_h
                - if b.capacitance_f > 0. {
                    1. / (w * b.capacitance_f)
                } else {
                    0.
                };
            if x == 0. {
                return false;
            }
            y += 1. / x;
            scale += 1. / x.abs();
        }
        y.abs() <= 1e-12 * scale
    }
    fn sweep(&self, p: &PdnStudy, cancel: &AtomicBool) -> Result<Sweep> {
        let mut res = Sweep::default();
        let lo = p.targets[0].frequency_hz[0];
        let hi = p.targets.last().unwrap().frequency_hz[1];
        let mut freq = vec![lo, hi];
        for band in p.targets.iter().skip(1) {
            let f = band.frequency_hz[0];
            freq.push(f);
            freq.push(f * (1. - 1e-9));
        }
        let steps = ((hi / lo).log10() * p.points_per_decade.max(16) as f64)
            .ceil()
            .max(1.) as usize;
        for i in 1..steps {
            freq.push(lo * (hi / lo).powf(i as f64 / steps as f64));
        }
        // 粗网格可能越过高 Q 峰，先枚举各串联谐振与共享端口的无损反谐振候选点。
        let mut seed = |w2: f64| {
            let f = w2.sqrt() / TAU;
            for scale in [0.999, 1., 1.001] {
                if f * scale > lo && f * scale < hi {
                    freq.push(f * scale);
                }
            }
        };
        for (i, a) in self.branches.iter().enumerate() {
            if a.inductance_h > 0. && a.capacitance_f > 0. {
                seed(1. / (a.inductance_h * a.capacitance_f));
            }
            for b in &self.branches[..i] {
                if a.nodes != b.nodes && a.nodes != [b.nodes[1], b.nodes[0]] {
                    continue;
                }
                let l = a.inductance_h + b.inductance_h;
                let inv_c = |x: f64| if x > 0. { 1. / x } else { 0. };
                if l > 0. {
                    seed((inv_c(a.capacitance_f) + inv_c(b.capacitance_f)) / l);
                }
            }
        }
        freq.retain(|&f| f >= lo && f <= hi);
        freq.sort_by(f64::total_cmp);
        freq.dedup();
        for f in freq {
            res.add(self, p, f, cancel)?;
        }
        for _ in 0..13 {
            res.sort();
            let mut extra = vec![];
            for w in res.points.windows(2) {
                let (a, b) = (&w[0], &w[1]);
                if (a.margin_db < 0.) != (b.margin_db < 0.)
                    && b.frequency_hz / a.frequency_hz > 1.00001
                {
                    extra.push((a.frequency_hz * b.frequency_hz).sqrt());
                }
            }
            for w in res.points.windows(3) {
                let m = w[1].magnitude_ohm;
                let (a, b) = (w[0].magnitude_ohm, w[2].magnitude_ohm);
                if (m - a) * (m - b) > 0. && (m - a).abs().max((m - b).abs()) > 1e-12 * m {
                    for near in [&w[0], &w[2]] {
                        if (near.frequency_hz / w[1].frequency_hz - 1.).abs() > 1e-6 {
                            extra.push((near.frequency_hz * w[1].frequency_hz).sqrt());
                        }
                    }
                }
            }
            if extra.is_empty() {
                break;
            }
            if res.points.len() + extra.len() > 16384 {
                return Err(error("points", "峰值加密超过 16384 点预算"));
            }
            for f in extra {
                res.add(self, p, f, cancel)?;
            }
        }
        res.sort();
        if res.points.is_empty() {
            return Err(error("points", "有效频带内没有可解频点"));
        }
        Ok(res)
    }
}

pub fn analyze(study: &PdnStudy, cancel: &AtomicBool) -> Result<PdnResult> {
    poll(cancel)?;
    study.validate()?;
    let input_digest = crate::digest(
        &serde_json::to_vec(study).map_err(|_| error("study", "无法冻结电源分析配置"))?,
    );
    let baseline = study.circuit(0, None)?;
    let sweep = baseline.sweep(study, cancel)?;
    let mut candidates = vec![];
    let mut optimal_masks = vec![];
    let mut best = f64::INFINITY;
    let mut diagnostics = vec![];
    let count = study
        .branches
        .iter()
        .filter(|b| b.optional_cost.is_some())
        .count();
    for mask in 0..1 << count {
        poll(cancel)?;
        let c = study.circuit(mask, None)?;
        let opt: Vec<_> = c
            .branches
            .iter()
            .filter(|b| b.optional_cost.is_some())
            .collect();
        let cost = opt.iter().filter_map(|b| b.optional_cost).sum::<f64>();
        let mut choice = Choice {
            mask,
            cost,
            installed: opt.iter().map(|b| b.name.clone()).collect(),
            worst_margin_db: f64::MAX,
            worst_hz: 0.,
            worst_corner: None,
            feasible: false,
            reasons: vec![],
        };
        let uncertain = c.branches.iter().filter(|b| b.tolerance > 0.).count();
        let mut inspect = |s: &Sweep, corner: Option<usize>| {
            if let Some(p) = s
                .points
                .iter()
                .min_by(|a, b| a.margin_db.total_cmp(&b.margin_db))
                && p.margin_db < choice.worst_margin_db
            {
                choice.worst_margin_db = p.margin_db;
                choice.worst_hz = p.frequency_hz;
                choice.worst_corner = corner;
            }
            if !s.unbounded.is_empty() && choice.reasons.is_empty() {
                choice.reasons.push("带内有无界反谐振".into());
            }
        };
        if mask == 0 {
            inspect(&sweep, None);
        } else {
            inspect(&c.sweep(study, cancel)?, None);
        }
        if uncertain > 0 {
            for corner in 0..1 << uncertain {
                let variant = study.circuit(mask, Some(corner))?;
                inspect(&variant.sweep(study, cancel)?, Some(corner));
            }
        }
        if study.max_cost.is_some_and(|limit| cost > limit) {
            choice.reasons.push("超过成本预算".into());
        }
        if choice.worst_margin_db < -1e-9 {
            choice.reasons.push("最差阻抗超出频段目标".into());
        }
        choice.feasible = choice.reasons.is_empty();
        if choice.feasible {
            if cost < best - 1e-9 {
                best = cost;
                optimal_masks.clear();
            }
            if (cost - best).abs() < 1e-9 {
                optimal_masks.push(mask);
            }
        }
        candidates.push(choice);
    }
    let warn = |field: &str, msg: &str| error(field, msg).warning();
    if optimal_masks.is_empty() {
        diagnostics.push(warn(
            "targets",
            "预算内没有同时满足所有频段和容差角点的方案",
        ));
    }
    if !sweep.unbounded.is_empty() {
        diagnostics.push(warn("impedance", "无损并联谐振处阻抗无界，已单独标注"));
    }
    if sweep.points.iter().any(|p| p.condition > 1e10) {
        diagnostics.push(warn("condition", "部分频点条件数偏高，需核对参考面和端接"));
    }
    let extrema = sweep.extrema(&baseline);
    let points = &sweep.points;
    if points.len() > 1
        && (points[0].magnitude_ohm > points[1].magnitude_ohm
            || points[points.len() - 1].magnitude_ohm > points[points.len() - 2].magnitude_ohm)
    {
        diagnostics.push(warn(
            "frequencyHz",
            "频带边缘阻抗向外上升，带外峰值未完整捕获",
        ));
    }
    let step = study
        .step
        .as_ref()
        .map(|s| s.simulate(&baseline, cancel))
        .transpose()?;
    if step.as_ref().is_some_and(|s| {
        !s.settled || s.peak_error > 0.03 || s.recovery_error.is_some_and(|e| e > 0.03)
    }) {
        diagnostics.push(warn(
            "step",
            "阶跃尚未稳定或频域与时域偏差超过 3%，请延长窗口或缩小步长",
        ));
    }
    Ok(PdnResult {
        schema_version: 1,
        input_digest,
        branch_names: baseline.names().collect(),
        ports: baseline.ports.clone(),
        violations_hz: sweep.crossings(),
        points: sweep.points,
        extrema,
        unbounded_hz: sweep.unbounded,
        candidates,
        optimal_masks,
        step,
        diagnostics,
    })
}
