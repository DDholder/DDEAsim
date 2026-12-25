//! Record a bounded run separately from benchmarking. Keep every successful
//! stage, including retries, in order: replay must not regenerate RHS values
//! from the backend's previous answers or silently deduplicate cache hits.
use crate::{
    FactorKey, LinearSolver, Matrix, StageSolver,
    solver::{DenseMetrics, finite},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Sample {
    pub a: Matrix,
    pub b: Vec<f64>,
    pub key: FactorKey,
    /// Reference solution obtained during capture, not an initial guess.
    pub x: Vec<f64>,
}

/// Opt-in, in-memory dense reference recorder. Use short windows: this owns
/// one copy of each stage matrix, even when the LU can be reused.
#[derive(Default)]
pub struct Capture {
    solver: LinearSolver,
    pub samples: Vec<Sample>,
}
impl StageSolver for Capture {
    fn solve_stage(&mut self, a: &Matrix, b: &[f64], key: FactorKey) -> Result<Vec<f64>> {
        let x = self.solver.solve_stage(a, b, key)?;
        self.samples.push(Sample {
            a: a.clone(),
            b: b.to_vec(),
            key,
            x: x.clone(),
        });
        Ok(x)
    }
}

/// Pass a fresh backend for a cold cache. `stage_ns` sums time inside the
/// backend; input checks and the independent residual/solution comparisons
/// below are excluded. Relative error uses |x - reference| / (1 + |reference|)
/// componentwise, so that zero crossings have an absolute error floor.
pub fn compare(samples: &[Sample], solver: &mut impl StageSolver) -> Result<Value> {
    ensure!(!samples.is_empty(), "replay: no stages");
    let mut stage = Duration::ZERO;
    let mut max_dimension = 0;
    let (mut abs, mut rel, mut backward) = (0_f64, 0_f64, 0_f64);
    for (i, sample) in samples.iter().enumerate() {
        let Sample { a, b, key, x } = sample;
        let n = b.len();
        ensure!(
            n > 0 && a.shape() == (n, n) && x.len() == n && a.valid() && finite(b) && finite(x),
            "replay stage {i}: invalid sample"
        );
        max_dimension = max_dimension.max(n);
        let start = Instant::now();
        let result = solver.solve_stage(a, b, *key);
        stage += start.elapsed();
        let actual = result.with_context(|| format!("replay stage {i}: solve failed"))?;
        ensure!(
            actual.len() == n && finite(&actual),
            "replay stage {i}: invalid solution"
        );
        let error = a
            .check_residual(b, &actual)
            .with_context(|| format!("replay stage {i}: residual check failed"))?;
        backward = backward.max(error);
        for (value, reference) in actual.iter().zip(x) {
            let delta = (value - reference).abs();
            ensure!(
                delta.is_finite(),
                "replay stage {i}: solution error overflow"
            );
            abs = abs.max(delta);
            rel = rel.max(delta / (1. + reference.abs()));
        }
    }
    Ok(json!({
        "samples": samples.len(), "max_dimension": max_dimension,
        "stage_ns": stage.as_nanos(), "max_abs_error": abs,
        "max_rel_error": rel, "max_backward_error": backward,
    }))
}

#[derive(Default)]
pub(crate) struct TimedDense {
    solver: LinearSolver,
    metrics: DenseMetrics,
}
impl StageSolver for TimedDense {
    fn solve_stage(&mut self, a: &Matrix, b: &[f64], key: FactorKey) -> Result<Vec<f64>> {
        Ok(self
            .solver
            .solve_impl::<true>(a, b, key, &mut self.metrics)?
            .x)
    }
}

/// Cold-cache dense baseline. `factor_ns` and `solve_ns` time numeric LU and
/// the stage substitutions only. Inverse work for the condition check is
/// separate. NNZ sums count actual factorizations (not hits), L + U minus
/// the implicit unit diagonal of L. Bytes are the largest single resident
/// factor, including the original matrix, scales, and permutations, not RSS.
pub fn dense(samples: &[Sample]) -> Result<Value> {
    let mut backend = TimedDense::default();
    let mut report = compare(samples, &mut backend)?;
    let stats = backend.solver.stats();
    let m = backend.metrics;
    report["hits"] = json!(stats.hits);
    report["invalidations"] = json!(stats.invalidations);
    report["factorizations"] = json!(stats.factorizations);
    report["factor_ns"] = json!(m.factor.as_nanos());
    report["condition_ns"] = json!(m.condition.as_nanos());
    report["solve_ns"] = json!(m.solve.as_nanos());
    report["input_nnz"] = json!(m.input_nnz);
    report["factor_nnz"] = json!(m.factor_nnz);
    report["fill_ratio"] = json!(m.factor_nnz as f64 / m.input_nnz as f64);
    report["peak_factor_bytes"] = json!(m.peak_factor_bytes);
    Ok(report)
}
