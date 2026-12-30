//! 常激励、固定器件模式下的区间变化上界。无法证明整个区间无根时仍走完整搜索。
use super::monitor::Projection;
use crate::{
    CircuitPlan, Indicator, Matrix, Mode, Network, Resolved, State,
    solver::{Lu, dot, norm},
};

/// 对纯代数方程，若单行或两行相加后只剩一个未知量，该量在本段恒定。
/// 典型情形是两管关断后电感端子悬空。带串联电阻时需合并电阻两端的 KCL。
/// 只允许系数逐项精确抵消，不能用主元阈值把很小的漏电导当作零。
fn fixed_derivatives(plan: &CircuitPlan) -> Vec<usize> {
    let (e, g) = (plan.e(), plan.g());
    let mut fixed = vec![false; e.nc];
    let algebraic = |i| e.row(i).iter().all(|&v| v == 0.);
    for i in (0..e.nr).filter(|&i| algebraic(i)) {
        let mut terms = g.row(i).iter().enumerate().filter(|&(_, &v)| v != 0.);
        let Some((first, _)) = terms.next() else {
            continue;
        };
        let Some((second, _)) = terms.next() else {
            fixed[first] = true;
            continue;
        };
        if terms.next().is_some() || (first != i && second != i) {
            continue;
        }
        let j = if first == i { second } else { first };
        if algebraic(j) {
            let mut remaining = (0..g.nc).filter(|&k| g[(i, k)] != -g[(j, k)]);
            if let (Some(k), None) = (remaining.next(), remaining.next()) {
                fixed[k] = true;
            }
        }
    }
    // 互感等耦合项的所有导数都必须已知为零，才可加入 G_i x = b_i。
    (0..e.nr)
        .filter(|&i| {
            !algebraic(i)
                && e.row(i)
                    .iter()
                    .zip(&fixed)
                    .all(|(&v, &known)| v == 0. || known)
        })
        .collect()
}

fn residual(a: &Matrix, b: &[f64], x: &[f64]) -> f64 {
    let mut worst = 0_f64;
    for (i, &value) in b.iter().enumerate() {
        let r = (value - dot(a.row(i), x)).abs();
        if !r.is_finite() {
            return f64::INFINITY;
        }
        worst = worst.max(r);
    }
    worst
}

pub(super) struct ExcursionBound {
    rhs: Vec<f64>,
    constraints: Matrix,
    targets: Vec<f64>,
    constraint_gain: f64,
    row_gains: Vec<f64>,
    gain: f64,
    g_norm: f64,
    devices: Vec<Projection>,
    // 仅保存非零系数，逐段建立。每项为（输出行，输入列，绝对值）。
    p_abs: Vec<(usize, usize, f64)>,
    g_abs: Vec<(usize, usize, f64)>,
    defect: f64,
    source_error: f64,
    constraint_error: f64,
}

impl ExcursionBound {
    pub(super) fn new(
        net: &Network,
        point: &Resolved,
        indicators: &[Indicator<'_>],
    ) -> Option<Self> {
        let p = &point.plan;
        if p.elements().iter().any(|e| e.signal.is_some()) {
            return None;
        }
        let n = p.rows().len();
        let rhs = p.rhs(0.).ok()?;
        let q = &p.constraints().q;
        let extra = fixed_derivatives(p);
        let mut c = Matrix::zeros(q.nr + extra.len(), n);
        c.insert(0, 0, &q.mul(p.g()));
        let mut d = q.mv(&rhs);
        for (k, &i) in extra.iter().enumerate() {
            for j in 0..n {
                c[(q.nr + k, j)] = p.g()[(i, j)];
            }
            d.push(rhs[i]);
        }
        // A = [E; C]，C x = d 包含原代数方程及可证明的隐含约束。
        let mut a = Matrix::zeros(n + c.nr, n);
        a.insert(0, 0, p.e());
        a.insert(n, 0, &c);
        if !a.valid() || !crate::solver::finite(&d) {
            return None;
        }
        let lu = Lu::full(a.clone());
        if lu.rank != n {
            return None;
        }
        let left = lu.left_inverse();
        // 等价于把 A 每个非零行按自身绝对和归一化，对应的左逆列反向缩放。
        // 这同时给出 |L|·|A| 的行和上界，避免把电容微分行的增益乘上无关大电导。
        // LU 和下方 L·A 的实际残差仍用原矩阵计算。
        let row_norms: Vec<f64> = (0..a.nr)
            .map(|i| a.row(i).iter().map(|v| v.abs()).sum())
            .collect();
        let condition = (0..n)
            .map(|i| {
                left.row(i)
                    .iter()
                    .zip(&row_norms)
                    .map(|(l, r)| l.abs() * r)
                    .sum::<f64>()
            })
            .fold(0., f64::max);
        if !left.valid()
            || !crate::solver::finite(&row_norms)
            || !condition.is_finite()
            || condition >= 1e8
        {
            return None;
        }
        let mut check = left.mul(&a);
        for i in 0..n {
            check[(i, i)] -= 1.;
        }
        // Q 对电容岛上的方程求和。舍入裕量按相消前的规模计算。
        let roundoff = 16. * a.nr as f64 * f64::EPSILON;
        let g_norm = p.g().norm();
        let q_norm = q.norm().max(1.);
        let constraint_gain = (0..n)
            .map(|i| left.row(i)[n..].iter().map(|v| v.abs()).sum::<f64>())
            .fold(0., f64::max);
        let source_error = roundoff * (g_norm + norm(&rhs));
        let defect = check.norm() + roundoff * (1. + condition + constraint_gain * q_norm * g_norm);
        if !check.valid() || !defect.is_finite() || defect >= 0.125 {
            return None;
        }

        // 与 devices::observe 一致，导通监测支路电流，关断监测两端电压差。
        let mut devices = Vec::with_capacity(indicators.len());
        for item in indicators {
            let i = net.devices.iter().position(|dev| dev.id == item.id)?;
            let dev = &net.devices[i];
            devices.push(match point.modes[i] {
                Mode::Off | Mode::Blocking => {
                    Projection::Difference(p.node(&dev.p).ok()?, p.node(&dev.n).ok()?, 1.)
                }
                Mode::Diode | Mode::Channel => Projection::Branch(p.branch(&dev.id).ok()?, 1.),
            });
        }
        let coefficients = |m: &Matrix| {
            let mut entries = Vec::new();
            for i in 0..n {
                for (j, &v) in m.row(i)[..n].iter().enumerate() {
                    if v != 0. {
                        entries.push((i, j, v.abs()));
                    }
                }
            }
            entries
        };
        let row_gains: Vec<f64> = (0..n)
            .map(|i| left.row(i)[..n].iter().map(|x| x.abs()).sum())
            .collect();
        Some(Self {
            rhs,
            constraints: c,
            targets: d,
            constraint_gain,
            gain: norm(&row_gains),
            row_gains,
            g_norm,
            devices,
            p_abs: coefficients(&left),
            g_abs: coefficients(p.g()),
            defect,
            source_error,
            constraint_error: q_norm * source_error,
        })
    }

    pub(super) fn excludes(
        &self,
        p: &CircuitPlan,
        start: &State,
        h: f64,
        indicators: &[Indicator<'_>],
        watch: Option<&super::monitor::Watch>,
    ) -> bool {
        if indicators.len() != self.devices.len() {
            return false;
        }
        let x = &start.x;
        let scale = 1. + norm(x);
        let drift = self.constraint_gain
            * (residual(&self.constraints, &self.targets, x) + scale * self.constraint_error)
            + 1e-10 * scale;
        let clear = |delta: &[f64]| {
            watch.is_none_or(|w| w.excludes(start, delta))
                && indicators
                    .iter()
                    .zip(&self.devices)
                    .all(|(item, projection)| {
                        let limit = 1.5 * projection.excursion(delta);
                        let margin = (item.value)(start);
                        margin.is_finite()
                            && limit.is_finite()
                            && margin < -limit - item.value_tolerance
                    })
        };
        let n = x.len();
        let mut work = vec![0.; 4 * n];
        let (forcing, work) = work.split_at_mut(n);
        let (v, work) = work.split_at_mut(n);
        let (rates, next) = work.split_at_mut(n);
        for (i, value) in forcing.iter_mut().enumerate() {
            *value = (self.rhs[i] - dot(p.g().row(i), x)).abs() + scale * self.source_error;
        }
        if !crate::solver::finite(forcing) || !drift.is_finite() {
            return false;
        }
        // 小步先沿用便宜的全局收缩界，再代入各行增益。界过宽时才逐分量验证。
        let rho = self.defect + h * self.gain * self.g_norm;
        if rho < 0.25 {
            let r = norm(forcing);
            let excursion = (h * self.gain * r + drift) / (1. - rho);
            let integrated = h * (r + self.g_norm * excursion);
            let slack = drift + self.defect * excursion;
            for (d, gain) in next.iter_mut().zip(&self.row_gains) {
                *d = gain * integrated + slack;
            }
            if crate::solver::finite(next) && clear(next) {
                return true;
            }
        }
        // L = [P U]，y = x(t) - x0。在首次触及分量界 v 前，有
        // |y| ≤ h |P| (|b-Gx0| + |G|v) + 漂移 + ||I-LA||∞ ||v||∞。
        // 只有右侧逐行严格小于 v，才能反证整个区间内不可能触边。
        // 迭代只负责提出候选界，不以“变化很小”或迭代次数作为通过条件。
        for _ in 0..12 {
            rates.copy_from_slice(forcing);
            for &(i, j, g) in &self.g_abs {
                rates[i] += g * v[j];
            }
            if !crate::solver::finite(rates) {
                return false;
            }
            next.fill(drift + self.defect * norm(v));
            for &(i, j, gain) in &self.p_abs {
                next[i] += h * (gain * rates[j]);
            }
            let mut enclosed = true;
            for (limit, &value) in v.iter_mut().zip(next.iter()) {
                if !value.is_finite() || !limit.is_finite() {
                    return false;
                }
                if value * (1. + 1e-10) >= *limit {
                    *limit = 1.5 * value;
                    enclosed = false;
                }
            }
            if enclosed {
                // 已证整个区间位于 v 内，上式右侧 next 本身是更紧的增量界。
                return clear(next);
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Element, Kind};

    #[test]
    fn a_small_leak_is_not_an_open_circuit() -> anyhow::Result<()> {
        let coil = Element::new(Kind::L, "L", "a", "0", 1.);
        let open = CircuitPlan::new(vec![coil.clone()])?;
        assert_eq!(fixed_derivatives(&open), [open.branch("L")?]);
        // 即使 1e-16 S 低于 LU 的主元判定阈值，也不能推断电感电流恒定。
        let leaky = CircuitPlan::new(vec![coil, Element::new(Kind::R, "R", "a", "0", 1e16)])?;
        assert!(fixed_derivatives(&leaky).is_empty());
        Ok(())
    }

    #[test]
    fn coupled_inductor_needs_both_current_derivatives() -> anyhow::Result<()> {
        let plan = CircuitPlan::new(vec![
            Element::new(Kind::L, "L1", "a", "0", 1.),
            Element::new(Kind::L, "L2", "b", "0", 1.),
            Element::new(Kind::Mutual, "M", "L1", "L2", 0.5),
            Element::new(Kind::R, "R", "b", "0", 2.),
        ])?;
        // L1 端子悬空，但 L2 的变化仍可在 L1 上感应电压。
        assert!(fixed_derivatives(&plan).is_empty());
        Ok(())
    }
}
