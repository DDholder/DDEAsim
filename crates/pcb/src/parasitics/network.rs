//! 多端口扫频与去嵌。以所有端口的流出端设为共同参考面，流入端的
//! 显式节点承受对地及相互电容。各导体的直流与磁场矩阵保持原端序。
use super::*;
use std::f64::consts::{PI, TAU};

const ZERO: Complex = Complex::new(0., 0.);
const ONE: Complex = Complex::new(1., 0.);
const MAX_PORTS: usize = 16;

fn square(a: &ComplexMatrix) -> bool {
    (1..=MAX_PORTS).contains(&a.len())
        && a.iter()
            .all(|r| r.len() == a.len() && r.iter().all(|c| c.is_finite()))
}

fn product(a: &ComplexMatrix, b: &ComplexMatrix) -> ComplexMatrix {
    let mut c = vec![vec![ZERO; a.len()]; a.len()];
    for (r, ar) in a.iter().enumerate() {
        for (k, &item) in ar.iter().enumerate() {
            for (v, &w) in c[r].iter_mut().zip(&b[k]) {
                *v += item * w;
            }
        }
    }
    c
}

fn invert(m: &ComplexMatrix) -> Result<ComplexMatrix> {
    let fail = || {
        problem(
            "matrix",
            "复数矩阵维度非法、奇异或病态，请检查端口参考和终接",
        )
    };
    if !square(m) {
        return Err(fail());
    }
    let n = m.len();
    let mut a = m.clone();
    let mut b = vec![vec![ZERO; n]; n];
    for (i, row) in b.iter_mut().enumerate() {
        row[i] = ONE;
    }
    let norm = |a: &ComplexMatrix| {
        a.iter()
            .map(|r| r.iter().map(|v| v.norm()).sum::<f64>())
            .fold(0., f64::max)
    };
    for k in 0..n {
        let mut pivot = k;
        for i in k + 1..n {
            if a[i][k].norm() > a[pivot][k].norm() {
                pivot = i;
            }
        }
        a.swap(pivot, k);
        b.swap(pivot, k);
        let d = a[k][k];
        if d.norm() <= f64::MIN_POSITIVE {
            return Err(fail());
        }
        for j in 0..n {
            a[k][j] /= d;
            b[k][j] /= d;
        }
        let ar = a[k].clone();
        let br = b[k].clone();
        for i in 0..n {
            if i == k {
                continue;
            }
            let f = a[i][k];
            for j in 0..n {
                a[i][j] -= f * ar[j];
                b[i][j] -= f * br[j];
            }
        }
    }
    if !square(&b) || norm(m) * norm(&b) > 1e12 {
        return Err(fail());
    }
    Ok(b)
}

fn transform(m: &ComplexMatrix, z0: f64, inverse: bool) -> Result<ComplexMatrix> {
    if !(square(m) && z0.is_finite() && z0 > 0.) {
        return Err(problem("referenceOhm", "阻抗转换要求方阵及有限正参考阻抗"));
    }
    let mut lhs = m.clone();
    let mut rhs = m.clone();
    for i in 0..m.len() {
        for j in 0..m.len() {
            let eye = if i == j { ONE } else { ZERO };
            if inverse {
                lhs[i][j] = z0 * (eye + m[i][j]);
                rhs[i][j] = eye - m[i][j];
            } else {
                lhs[i][j] -= eye * z0;
                rhs[i][j] += eye * z0;
            }
        }
    }
    let out = product(&lhs, &invert(&rhs)?);
    if !square(&out) {
        return Err(problem("matrix", "阻抗转换产生非有限量"));
    }
    Ok(out)
}

pub fn z_to_s(z_ohm: &ComplexMatrix, reference_ohm: f64) -> Result<ComplexMatrix> {
    transform(z_ohm, reference_ohm, false)
}
pub fn s_to_z(s: &ComplexMatrix, reference_ohm: f64) -> Result<ComplexMatrix> {
    transform(s, reference_ohm, true)
}

/// 链矩阵采用归一化正反行波。两个夹具均按从仪器左端至右端的实际级联方向给出。
fn chain(s: &ComplexMatrix) -> Result<ComplexMatrix> {
    if !square(s) || s.len() != 2 || s[1][0].norm() <= 1e-12 {
        return Err(problem(
            "fixture",
            "夹具去嵌要求二端口且正向传输高于数值底噪",
        ));
    }
    let d = ONE / s[1][0];
    Ok(vec![
        vec![d, -s[1][1] * d],
        vec![s[0][0] * d, s[0][1] - s[0][0] * s[1][1] * d],
    ])
}

fn from_chain(t: &ComplexMatrix) -> Result<ComplexMatrix> {
    if !square(t) || t[0][0].norm() <= 1e-12 {
        return Err(problem("fixture", "级联转换在此频点奇异"));
    }
    let d = ONE / t[0][0];
    let s = vec![
        vec![t[1][0] * d, t[1][1] - t[1][0] * t[0][1] * d],
        vec![d, -t[0][1] * d],
    ];
    if !square(&s) {
        return Err(problem("fixture", "级联转换溢出"));
    }
    Ok(s)
}

pub fn cascade(left: &ComplexMatrix, right: &ComplexMatrix) -> Result<ComplexMatrix> {
    from_chain(&product(&chain(left)?, &chain(right)?))
}
pub fn deembed(
    measured: &ComplexMatrix,
    left: &ComplexMatrix,
    right: &ComplexMatrix,
) -> Result<ComplexMatrix> {
    let no_left = product(&invert(&chain(left)?)?, &chain(measured)?);
    from_chain(&product(&no_left, &invert(&chain(right)?)?))
}

pub(super) fn grid(hz: &[f64], ports: usize, reference_ohm: f64) -> Result<()> {
    if !(1..=MAX_PORTS).contains(&ports)
        || hz.is_empty()
        || hz.len() > 20001
        || hz.len() * ports * ports > 400000
        || hz.iter().any(|x| !x.is_finite() || *x < 0.)
        || hz.windows(2).any(|p| p[0] >= p[1])
        || !(reference_ohm > 0. && reference_ohm.is_finite())
    {
        return Err(problem(
            "frequenciesHz",
            "频点须有限、非负、严格递增，参考阻抗为正，矩阵规模不得超过预算",
        ));
    }
    Ok(())
}

pub fn touchstone(sweep: &[FrequencyPoint], reference_ohm: f64) -> Result<String> {
    use std::fmt::Write;
    let n = sweep.first().map_or(0, |p| p.s.len());
    grid(
        &sweep.iter().map(|p| p.frequency_hz).collect::<Vec<_>>(),
        n,
        reference_ohm,
    )?;
    let mut out = format!("# Hz S RI R {reference_ohm:.16e}\n");
    for p in sweep {
        if !square(&p.s) || p.s.len() != n {
            return Err(problem("s", "S 参数端口数变化或包含非有限量"));
        }
        write!(out, "{:.16e}", p.frequency_hz).unwrap();
        for i in 0..n {
            for j in 0..n {
                if n > 2 && (i + j > 0) && j % 4 == 0 {
                    out.push('\n');
                }
                // Touchstone 1.x 二端口按列写 S11 S21 S12 S22，三端口以上按行。
                let z = if n == 2 { p.s[j][i] } else { p.s[i][j] };
                write!(out, " {:.16e} {:.16e}", z.re, z.im).unwrap();
            }
        }
        out.push('\n');
    }
    Ok(out)
}

fn symmetric(m: &Matrix, n: usize) -> bool {
    m.len() == n
        && m.iter()
            .all(|r| r.len() == n && r.iter().all(|x| x.is_finite()))
        && (0..n).all(|i| (0..i).all(|j| m[i][j] == m[j][i]))
}

// Cholesky 证明正定，不能仅抽取扫频样本。若接近秩亏也禁用。
fn positive_definite(m: &Matrix) -> bool {
    let mut l = m.clone();
    for i in 0..l.len() {
        for j in 0..=i {
            let mut x = m[i][j];
            for (&a, &b) in l[i][..j].iter().zip(&l[j][..j]) {
                x -= a * b;
            }
            if i == j {
                if !x.is_finite() || x <= 1e-12 * m[i][i].abs() {
                    return false;
                }
                l[i][j] = x.sqrt();
            } else {
                l[i][j] = x / l[j][j];
            }
        }
    }
    true
}

impl Network {
    /// 铜箔扩散用正权 Foster 支路表示。扣除已在低频部分电感内的内部磁能，
    /// 保证零频斜率仍为提取的 L。
    pub(crate) fn external_l(&self) -> Matrix {
        let mut l = self.inductance_h.clone();
        for t in &self.skin {
            l[t.port][t.port] -= t.delta_ohm / t.pole_rad_s;
        }
        l
    }

    // 在带外延拓两级，为介损建立可因果实现的 Debye 松弛谱。
    // 权重之和严格小于 1，剩余的瞬时电容保持半正定。
    pub(crate) fn dielectric(&self) -> Vec<(f64, f64)> {
        if self.loss_tangent == 0. {
            return vec![];
        }
        let [lo, hi] = self.frequency_hz;
        let min = TAU * lo.max(hi * 1e-8) / 100.;
        let span = (TAU * hi * 100. / min).ln();
        let n = (span * 2.).ceil().clamp(8., 80.) as usize;
        let dx = span / n as f64;
        (0..n)
            .map(|i| {
                (
                    min * ((i as f64 + 0.5) * dx).exp(),
                    self.loss_tangent * 2. / PI * dx,
                )
            })
            .collect()
    }

    /// 全带证明基于 R 和外部 L 正定、Maxwell 电容矩阵对称对角占优，
    /// 各扩散与松弛支路均具有非负元件及严格负的实极点。
    pub fn validate(&self) -> Result<()> {
        let n = self.port_names.len();
        let [lo, hi] = self.frequency_hz;
        let mut names = std::collections::BTreeSet::new();
        if !(1..=MAX_PORTS).contains(&n)
            || self
                .port_names
                .iter()
                .any(|s| s.trim().is_empty() || !names.insert(s) || s.contains(['\n', '\r']))
        {
            return Err(problem(
                "portNames",
                "端口名须非空且不重复，端口数量限 1 至 16 个",
            ));
        }
        if !(lo >= 0.
            && hi > lo
            && hi <= 1e12
            && self.loss_tangent.is_finite()
            && self.loss_tangent >= 0.)
            || self.dielectric().iter().map(|p| p.1).sum::<f64>() >= 1.
        {
            return Err(problem(
                "frequencyHz",
                "无效频段或介损超出被动介质模型适用范围",
            ));
        }
        if self.skin.len() > 4096
            || self.skin.iter().any(|t| {
                t.port >= n
                    || !t.pole_rad_s.is_finite()
                    || t.pole_rad_s <= 0.
                    || t.delta_ohm <= 0.
                    || !t.delta_ohm.is_finite()
            })
        {
            return Err(problem(
                "skin",
                "端口越界、非正扩散电阻、过多支路或非稳定极点",
            ));
        }
        for (m, field) in [
            (&self.resistance_ohm, "resistanceOhm"),
            (&self.inductance_h, "inductanceH"),
            (&self.capacitance_f, "capacitanceF"),
        ] {
            if !symmetric(m, n) {
                return Err(problem(field, "矩阵须与端口数一致、有限且严格互易"));
            }
        }
        if !positive_definite(&self.resistance_ohm) || !positive_definite(&self.external_l()) {
            return Err(problem(
                "network",
                "电阻或外部电感矩阵非正定，无法证明全带无源及稳定",
            ));
        }
        for (i, row) in self.capacitance_f.iter().enumerate() {
            if row[i] < 0.
                || row.iter().enumerate().any(|(j, x)| j != i && *x > 0.)
                || row.iter().sum::<f64>() < -row[i] * 1e-14
            {
                return Err(problem(
                    "capacitanceF",
                    "电容矩阵的耦合符号或对地电容违反无源条件",
                ));
            }
        }
        Ok(())
    }

    pub fn impedance(&self, hz: f64) -> Result<ComplexMatrix> {
        self.validate()?;
        self.evaluate(hz)
    }

    fn evaluate(&self, hz: f64) -> Result<ComplexMatrix> {
        if !(self.frequency_hz[0]..=self.frequency_hz[1]).contains(&hz) {
            return Err(problem("frequencyHz", "频点超出有效带，禁止外推"));
        }
        let s = Complex::new(0., TAU * hz);
        let n = self.port_names.len();
        let mut series = vec![vec![ZERO; n]; n];
        for (i, row) in self.external_l().iter().enumerate() {
            for (j, &l) in row.iter().enumerate() {
                series[i][j] = self.resistance_ohm[i][j] + s * l;
            }
        }
        for t in &self.skin {
            series[t.port][t.port] += t.delta_ohm * s / (s + t.pole_rad_s);
        }
        let mut y = invert(&series)?;
        let mut dielectric = s;
        for (pole, weight) in self.dielectric() {
            dielectric -= weight * s * s / (s + pole);
        }
        for (i, row) in self.capacitance_f.iter().enumerate() {
            for (j, &c) in row.iter().enumerate() {
                y[i][j] += c * dielectric;
            }
        }
        invert(&y)
    }

    pub fn sweep(
        &self,
        hz: &[f64],
        reference_ohm: f64,
        cancel: &AtomicBool,
    ) -> Result<Vec<FrequencyPoint>> {
        self.validate()?;
        grid(hz, self.port_names.len(), reference_ohm)?;
        hz.iter()
            .map(|&freq| {
                poll(cancel)?;
                let at = |e: Diagnostic| e.at(format!("{freq:.9e} Hz"));
                let z = self.evaluate(freq).map_err(at)?;
                let s = z_to_s(&z, reference_ohm).map_err(at)?;
                Ok(FrequencyPoint {
                    frequency_hz: freq,
                    z_ohm: z,
                    s,
                })
            })
            .collect()
    }

    pub fn electric_energy(&self, voltage_v: &[f64]) -> Result<(Vec<f64>, f64)> {
        self.validate()?;
        if voltage_v.len() != self.port_names.len() || !voltage_v.iter().all(|v| v.is_finite()) {
            return Err(problem("voltageV", "电位数与端口数不符或包含非有限量"));
        }
        let dot = |row: &[f64]| row.iter().zip(voltage_v).map(|(a, b)| a * b).sum::<f64>();
        let charge: Vec<_> = self.capacitance_f.iter().map(|r| dot(r)).collect();
        let energy = 0.5 * dot(&charge);
        if !energy.is_finite() || charge.iter().any(|x| !x.is_finite()) {
            return Err(problem("voltageV", "电荷或电场能量溢出"));
        }
        Ok((charge, energy))
    }

    pub fn loop_inductance(&self, direction: &[f64]) -> Result<f64> {
        self.validate()?;
        if direction.len() != self.port_names.len()
            || !direction.iter().all(|x| matches!(*x, -1. | 0. | 1.))
            || direction.iter().all(|x| *x == 0.)
        {
            return Err(problem(
                "direction",
                "每个端口须指定正向、反向或不参与，至少接入一个端口",
            ));
        }
        Ok(self
            .inductance_h
            .iter()
            .zip(direction)
            .map(|(r, x)| x * r.iter().zip(direction).map(|(l, y)| l * y).sum::<f64>())
            .sum())
    }
}
