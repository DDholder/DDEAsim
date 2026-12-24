use anyhow::{Context, Result};
use ddea_project::{Diagnostics, Project, lock_project};
use serde_json::json;
use std::path::{Path, PathBuf};

/// Host-defined dependency closure, not a format read from project JSON.
#[derive(Clone, Debug)]
pub struct BuildInputs {
    pub sources: Vec<String>,
    pub headers: Vec<String>,
    pub generated_interface: String,
    pub toolchain: String,
    pub architecture: String,
    pub options: Vec<String>,
}

/// Hash checked binary inputs and their roles. Header discovery order does not
/// matter, but translation-unit order and argument boundaries do.
pub fn build_cache_key(root: &Path, inputs: &BuildInputs) -> Result<String> {
    let blank = |s: &String| s.trim_matches([' ', '\n', '\r', '\t']).is_empty() || s.contains('\0');
    if root.as_os_str().is_empty()
        || inputs.sources.is_empty()
        || inputs.headers.is_empty()
        || blank(&inputs.generated_interface)
        || blank(&inputs.toolchain)
        || blank(&inputs.architecture)
        || inputs.options.iter().any(blank)
    {
        return Err(
            Diagnostics::one("build.inputs", "", "Incomplete controlled build inputs").into(),
        );
    }
    let mut headers = inputs.headers.clone();
    headers.sort_unstable();
    let files: Vec<_> = inputs
        .sources
        .iter()
        .chain(&headers)
        .chain([&inputs.generated_interface])
        .map(|path| json!({"relativePath":path}))
        .collect();
    let snapshot = lock_project(&Project {
        source: root.join("build.ddea"),
        document: json!({"profile":"ddea.fixture-build.v1", "sourceCount":inputs.sources.len(),
            "toolchain":inputs.toolchain, "architecture":inputs.architecture,
            "options":inputs.options, "resources":files}),
    })?;
    Ok(snapshot["digest"]
        .as_str()
        .context("Missing build digest")?
        .to_owned())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NativeAction {
    Build,
    Load,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NativeBoundary {
    Unavailable,
    FixtureWorker,
}

/// Read-only by default. A grant is local to one root, action and input digest;
/// it cannot be serialized or inferred from a cache hit.
#[derive(Default)]
pub struct TrustGate {
    root: PathBuf,
    key: String,
    action: Option<NativeAction>,
}

fn denied(reason: &str) -> anyhow::Error {
    Diagnostics::one("trust.denied", "", reason).into()
}

impl TrustGate {
    pub fn approve_fixture(
        root: &Path,
        inputs: &BuildInputs,
        action: NativeAction,
    ) -> Result<Self> {
        let root = root
            .canonicalize()
            .map_err(|_| denied("Cannot resolve the approved fixture root"))?;
        let key = build_cache_key(&root, inputs)?;
        Ok(Self {
            root,
            key,
            action: Some(action),
        })
    }

    /// Rehash immediately before each action. The controlled adapter must pin
    /// the files through use and separately verify the artifact and its ABI.
    pub fn authorize(
        &self,
        root: &Path,
        inputs: &BuildInputs,
        action: NativeAction,
        boundary: NativeBoundary,
    ) -> Result<()> {
        if self.action != Some(action) || self.key.is_empty() {
            return Err(denied("No fixture approval for this action; read-only"));
        }
        if boundary != NativeBoundary::FixtureWorker {
            return Err(denied("Controlled fixture worker unavailable; read-only"));
        }
        if root.as_os_str().is_empty() || root.canonicalize().ok().as_ref() != Some(&self.root) {
            return Err(denied("Outside the approved fixture root"));
        }
        if build_cache_key(&self.root, inputs)? != self.key {
            return Err(denied("Build inputs changed; fresh approval required"));
        }
        Ok(())
    }
}
