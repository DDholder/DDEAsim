//! Optional standalone benchmark, not a product backend.
mod native;

use anyhow::{Result, ensure};
use ddea_kernel::{FactorKey, Matrix, Method, SolverStats, StageSolver};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Stats {
    counts: SolverStats,
    csc: Duration,
    symbolic: Duration,
    factor: Duration,
    condition: Duration,
    solve: Duration,
    input_nnz: usize,
    factor_nnz: usize,
    peak_factor_bytes: usize,
    peak_native_bytes: usize,
    min_pivot: Option<f64>,
    min_rcond: Option<f64>,
    max_backward_error: f64,
}

struct Factor {
    key: FactorKey,
    original: Matrix,
    rows: Vec<f64>,
    cols: Vec<f64>,
    lu: native::Factors,
}

impl Factor {
    fn compute(a: &Matrix, key: FactorKey, stats: &mut Stats) -> Result<Self> {
        // Same row/column max equilibration and rounding order as LinearSolver.
        let n = a.shape().0;
        let mut rows = Vec::with_capacity(n);
        let mut cols = vec![f64::MIN_POSITIVE; n];
        for i in 0..n {
            let row = a.row(i);
            let scale = row
                .iter()
                .map(|x| x.abs())
                .fold(f64::MIN_POSITIVE, f64::max)
                .recip();
            rows.push(scale);
            for (col, value) in cols.iter_mut().zip(row) {
                *col = col.max((value * scale).abs());
            }
        }
        for col in &mut cols {
            *col = col.recip();
        }
        let lu = native::Factors::compute(a, &rows, &cols, stats)?;
        let bytes = size_of::<Self>() + (n * n + 2 * n) * size_of::<f64>() + lu.bytes();
        stats.peak_factor_bytes = stats.peak_factor_bytes.max(bytes);
        Ok(Self {
            key,
            original: a.clone(),
            rows,
            cols,
            lu,
        })
    }

    fn solve(&mut self, b: &[f64], stats: &mut Stats) -> Result<Vec<f64>> {
        let mut x: Vec<_> = b.iter().zip(&self.rows).map(|(v, s)| v * s).collect();
        ensure!(x.iter().all(|v| v.is_finite()), "KLU: nonfinite scaled RHS");
        let start = Instant::now();
        let result = self.lu.solve(&mut x);
        stats.solve += start.elapsed();
        result?;
        for (v, s) in x.iter_mut().zip(&self.cols) {
            *v *= s;
        }
        let error = self.original.check_residual(b, &x)?;
        stats.max_backward_error = stats.max_backward_error.max(error);
        Ok(x)
    }
}

/// Private LRU per benchmark instance. A hit reuses both KLU handles; a
/// miss always analyzes the new pattern, even if only values have changed.
pub struct Klu {
    capacity: usize,
    cache: Vec<Factor>,
    stats: Stats,
}

impl Default for Klu {
    fn default() -> Self {
        Self::new(4)
    }
}

impl Klu {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            cache: Vec::new(),
            stats: Stats::default(),
        }
    }

    pub fn stats(&self) -> Value {
        let s = &self.stats;
        json!({
            "backend": "SuiteSparse KLU 1.3.9 (klu_sys 0.2.0)",
            "capacity": self.capacity,
            "requests": s.counts.requests, "hits": s.counts.hits,
            "invalidations": s.counts.invalidations, "factorizations": s.counts.factorizations,
            "csc_ns": s.csc.as_nanos(), "symbolic_ns": s.symbolic.as_nanos(),
            "factor_ns": s.factor.as_nanos(), "condition_ns": s.condition.as_nanos(),
            "solve_ns": s.solve.as_nanos(),
            "input_nnz": s.input_nnz, "factor_nnz": s.factor_nnz,
            "fill_ratio": (s.input_nnz > 0).then(|| s.factor_nnz as f64 / s.input_nnz as f64),
            "peak_factor_bytes": s.peak_factor_bytes,
            "peak_native_bytes": s.peak_native_bytes,
            "min_abs_pivot": s.min_pivot, "min_rcond": s.min_rcond,
            "max_backward_error": s.max_backward_error,
        })
    }
}

impl StageSolver for Klu {
    fn solve_stage(&mut self, a: &Matrix, b: &[f64], key: FactorKey) -> Result<Vec<f64>> {
        let n = b.len();
        ensure!(
            n > 0 && a.shape() == (n, n),
            "KLU requires nonempty square matrix and matching RHS"
        );
        ensure!(
            b.iter().all(|v| v.is_finite())
                && (0..n).all(|i| a.row(i).iter().all(|v| v.is_finite())),
            "KLU requires finite coefficients and RHS"
        );
        ensure!(
            key.step.is_finite()
                && key.step >= 0.
                && (key.method != Method::TrBdf2 || key.step != 0.),
            "KLU: invalid integration step"
        );
        let stats = &mut self.stats;
        stats.counts.requests += 1;
        if self
            .cache
            .last()
            .is_some_and(|f| f.key.layout != key.layout || f.original.shape() != a.shape())
        {
            stats.counts.invalidations += self.cache.len();
            self.cache.clear();
        }
        // Match the dense retry budget: at most two attempts including hits.
        let mut retry = true;
        if let Some(i) = self.cache.iter().rposition(|f| f.key == key) {
            if self.cache[i].original == *a {
                stats.counts.hits += 1;
                if let Ok(x) = self.cache[i].solve(b, stats) {
                    self.cache[i..].rotate_left(1);
                    return Ok(x);
                }
                retry = false;
            }
            self.cache.remove(i);
            stats.counts.invalidations += 1;
        }
        loop {
            stats.counts.factorizations += 1;
            let result =
                Factor::compute(a, key, stats).and_then(|mut f| Ok((f.solve(b, stats)?, f)));
            if retry && result.is_err() {
                retry = false;
                continue;
            }
            let (x, f) = result?;
            if self.capacity > 0 {
                if self.cache.len() == self.capacity {
                    self.cache.remove(0);
                    stats.counts.invalidations += 1;
                }
                self.cache.push(f);
            }
            return Ok(x);
        }
    }
}
