//! 常激励、固定器件模式下的区间变化上界。无法证明整个区间无根时仍走完整搜索。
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
    gain: f64,
    constraint_gain: f64,
    device_gains: Vec<f64>,
    g_norm: f64,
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
        if indicators.is_empty() || p.elements().iter().any(|e| e.signal.is_some()) {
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
        let condition = left.norm() * a.norm();
        if !left.valid() || !condition.is_finite() || condition >= 1e8 {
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

        // L = [P U]。导通时检查支路电流，关断或阻断时检查两端电压差。
        // 各行取绝对值和，地节点无增量。与 devices::observe 的模式选择一致。
        let row_gain = |i: usize| left.row(i)[..n].iter().map(|v| v.abs()).sum::<f64>();
        let voltage = |s: &str| Some(p.node(s).ok()?.map_or(0., row_gain));
        let mut device_gains = Vec::with_capacity(indicators.len());
        for item in indicators {
            let i = net.devices.iter().position(|dev| dev.id == item.id)?;
            let dev = &net.devices[i];
            device_gains.push(match point.modes[i] {
                Mode::Off | Mode::Blocking => voltage(&dev.p)? + voltage(&dev.n)?,
                Mode::Diode | Mode::Channel => row_gain(p.branch(&dev.id).ok()?),
            });
        }
        Some(Self {
            rhs,
            constraints: c,
            targets: d,
            gain: (0..n).map(row_gain).fold(0., f64::max),
            constraint_gain,
            device_gains,
            g_norm,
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
        // 对整个区间的增量 y = x(t) - x0，有
        // y = P ∫(b - Gx) dt + U(d - Cx0) + (I - LA)y。
        // 先用收缩界限制 ||y||∞，再逐器件估计监视量，不能拿电容的
        // 最大电压变化代替开关电流变化。计入起点约束漂移及浮点舍入。
        let rho = self.defect + h * self.gain * self.g_norm;
        if !rho.is_finite() || rho >= 0.25 || indicators.len() != self.device_gains.len() {
            return false;
        }
        let x = &start.x;
        let scale = 1. + norm(x);
        let r = residual(p.g(), &self.rhs, x) + scale * self.source_error;
        let drift = self.constraint_gain
            * (residual(&self.constraints, &self.targets, x) + scale * self.constraint_error)
            + 1e-10 * scale;
        let excursion = (h * self.gain * r + drift) / (1. - rho);
        // 复用同一段的 MNA 全局增量界。所有比较器都能独立排除穿越，才可继续走快速路径。
        if watch.is_some_and(|w| !w.excludes(start, excursion)) {
            return false;
        }
        let integrated = h * (r + self.g_norm * excursion);
        let slack = drift + self.defect * excursion;
        if !integrated.is_finite() || !slack.is_finite() {
            return false;
        }
        indicators
            .iter()
            .zip(&self.device_gains)
            .all(|(item, &gain)| {
                // 端电压差最多叠加两行的约束误差，再保留额外的数值裕量。
                let limit = 1.5 * (gain * integrated + 2. * slack);
                let margin = (item.value)(start);
                margin.is_finite() && margin < -limit - item.value_tolerance
            })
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
