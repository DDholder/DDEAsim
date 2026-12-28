//! Modified nodal analysis, TR-BDF2 integration and hybrid switching.
//!
//! SI units; current flows from `p` to `n`. Ground (`"0"`) has no MNA row.
//! Each [`CircuitPlan`] is immutable. Clones share the identity required by
//! [`Snapshot`]; recompilation invalidates such in-process checkpoints.
//!
//! ```
//! use ddea_kernel::{CircuitPlan, Element, Kind, LinearSolver, Stepper, Storage, from_storage};
//! # fn main() -> anyhow::Result<()> {
//! let plan = CircuitPlan::new(vec![
//!     Element::new(Kind::R, "R", "out", "0", 1000.),
//!     Element::new(Kind::C, "C", "out", "0", 1e-6),
//! ])?;
//! let initial = from_storage(&plan, &Storage::from([("C".into(), 1.)]), 0.)?;
//! let mut solver = LinearSolver::default();
//! let trial = Stepper::new(&plan, &mut solver).trial(&initial, 50e-6, Default::default())?;
//! let accepted = trial.second_half.end;
//! assert!(accepted.x[0] < initial.x[0]);
//! # Ok(()) }
//! ```
//!
//! Use [`run_switching`] for an ordered gate table, or [`Transient`] for
//! incremental controller appointments. Both locate natural roots internally.
//! Limit the step to resolve the excitation bandwidth: finite subdivision
//! cannot guarantee discovery of every arbitrarily narrow pulse.
#![forbid(unsafe_code)]

mod bracket;
mod charge;
mod circuit;
mod devices;
mod events;
mod initial;
mod llc;
pub mod llc_reference;
mod magnetics;
pub mod pfc;
pub mod pfc_plant;
mod pfm;
mod power;
mod project;
pub mod replay;
mod solver;
mod stepper;
mod switching;
mod transient;

pub use bracket::*;
pub use charge::*;
pub use circuit::*;
pub use devices::*;
pub use events::*;
pub use initial::*;
pub use llc::*;
pub use magnetics::*;
pub use pfm::*;
pub use power::{ComponentPower, MeasurementWork, PowerReading};
pub use project::*;
pub use solver::*;
pub use stepper::*;
pub use switching::*;
pub use transient::*;

/// Solve a single integration stage. Alternative backends must validate the
/// original equations and may reuse factors only for identical coefficients.
pub trait StageSolver {
    fn solve_stage(&mut self, a: &Matrix, b: &[f64], key: FactorKey) -> anyhow::Result<Vec<f64>>;
}

impl StageSolver for LinearSolver {
    fn solve_stage(&mut self, a: &Matrix, b: &[f64], key: FactorKey) -> anyhow::Result<Vec<f64>> {
        self.stage::<false>(a, b, key, &mut solver::DenseMetrics::default())
    }
}

fn positive(x: f64) -> bool {
    x > 0.0 && x.is_finite()
}
