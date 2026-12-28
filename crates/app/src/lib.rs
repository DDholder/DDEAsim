//! Read-only waveform analysis, run comparison and preview.
mod waveform;
pub use waveform::*;
mod envelope;
pub use envelope::*;
mod metrics;
pub use metrics::*;
mod diff;
pub use diff::*;
mod fixture;
pub use fixture::*;
mod export;
pub use export::*;
mod run;
pub use run::*;
mod regression;
pub use regression::*;
mod shm;
pub use shm::*;
pub mod cblock_header;
pub mod cblock_vectors;
pub mod native_circuit;
pub use cblock_header::*;
pub mod pcb;
pub mod project_tree;
pub use project_tree::*;
pub mod tuning;
pub use tuning::*;
pub mod model_diff;
pub use model_diff::*;
pub mod short_window;
pub use short_window::*;
pub mod sweep_overlay;
pub use sweep_overlay::*;
pub mod batch;
pub use batch::*;
pub mod report;
pub use report::*;
pub mod cblock_build;
pub use cblock_build::*;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Diagnostic {
    pub code: String,
    pub pointer: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub signal_id: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub line: usize,
    pub message: String,
    #[serde(skip)]
    related: Box<[Diagnostic]>,
}
fn is_zero(n: &usize) -> bool {
    *n == 0
}
impl Diagnostic {
    /// Keep a primary error for typed callers, but expose the whole batch on the wire.
    pub fn into_list(mut self) -> Vec<Self> {
        let rest = std::mem::take(&mut self.related);
        std::iter::once(self).chain(rest).collect()
    }

    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            ..Self::default()
        }
    }
    fn signal(mut self, id: &str) -> Self {
        self.signal_id = id.into();
        self
    }
    fn at(mut self, pointer: impl Into<String>) -> Self {
        self.pointer = pointer.into();
        self
    }
}
impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}: {}", self.code, self.pointer, self.message)
    }
}
impl std::error::Error for Diagnostic {}
type Result<T, E = Diagnostic> = std::result::Result<T, E>;

fn u32_at(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}
fn u64_at(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}
fn f64_at(data: &[u8], offset: usize) -> f64 {
    f64::from_bits(u64_at(data, offset))
}
fn cstr(data: &[u8]) -> String {
    String::from_utf8_lossy(data.split(|b| *b == 0).next().unwrap_or_default()).into_owned()
}
