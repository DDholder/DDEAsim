//! Piecewise-linear charge storage. Inside a segment, dQ/dt = C dV/dt:
//! stamp the slope in E, not Q/V. At a knot both segments share the same
//! charge, so switching the stamp requires no voltage reset or impulse.
use crate::{Direction, FactorKey, positive};
use anyhow::{Result, anyhow, ensure};

/// A passive Q(V) table in volts and coulombs, without extrapolation.
#[derive(Clone, Debug)]
pub struct ChargeCurve {
    points: Vec<(f64, f64)>,
    slopes: Vec<f64>,
}

/// The active interval of one device. Copy it and the factor key together
/// for a speculative transition; commit only after accepting the root.
#[derive(Clone, Copy, Debug)]
pub struct ChargeSegment<'a> {
    curve: &'a ChargeCurve,
    index: usize,
}

impl ChargeCurve {
    /// Both coordinates must increase strictly. A nonzero charge reference
    /// is allowed; only charge differences enter the dynamics.
    pub fn new(points: &[(f64, f64)]) -> Result<Self> {
        ensure!(points.len() >= 2, "Q(V): at least two points required");
        let mut slopes = Vec::with_capacity(points.len() - 1);
        for (i, pair) in points.windows(2).enumerate() {
            let dv = pair[1].0 - pair[0].0;
            let dq = pair[1].1 - pair[0].1;
            ensure!(
                positive(dv) && positive(dq),
                "Q(V): segment {i} requires finite, strictly increasing voltage and charge with finite spans"
            );
            let c = dq / dv;
            ensure!(positive(c), "Q(V): invalid capacitance in segment {i}");
            slopes.push(c);
        }
        Ok(Self {
            points: points.to_vec(),
            slopes,
        })
    }

    pub fn points(&self) -> &[(f64, f64)] {
        &self.points
    }

    pub fn charge(&self, v: f64) -> Result<f64> {
        self.segment(v, Direction::Rising)?.charge(v)
    }

    /// Right-hand slope at internal knots; the last knot uses the last slope.
    pub fn capacitance(&self, v: f64) -> Result<f64> {
        Ok(self.segment(v, Direction::Rising)?.capacitance())
    }

    /// Initialize on the outgoing side of an internal knot. At the two
    /// endpoints only the interval inside the tabulated domain is available.
    pub fn segment(&self, v: f64, direction: Direction) -> Result<ChargeSegment<'_>> {
        ensure!(
            self.points[0].0 <= v && v <= self.points[self.slopes.len()].0,
            "Q(V): voltage {v} outside table"
        );
        let end = self
            .points
            .partition_point(|&(x, _)| x < v || (x == v && direction == Direction::Rising));
        Ok(ChargeSegment {
            curve: self,
            index: end.clamp(1, self.slopes.len()) - 1,
        })
    }
}

impl ChargeSegment<'_> {
    pub fn index(&self) -> usize {
        self.index
    }

    pub fn capacitance(&self) -> f64 {
        self.curve.slopes[self.index]
    }

    /// Evaluate the affine law anchored at the first knot, returning exact
    /// tabulated charges at both ends even when the slope rounded.
    pub fn charge(&self, v: f64) -> Result<f64> {
        let (v0, q0) = self.curve.points[self.index];
        let (v1, q1) = self.curve.points[self.index + 1];
        ensure!(
            v0 <= v && v <= v1,
            "Q(V): voltage {v} outside segment {}",
            self.index
        );
        Ok(if v == v1 {
            q1
        } else {
            (v - v0).mul_add(self.capacitance(), q0).clamp(q0, q1)
        })
    }

    /// Next internal event voltage in the requested direction, if any.
    pub fn boundary(&self, direction: Direction) -> Option<f64> {
        let knot = self.index + usize::from(direction == Direction::Rising);
        (knot > 0 && knot < self.curve.slopes.len()).then(|| self.curve.points[knot].0)
    }

    /// After locating and reintegrating to a directional root, switch exactly
    /// one interval. Use the indicator's voltage tolerance. The shared circuit
    /// key advances even on a return to a previously visited interval.
    pub fn cross(
        &mut self,
        direction: Direction,
        voltage: f64,
        tolerance: f64,
        key: &mut FactorKey,
    ) -> Result<()> {
        let knot = self
            .boundary(direction)
            .ok_or_else(|| anyhow!("Q(V): no {direction:?} boundary in segment {}", self.index))?;
        ensure!(
            tolerance.is_finite() && tolerance >= 0. && (voltage - knot).abs() <= tolerance,
            "Q(V): voltage {voltage} not at {direction:?} boundary {knot} within tolerance {tolerance}"
        );
        key.coefficients = key
            .coefficients
            .checked_add(1)
            .ok_or_else(|| anyhow!("Q(V): coefficient version overflow"))?;
        match direction {
            Direction::Rising => self.index += 1,
            Direction::Falling => self.index -= 1,
        }
        Ok(())
    }
}
