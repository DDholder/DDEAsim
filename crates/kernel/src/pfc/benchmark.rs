use super::{Checkpoint, Frame, Run, WINDOW, advance, settle};
use crate::pfc_plant::{CYCLES_PER_LINE, Plant};
use crate::{StageSolver, replay};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::time::Instant;

fn trace(start: Checkpoint, solver: &mut impl StageSolver) -> Result<(Run, Vec<Frame>, u128)> {
    let mut frames = Vec::with_capacity(3 * WINDOW as usize);
    let t = Instant::now();
    let run = advance(
        start.plant,
        start,
        WINDOW,
        Default::default(),
        solver,
        |f| {
            frames.push(f);
            Ok(())
        },
    )?;
    Ok((run, frames, t.elapsed().as_nanos()))
}

/// Replay one mains period with identical dense-captured matrices and RHSs,
/// then propagate both backends independently for all ten periods. Pass two
/// fresh candidate instances so the second measurement starts with empty LU.
pub fn compare_backend(
    replay_solver: &mut impl StageSolver,
    live_solver: &mut impl StageSolver,
) -> Result<Value> {
    let plant = Plant::default();
    let cp = settle(plant, 60)?;
    let mut capture = replay::Capture::default();
    advance(
        plant,
        cp,
        CYCLES_PER_LINE,
        Default::default(),
        &mut capture,
        |_| Ok(()),
    )?;
    let dense = replay::dense(&capture.samples)?;
    let other = replay::compare(&capture.samples, replay_solver)?;
    ensure!(
        other["max_rel_error"].as_f64().is_some_and(|e| e <= 1e-10),
        "PFC: stage mismatch: {other}"
    );
    drop(capture);

    // The standalone KLU adapter collects per-operation timings during
    // propagation as well as replay. Include dense instrumentation here too.
    let (baseline, reference, dense_ns) = trace(cp, &mut replay::TimedDense::default())?;
    let (actual, frames, live_ns) = trace(cp, live_solver)?;
    ensure!(
        baseline.counts == actual.counts,
        "PFC: step/event counts differ: {:?} vs {:?}",
        baseline.counts,
        actual.counts
    );
    let (mut max_i, mut max_v) = (0_f64, 0_f64);
    for (a, b) in reference.iter().zip(&frames) {
        ensure!(
            a.sequence == b.sequence
                && a.cycle == b.cycle
                && a.interval == b.interval
                && a.left_mode == b.left_mode,
            "PFC: first different appointment at sequence {}",
            a.sequence
        );
        let di = (a.end.current_a - b.end.current_a).abs();
        let dv = (a.end.bus_v - b.end.bus_v).abs();
        ensure!(
            di <= 1e-6 + 1e-5 * a.end.current_a.abs() && dv <= 1e-6 + 1e-5 * a.end.bus_v.abs(),
            "PFC: trajectory mismatch at sequence {}: {di} A, {dv} V",
            a.sequence
        );
        max_i = max_i.max(di);
        max_v = max_v.max(dv);
    }
    Ok(json!({
        "dense_replay": dense, "candidate_replay": other,
        "live": {"cycles": WINDOW, "accepted": frames.len(), "rejected": actual.counts.rejected,
            "switches": actual.counts.switches, "reversals": actual.counts.reversals,
            "max_current_error_a": max_i, "max_bus_error_v": max_v,
            "dense_ns": dense_ns, "candidate_ns": live_ns}
    }))
}
