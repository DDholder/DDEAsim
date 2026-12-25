//! 只存下三角的对称稀疏导电矩阵与 IC(0) 预条件共轭梯度法。
//! 对角移位只用于构造预条件器。原方程、残差及边界反力始终使用原始电导。

use super::{Diagnostic, failure, poll, positive};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy)]
struct Entry {
    column: usize,
    value: f64,
}

pub(super) struct Assembly {
    rows: Vec<Vec<Entry>>,
    ground: Vec<f64>,
}

impl Assembly {
    pub(super) fn new(n: usize) -> Self {
        Self {
            rows: vec![Vec::new(); n],
            ground: vec![0.0; n],
        }
    }

    // 等势区内部不产生损耗。钝角三角形允许负边权，不能逐边截断。
    pub(super) fn connect(&mut self, a: usize, b: usize, g: f64) {
        if a == b || g == 0.0 {
            return;
        }
        let (i, j) = (a.max(b), a.min(b));
        if i == self.rows.len() {
            self.ground[j] += g;
        } else {
            self.rows[i].push(Entry {
                column: j,
                value: g,
            });
        }
    }

    pub(super) fn finish(self, cancel: &AtomicBool) -> Result<System, Diagnostic> {
        let n = self.rows.len();
        let mut offsets = Vec::with_capacity(n + 1);
        let mut entries: Vec<Entry> = Vec::with_capacity(3 * n);
        let mut diagonal = self.ground.clone();
        offsets.push(0);
        for (i, mut row) in self.rows.into_iter().enumerate() {
            if i % 2048 == 0 {
                poll(cancel)?;
            }
            row.sort_unstable_by_key(|e| e.column);
            for e in row {
                diagonal[i] += e.value;
                diagonal[e.column] += e.value;
                if entries.len() > offsets[i] && entries.last().unwrap().column == e.column {
                    entries.last_mut().unwrap().value += e.value;
                } else {
                    entries.push(e);
                }
            }
            offsets.push(entries.len());
        }
        if let Some(i) = diagonal.iter().position(|&d| !positive(d)) {
            return Err(
                failure("pcb.dc.singular", "存在无有效导电连接的自由度或非法电导")
                    .at(format!("dof[{i}]")),
            );
        }
        Ok(System {
            offsets,
            entries,
            diagonal,
            ground: self.ground,
        })
    }
}

pub(super) struct System {
    offsets: Vec<usize>,
    entries: Vec<Entry>,
    diagonal: Vec<f64>,
    ground: Vec<f64>,
}

struct Factor {
    inv_diag: Vec<f64>,
    lower: Vec<f64>,
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn norm_inf(v: &[f64]) -> f64 {
    v.iter().fold(0.0, |m, &x| {
        if x.is_finite() {
            m.max(x.abs())
        } else {
            f64::INFINITY
        }
    })
}

impl System {
    // 用电位差计算通量，避免高导电率和大共模电位下的对角相消。
    fn multiply(&self, x: &[f64], out: &mut [f64]) {
        for (i, bounds) in self.offsets.windows(2).enumerate() {
            let mut sum = self.ground[i] * x[i];
            for e in &self.entries[bounds[0]..bounds[1]] {
                let flux = e.value * (x[i] - x[e.column]);
                sum += flux;
                out[e.column] -= flux;
            }
            out[i] = sum;
        }
    }

    fn preconditioner(&self, cancel: &AtomicBool) -> Result<Factor, Diagnostic> {
        let n = self.diagonal.len();
        let mut lower = vec![0.0; self.entries.len()];
        let mut inv_diag = vec![0.0; n];
        let mut scratch = vec![0.0; n];
        // 在非 Delaunay 边或合并接触自由度时，零填充分解可能失去正定性。
        'retry: for shift in [0.0, 0.001, 0.01, 0.1, 1.0] {
            scratch.fill(0.0);
            for i in 0..n {
                if i % 1024 == 0 {
                    poll(cancel)?;
                }
                let row = self.offsets[i]..self.offsets[i + 1];
                let mut d = self.diagonal[i] * (1.0 + shift);
                for index in row.clone() {
                    let Entry {
                        column: j,
                        value: g,
                    } = self.entries[index];
                    let mut v = -g;
                    for k in self.offsets[j]..self.offsets[j + 1] {
                        v -= lower[k] * scratch[self.entries[k].column];
                    }
                    v *= inv_diag[j];
                    lower[index] = v;
                    scratch[j] = v;
                    d -= v * v;
                }
                if !positive(d) || d < 1e-12 * self.diagonal[i] {
                    continue 'retry;
                }
                inv_diag[i] = d.sqrt().recip();
                for e in &self.entries[row] {
                    scratch[e.column] = 0.0;
                }
            }
            return Ok(Factor { inv_diag, lower });
        }
        // 保留原矩阵，极端网格下仍可使用对角预条件。
        lower.fill(0.0);
        for (v, d) in inv_diag.iter_mut().zip(&self.diagonal) {
            *v = d.sqrt().recip();
        }
        Ok(Factor { inv_diag, lower })
    }

    fn apply(&self, f: &Factor, r: &[f64], z: &mut [f64]) {
        for i in 0..r.len() {
            let mut sum = r[i];
            for k in self.offsets[i]..self.offsets[i + 1] {
                sum -= f.lower[k] * z[self.entries[k].column];
            }
            z[i] = sum * f.inv_diag[i];
        }
        for i in (0..r.len()).rev() {
            z[i] *= f.inv_diag[i];
            for k in self.offsets[i]..self.offsets[i + 1] {
                z[self.entries[k].column] -= f.lower[k] * z[i];
            }
        }
    }

    pub(super) fn solve(
        &self,
        current: f64,
        tolerance: f64,
        max_iterations: usize,
        cancel: &AtomicBool,
    ) -> Result<(Vec<f64>, usize, f64), Diagnostic> {
        let n = self.diagonal.len();
        let f = self.preconditioner(cancel)?;
        let mut x = vec![0.0; n];
        let mut r = vec![0.0; n];
        r[n - 1] = current;
        let mut p = vec![0.0; n];
        let mut z = vec![0.0; n];
        let mut ap = vec![0.0; n];
        let mut previous = 0.0;
        for iteration in 1..=max_iterations {
            poll(cancel)?;
            self.apply(&f, &r, &mut z);
            let rz = dot(&r, &z);
            let beta = if previous == 0.0 { 0.0 } else { rz / previous };
            for (v, zi) in p.iter_mut().zip(&z) {
                *v = zi + beta * *v;
            }
            self.multiply(&p, &mut ap);
            let pap = dot(&p, &ap);
            let alpha = rz / pap;
            if !positive(rz) || !positive(pap) || !positive(alpha) {
                return Err(failure(
                    "pcb.dc.singular",
                    format!("第 {iteration} 次迭代失去正定性或数值溢出"),
                )
                .at("matrix"));
            }
            previous = rz;
            for i in 0..n {
                x[i] += alpha * p[i];
                r[i] -= alpha * ap[i];
            }
            if norm_inf(&r) / current <= tolerance || iteration == max_iterations {
                // 递推残差只能触发复查，必须重新计算 b-Gv 才可发布。
                self.multiply(&x, &mut r);
                for v in &mut r {
                    *v = -*v;
                }
                r[n - 1] += current;
                let residual = norm_inf(&r) / current;
                if residual <= tolerance {
                    return Ok((x, iteration, residual));
                }
                if iteration == max_iterations || !residual.is_finite() {
                    return Err(Diagnostic::new("pcb.dc.residual", "dc", format!("已迭代 {iteration} 次，重算相对残差 {residual:.6e} 超过 {tolerance:.6e}"), "请检查退化单元和材料，或增大最大迭代次数").at("residual"));
                }
                previous = 0.0;
            }
        }
        unreachable!("调用前已验证最大迭代次数")
    }
}
