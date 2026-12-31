//! 积分矩阵采用均衡缩放与部分主元，矩形和秩亏约束采用全主元。
use anyhow::{Result, ensure};
use std::ops::{Index, IndexMut};
use std::time::{Duration, Instant};

mod large;
pub(crate) use large::SparseRows;
use large::{LARGE, Substitution};

#[derive(Clone, Debug, PartialEq)]
pub struct Matrix {
    pub(crate) nr: usize,
    pub(crate) nc: usize,
    data: Vec<f64>,
}
impl Matrix {
    pub fn zeros(rows: usize, cols: usize) -> Self {
        Self {
            nr: rows,
            nc: cols,
            data: vec![0.; rows * cols],
        }
    }
    pub fn shape(&self) -> (usize, usize) {
        (self.nr, self.nc)
    }
    pub fn row(&self, i: usize) -> &[f64] {
        &self.data[i * self.nc..(i + 1) * self.nc]
    }
    /// Validate a backend answer against the unscaled system `self * x = b`.
    /// Return the normwise backward error, rejecting values over 64 n ε.
    pub fn check_residual(&self, b: &[f64], x: &[f64]) -> Result<f64> {
        ensure!(
            self.nr > 0 && self.nr == self.nc && self.nr == b.len() && self.nc == x.len(),
            "LU: residual requires a nonempty square matrix and matching RHS and solution"
        );
        check_residual(self, self.norm(), b, x, None)
    }
    pub(crate) fn valid(&self) -> bool {
        finite(&self.data)
    }
    pub(crate) fn norm(&self) -> f64 {
        (0..self.nr)
            .map(|i| self.row(i).iter().map(|x| x.abs()).sum())
            .fold(0., f64::max)
    }
    pub(crate) fn mv(&self, x: &[f64]) -> Vec<f64> {
        (0..self.nr).map(|i| dot(self.row(i), x)).collect()
    }
    pub(crate) fn mul(&self, b: &Matrix) -> Matrix {
        if self.nc >= LARGE && b.nc >= LARGE && b.valid() {
            return self.mul_rows(b);
        }
        let mut c = Matrix::zeros(self.nr, b.nc);
        for i in 0..self.nr {
            for j in 0..b.nc {
                for k in 0..self.nc {
                    c[(i, j)] += self[(i, k)] * b[(k, j)];
                }
            }
        }
        c
    }
    pub(crate) fn insert(&mut self, i: usize, j: usize, b: &Matrix) {
        for r in 0..b.nr {
            let k = (i + r) * self.nc + j;
            self.data[k..k + b.nc].copy_from_slice(b.row(r));
        }
    }
    pub(crate) fn add_scaled(&self, b: &Matrix, s: f64) -> Self {
        let mut m = self.clone();
        for (a, v) in m.data.iter_mut().zip(&b.data) {
            *a += s * v;
        }
        m
    }
}
impl<const M: usize, const N: usize> From<[[f64; N]; M]> for Matrix {
    fn from(a: [[f64; N]; M]) -> Self {
        Self {
            nr: M,
            nc: N,
            data: a.into_iter().flatten().collect(),
        }
    }
}
impl Index<(usize, usize)> for Matrix {
    type Output = f64;
    fn index(&self, (i, j): (usize, usize)) -> &f64 {
        &self.row(i)[j]
    }
}
impl IndexMut<(usize, usize)> for Matrix {
    fn index_mut(&mut self, (i, j): (usize, usize)) -> &mut f64 {
        &mut self.data[i * self.nc..(i + 1) * self.nc][j]
    }
}
pub(crate) fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}
pub(crate) fn norm(v: &[f64]) -> f64 {
    v.iter().map(|x| x.abs()).fold(0., f64::max)
}
pub(crate) fn finite(v: &[f64]) -> bool {
    v.iter().all(|x| x.is_finite())
}

pub(crate) struct Lu {
    lu: Matrix,
    rows: Vec<usize>,
    cols: Vec<usize>,
    pub rank: usize,
}
impl Lu {
    pub fn full(a: Matrix) -> Self {
        Self::factor(a, true)
    }
    fn factor(a: Matrix, full: bool) -> Self {
        let (m, n) = a.shape();
        if m.min(n) >= LARGE {
            return Self::factor_large(a, full);
        }
        Self::factor_scalar(a, full)
    }
    fn factor_scalar(mut a: Matrix, full: bool) -> Self {
        let (m, n) = a.shape();
        let mut rows: Vec<_> = (0..m).collect();
        let mut cols: Vec<_> = (0..n).collect();
        let mut rank = 0;
        let mut maxpivot = 0f64;
        for k in 0..m.min(n) {
            let (mut i, mut j) = (k, k);
            for c in k..if full { n } else { k + 1 } {
                for r in k..m {
                    if a[(r, c)].abs() > a[(i, j)].abs() {
                        i = r;
                        j = c;
                    }
                }
            }
            let pivot = a[(i, j)].abs();
            maxpivot = maxpivot.max(pivot);
            if pivot == 0. || (full && pivot <= maxpivot * f64::EPSILON * m.min(n) as f64) {
                break;
            }
            rank += 1;
            if i != k {
                rows.swap(i, k);
                for c in 0..n {
                    a.data.swap(i * n + c, k * n + c);
                }
            }
            if j != k {
                cols.swap(j, k);
                for r in 0..m {
                    a.data.swap(r * n + j, r * n + k);
                }
            }
            for r in k + 1..m {
                let f = a[(r, k)] / a[(k, k)];
                a[(r, k)] = f;
                for c in k + 1..n {
                    let delta = f * a[(k, c)];
                    a[(r, c)] -= delta;
                }
            }
        }
        Self {
            lu: a,
            rows,
            cols,
            rank,
        }
    }
    // Free variables are set to zero. Callers decide whether their requested
    // subset of the solution must be unique and check the original residual.
    pub fn solve(&self, b: &[f64]) -> Vec<f64> {
        let mut x = vec![0.; self.lu.nc];
        self.solve_into(b, &mut x);
        x
    }

    // 同一次分解的列置换固定。仅覆盖主元列，调用方将自由变量初始化为零。
    fn solve_into(&self, b: &[f64], x: &mut [f64]) {
        for i in 0..self.rank {
            let mut v = b[self.rows[i]];
            for j in 0..i {
                v -= self.lu[(i, j)] * x[self.cols[j]];
            }
            x[self.cols[i]] = v;
        }
        for i in (0..self.rank).rev() {
            let mut v = x[self.cols[i]];
            for j in (i + 1..self.rank).rev() {
                v -= self.lu[(i, j)] * x[self.cols[j]];
            }
            x[self.cols[i]] = v / self.lu[(i, i)];
        }
    }
    pub fn left_inverse(&self) -> Matrix {
        if self.rank >= LARGE
            && let Some(inverse) = self.inverse_rows()
        {
            return inverse;
        }
        let mut result = Matrix::zeros(self.lu.nc, self.lu.nr);
        let mut b = vec![0.; self.lu.nr];
        let mut column = vec![0.; self.lu.nc];
        for j in 0..self.lu.nr {
            b[j] = 1.;
            self.solve_into(&b, &mut column);
            for (i, &x) in column.iter().enumerate() {
                result[(i, j)] = x;
            }
            b[j] = 0.;
        }
        result
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub enum Method {
    #[default]
    Static,
    TrBdf2,
}
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct FactorKey {
    pub layout: u64,
    pub mode: u64,
    pub coefficients: u64,
    pub method: Method,
    pub step: f64,
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SolverStats {
    pub requests: usize,
    pub hits: usize,
    pub invalidations: usize,
    pub factorizations: usize,
}
#[derive(Debug)]
pub struct SolveResult {
    pub x: Vec<f64>,
    pub backward_error: f64,
    pub rcond: f64,
    pub min_abs_pivot: f64,
    pub row_scale: Vec<f64>,
    pub column_scale: Vec<f64>,
}

// Only replay instantiates the timed path. Normal solves use the same LU,
// validation, and cache code without reading clocks or counting nonzeros.
#[derive(Default)]
pub(crate) struct DenseMetrics {
    pub factor: Duration,
    pub condition: Duration,
    pub solve: Duration,
    pub input_nnz: usize,
    pub factor_nnz: usize,
    pub peak_factor_bytes: usize,
}

fn measure<const TIMED: bool, T>(elapsed: &mut Duration, op: impl FnOnce() -> T) -> T {
    if !TIMED {
        return op();
    }
    let start = Instant::now();
    let result = op();
    *elapsed += start.elapsed();
    result
}

struct Factor {
    key: FactorKey,
    original: Matrix,
    lu: Lu,
    rows: Vec<f64>,
    cols: Vec<f64>,
    min_pivot: f64,
    rcond: f64,
    matrix_norm: f64,
    substitution: Option<Box<Substitution>>,
}
impl Factor {
    fn compute<const TIMED: bool>(
        a: &Matrix,
        key: FactorKey,
        metrics: &mut DenseMetrics,
    ) -> Result<Self> {
        let n = a.nr;
        let mut scaled = a.clone();
        let rows: Vec<_> = (0..n)
            .map(|i| norm(a.row(i)).max(f64::MIN_POSITIVE).recip())
            .collect();
        let mut cols = vec![f64::MIN_POSITIVE; n];
        for i in 0..n {
            for j in 0..n {
                scaled[(i, j)] *= rows[i];
                cols[j] = cols[j].max(scaled[(i, j)].abs());
            }
        }
        for scale in &mut cols {
            *scale = scale.recip();
        }
        for row in scaled.data.chunks_exact_mut(n) {
            for (v, scale) in row.iter_mut().zip(&cols) {
                *v *= scale;
            }
        }
        // 仍按原始行序累加每一列的绝对值，不使用近似条件数。
        let one_norm = |m: &Matrix| {
            if n >= LARGE {
                return m.one_norm_rows();
            }
            (0..n)
                .map(|j| (0..n).map(|i| m[(i, j)].abs()).sum::<f64>())
                .fold(0., f64::max)
        };
        let scaled_norm = one_norm(&scaled);
        let lu = measure::<TIMED, _>(&mut metrics.factor, || Lu::factor(scaled, false));
        let mut k = 0;
        for i in 1..n {
            if lu.lu[(i, i)].abs() < lu.lu[(k, k)].abs() {
                k = i;
            }
        }
        let min_pivot = lu.lu[(k, k)].abs();
        let row = lu.rows[k];
        let roundoff = n as f64 * f64::EPSILON;
        ensure!(
            lu.rank == n && lu.lu.valid() && min_pivot > roundoff,
            "LU: equation row {row}: singular or unstable pivot = {min_pivot}"
        );
        let rcond = measure::<TIMED, _>(&mut metrics.condition, || {
            (scaled_norm * one_norm(&lu.left_inverse())).recip()
        });
        ensure!(
            rcond.is_finite() && rcond > 16. * roundoff,
            "LU: equation row {row}: ill-conditioned scaled matrix, rcond = {rcond}"
        );
        let substitution = Substitution::new(&lu.lu, a);
        if TIMED {
            let nnz = |m: &Matrix| m.data.iter().filter(|&&v| v != 0.).count();
            metrics.input_nnz += nnz(a);
            metrics.factor_nnz += nnz(&lu.lu);
            // Resident factor payload, not temporary workspace or process RSS.
            let bytes = size_of::<Self>()
                + (2 * n * n + 2 * n) * size_of::<f64>()
                + 2 * n * size_of::<usize>()
                + substitution.as_deref().map_or(0, Substitution::bytes);
            metrics.peak_factor_bytes = metrics.peak_factor_bytes.max(bytes);
        }
        Ok(Self {
            key,
            original: a.clone(),
            lu,
            rows,
            cols,
            min_pivot,
            rcond,
            matrix_norm: a.norm(),
            substitution,
        })
    }
    fn solve<const TIMED: bool>(
        &self,
        b: &[f64],
        rhs: &mut Vec<f64>,
        metrics: &mut DenseMetrics,
    ) -> Result<(Vec<f64>, f64)> {
        rhs.resize(b.len(), 0.);
        for (i, v) in rhs.iter_mut().enumerate() {
            *v = b[i] * self.rows[i];
            ensure!(v.is_finite(), "LU: equation row {i}: nonfinite scaled RHS");
        }
        let mut x = measure::<TIMED, _>(&mut metrics.solve, || match &self.substitution {
            Some(plan) => plan.solve(&self.lu, rhs),
            None => self.lu.solve(rhs),
        });
        for (v, s) in x.iter_mut().zip(&self.cols) {
            *v *= s;
        }
        let pattern = self
            .substitution
            .as_ref()
            .and_then(|plan| plan.original.as_ref());
        let backward_error = check_residual(&self.original, self.matrix_norm, b, &x, pattern)?;
        Ok((x, backward_error))
    }

    fn diagnostics(&self, x: Vec<f64>, backward_error: f64) -> SolveResult {
        SolveResult {
            x,
            backward_error,
            rcond: self.rcond,
            min_abs_pivot: self.min_pivot,
            row_scale: self.rows.clone(),
            column_scale: self.cols.clone(),
        }
    }
}

fn check_residual(
    a: &Matrix,
    matrix_norm: f64,
    b: &[f64],
    x: &[f64],
    pattern: Option<&SparseRows>,
) -> Result<f64> {
    let (mut worst, mut err) = (0, 0.);
    let pattern = pattern.filter(|_| finite(x));
    for (i, v) in b.iter().enumerate() {
        let value = match pattern {
            Some(rows) => rows.dot(a, i, x),
            None => dot(a.row(i), x),
        };
        let r = (value - v).abs();
        ensure!(r.is_finite(), "LU: equation row {i}: nonfinite residual");
        if r > err {
            worst = i;
            err = r;
        }
    }
    let denom = matrix_norm * norm(x) + norm(b);
    let backward_error = if err == 0. { 0. } else { err / denom };
    ensure!(
        (err == 0. || denom.is_finite()) && backward_error <= 64. * b.len() as f64 * f64::EPSILON,
        "LU: equation row {worst}: invalid or excessive backward error = {backward_error}"
    );
    Ok(backward_error)
}

pub struct LinearSolver {
    capacity: usize,
    cache: Vec<Factor>,
    // 每次完全改写。与分解缓存分离，换右端、重试和禁缓存时仍然重新求值。
    scaled_rhs: Vec<f64>,
    stats: SolverStats,
}
impl Default for LinearSolver {
    fn default() -> Self {
        Self::new(4)
    }
}
impl LinearSolver {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            cache: vec![],
            scaled_rhs: vec![],
            stats: SolverStats::default(),
        }
    }
    pub fn stats(&self) -> SolverStats {
        self.stats
    }
    pub fn solve(&mut self, a: &Matrix, b: &[f64], key: FactorKey) -> Result<SolveResult> {
        self.solve_impl::<false, _>(a, b, key, &mut DenseMetrics::default(), Factor::diagnostics)
    }
    /// 积分和回放仅消费解向量，仍执行相同的主元、条件数和残差检查。
    pub(crate) fn stage<const TIMED: bool>(
        &mut self,
        a: &Matrix,
        b: &[f64],
        key: FactorKey,
        metrics: &mut DenseMetrics,
    ) -> Result<Vec<f64>> {
        self.solve_impl::<TIMED, _>(a, b, key, metrics, |_, x, _| x)
    }

    fn solve_impl<const TIMED: bool, T>(
        &mut self,
        a: &Matrix,
        b: &[f64],
        key: FactorKey,
        metrics: &mut DenseMetrics,
        output: impl FnOnce(&Factor, Vec<f64>, f64) -> T,
    ) -> Result<T> {
        ensure!(
            a.nr > 0 && a.nr == a.nc && a.nr == b.len(),
            "LU requires a nonempty square matrix and matching RHS"
        );
        // 只有与已核验的缓存矩阵逐项相等，才能省去第二遍有限性扫描。
        // 这里只读缓存，非法输入不会影响淘汰次序或统计。
        let candidate = self.cache.iter().rposition(|f| f.key == key);
        let matched = candidate.is_some_and(|i| self.cache[i].original.same_coefficients(a));
        ensure!(
            (matched || a.valid()) && finite(b),
            "LU requires finite coefficients and RHS"
        );
        ensure!(
            key.step.is_finite()
                && key.step >= 0.
                && (key.method != Method::TrBdf2 || key.step != 0.),
            "LU: invalid integration step"
        );
        self.stats.requests += 1;
        let mut retry = true;
        if self
            .cache
            .last()
            .is_some_and(|f| f.key.layout != key.layout || f.original.nr != a.nr)
        {
            self.stats.invalidations += self.cache.len();
            self.cache.clear();
        } else if let Some(i) = candidate {
            if matched {
                self.stats.hits += 1;
                if let Ok((x, error)) =
                    self.cache[i].solve::<TIMED>(b, &mut self.scaled_rhs, metrics)
                {
                    let result = output(&self.cache[i], x, error);
                    self.cache[i..].rotate_left(1);
                    return Ok(result);
                }
                retry = false;
            }
            self.cache.remove(i);
            self.stats.invalidations += 1;
        }
        loop {
            self.stats.factorizations += 1;
            let result = Factor::compute::<TIMED>(a, key, metrics)
                .and_then(|f| Ok((f.solve::<TIMED>(b, &mut self.scaled_rhs, metrics)?, f)));
            if retry && result.is_err() {
                retry = false;
                continue;
            }
            let ((x, error), f) = result?;
            let value = output(&f, x, error);
            if self.capacity > 0 {
                if self.cache.len() == self.capacity {
                    self.cache.remove(0);
                    self.stats.invalidations += 1;
                }
                self.cache.push(f);
            }
            return Ok(value);
        }
    }
}
