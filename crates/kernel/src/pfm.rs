//! Cycle-boundary PFM loads for a complementary half bridge (seconds, Hz).
use crate::{Frame, Sample, positive};
use anyhow::{Result, anyhow, ensure};

/// Commanded gates, not conduction modes: diodes can conduct during `Off`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeGate {
    Off,
    High,
    Low,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PfmEdge {
    pub time: f64,
    pub gate: BridgeGate,
    pub version: u64,
    /// Absolute time of the next cycle boundary, not an extra gate event.
    pub cycle_end: f64,
    /// Only on turn-on edges: integrate commutation from here up to `time`.
    pub dead_time_start: Option<f64>,
}

impl PfmEdge {
    /// Use the accepted physical left limit, even for a zero-width dead time
    /// with two ordered microsteps. A missing left sample is not a zero Vds.
    pub fn pre_turn_on(self, frame: &Frame) -> Result<Option<&Sample>> {
        ensure!(frame.time == self.time, "PFM: wrong observation time");
        if self.gate == BridgeGate::Off {
            return Ok(None);
        }
        let left = frame
            .left
            .as_ref()
            .ok_or_else(|| anyhow!("PFM: missing turn-on left limit"))?;
        Ok(Some(left))
    }
}

#[derive(Clone, Debug)]
struct Cycle {
    edges: [PfmEdge; 4],
    cursor: usize,
    correction: f64,
}

/// A single timer. Reloading replaces the entire uncommitted cycle, including
/// its boundary edge. Once that edge commits, the period is latched.
#[derive(Clone, Debug, Default)]
pub struct PfmSchedule {
    boundary: f64,
    correction: f64,
    version: u64,
    cycle: Option<Cycle>,
}

impl PfmSchedule {
    pub fn load(&mut self, frequency: f64, dead_time: f64) -> Result<()> {
        ensure!(
            self.cycle.as_ref().is_none_or(|c| c.cursor == 0),
            "PFM: cycle already latched"
        );
        let period = frequency.recip();
        let half = period * 0.5;
        ensure!(
            positive(frequency) && positive(period),
            "PFM: invalid frequency {frequency}"
        );
        ensure!(
            dead_time >= 0. && dead_time < half,
            "PFM: invalid dead time {dead_time}"
        );

        // Compensate period accumulation, never advancing the clock on reload.
        let start = self.boundary;
        let adjusted = period - self.correction;
        let end = start + adjusted;
        let mid = start + half;
        let high = start + dead_time;
        let low = mid + dead_time;
        ensure!(
            end.is_finite()
                && high < mid
                && low < end
                && (dead_time == 0. || (start < high && mid < low)),
            "PFM: unresolved timing at {start}"
        );
        let version = self
            .version
            .checked_add(1)
            .ok_or_else(|| anyhow!("PFM: version overflow"))?;
        let edge = |time, gate, dead_time_start| PfmEdge {
            time,
            gate,
            version,
            cycle_end: end,
            dead_time_start,
        };
        self.cycle = Some(Cycle {
            edges: [
                edge(start, BridgeGate::Off, None),
                edge(high, BridgeGate::High, Some(start)),
                edge(mid, BridgeGate::Off, None),
                edge(low, BridgeGate::Low, Some(mid)),
            ],
            cursor: 0,
            correction: (end - start) - adjusted,
        });
        self.version = version;
        Ok(())
    }

    /// Trial steps may inspect the next boundary repeatedly without consuming it.
    pub fn pending(&self) -> &[PfmEdge] {
        self.cycle.as_ref().map_or(&[], |c| &c.edges[c.cursor..])
    }

    /// Call only after acceptance. Stale queue entries and earlier accepted
    /// roots do not fire. Skipping, duplicating or reordering an edge is an error.
    pub fn commit(&mut self, edge: PfmEdge, accepted_time: f64) -> Result<bool> {
        ensure!(
            accepted_time.is_finite() && accepted_time >= 0.,
            "PFM: invalid accepted time"
        );
        if edge.version < self.version {
            return Ok(false);
        }
        let cycle = self
            .cycle
            .as_mut()
            .ok_or_else(|| anyhow!("PFM: no pending cycle"))?;
        ensure!(cycle.edges[cycle.cursor] == edge, "PFM: unexpected edge");
        ensure!(
            accepted_time <= edge.time,
            "PFM: missed edge at {}",
            edge.time
        );
        if accepted_time < edge.time {
            return Ok(false);
        }
        cycle.cursor += 1;
        if cycle.cursor == cycle.edges.len() {
            self.boundary = edge.cycle_end;
            self.correction = cycle.correction;
            self.cycle = None;
        }
        Ok(true)
    }
}

/// Expand `(frequency_hz, dead_time_seconds)` loads starting at zero. Each
/// cycle contributes exactly Off, High, Off, Low, with no final stop edge.
pub fn pfm_edges(periods: &[(f64, f64)]) -> Result<Vec<PfmEdge>> {
    let mut timer = PfmSchedule::default();
    let mut edges = Vec::with_capacity(4 * periods.len());
    for &(frequency, dead_time) in periods {
        timer.load(frequency, dead_time)?;
        while let Some(&edge) = timer.pending().first() {
            ensure!(
                timer.commit(edge, edge.time)?,
                "PFM: failed to commit current edge"
            );
            edges.push(edge);
        }
    }
    Ok(edges)
}
