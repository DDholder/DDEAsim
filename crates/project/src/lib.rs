//! DDEA project documents, validation and portable resource snapshots.
//! Reading a document never authorizes, loads, or executes its contents.
mod canonical;
mod circuit;
pub use circuit::check_wiring_version;
pub use circuit::circuit_plan;
mod composition;
pub mod control_inspection;
mod control_plan;
pub use control_plan::{control_capabilities, control_plan, recorded_control_outputs};
mod control_time;
pub use control_time::control_ticks;
mod coupled_buck;
mod input;
mod instances;
mod overrides;
mod references;
mod sampled_pi;
mod signals;
mod snapshot;
pub mod tree;
mod validation;
mod voltage_observations;

use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
};

pub use canonical::canonical_json;
pub use composition::{prepare_entry, prepare_input, project_circuit_l1, resolve_experiment_root};
pub use coupled_buck::{
    BuckGateDrive, BuckLoad, BuckPlant, BuckTiming, CoupledBuck, DynamicLoad, circuit_controller,
    compile_coupled_buck,
};
pub use input::{parse_json, read_json};
pub use instances::*;
pub use sampled_pi::{SampledPi, sampled_pi};
pub use signals::{ControlSource, DutySource, ResistanceInput, circuit_loads};
pub use snapshot::{
    instance_plan, lock_project, read_verified_models, sha256, validate_snapshot, verify_snapshot,
};
pub use tree::{
    AffectedConnection, ClockPlan, Connection as TreeConnection, Endpoint as TreeEndpoint,
    ExternalDiffItem, ExternalDiffReport, MAX_CONNECTIONS, MAX_DEPTH, MAX_INSTANCES, ProbeTreeNode,
    ResolvedTree, compute_known_digests, diff_project_tree, freeze_tree_snapshot,
    inspect_project_tree, lock_tree_snapshot, normalize_run_plan, prepare_tree_entry,
    prepare_tree_input, resolve_project_tree, validate_circuit_netlist, verify_tree_snapshot,
};
pub use validation::{validate_model, validate_project};
pub use voltage_observations::{VoltageObservations, VoltagePair};

/// Check the project root from a record before touching the filesystem.
/// Neither replay nor offline inspection should follow UNC or device paths.
pub fn local_root(path: &Path) -> bool {
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    }
    #[cfg(not(windows))]
    true
}

#[derive(Debug, Clone)]
pub struct Project {
    pub source: PathBuf,
    pub document: Value,
}

/// Source and instance paths are relative to the experiment root (empty key).
struct Tree {
    templates: BTreeMap<String, Value>,
    nodes: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq)]
pub struct Effective {
    pub parameters: BTreeMap<String, f64>,
    pub fidelity: String,
}

/// The on-disk object has exactly three fields: model, resources, digest.
pub type Snapshot = Value;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub pointer: String,
    pub message: String,
    // 仅用于本地反查，不增加旧版诊断的序列化字段。
    #[serde(skip)]
    pub origin: Option<Box<control_inspection::Origin>>,
}

/// Downcast an `anyhow::Error` to this type to report all failures in source order.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Diagnostics(pub Vec<Diagnostic>);

impl Diagnostics {
    pub fn one(
        code: impl Into<String>,
        pointer: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        let mut errors = Self::default();
        errors.push(code, pointer, message);
        errors
    }

    pub fn push(
        &mut self,
        code: impl Into<String>,
        pointer: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.0.push(Diagnostic {
            origin: None,
            code: code.into(),
            pointer: pointer.into(),
            message: message.into(),
        });
    }

    fn check(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(self.into())
        }
    }
}

impl fmt::Display for Diagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, error) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{} {}: {}", error.code, error.pointer, error.message)?;
        }
        Ok(())
    }
}
impl std::error::Error for Diagnostics {}

pub fn read_project(source: impl AsRef<Path>) -> Result<Project> {
    let source = source.as_ref().to_path_buf();
    Ok(Project {
        document: read_json(&source)?,
        source,
    })
}

pub fn prepare_project(source: impl AsRef<Path>) -> Result<Snapshot> {
    prepare_entry(source).map(|(_, snapshot)| snapshot)
}
