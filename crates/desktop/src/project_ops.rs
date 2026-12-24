use crate::payload;
use anyhow::{Context, Result, bail};
use ddea_app::cblock_header::{CBlockSpec, generate_cblock_header, parse_and_diff_cblock_header};
use ddea_app::project_tree::{
    diff_composite_project, inspect_composite_project, validate_composite_document,
};
use ddea_app::tuning::{
    ControlCanvasSubgraph, TuningAnalyzeRequest, analyze_tuning, compile_control_canvas,
};
use ddea_project::{
    ExternalDiffItem, Project, canonical_json, lock_tree_snapshot, read_json, resolve_project_tree,
    sha256,
};
use ddea_runtime::{BuildInputs, NativeAction, NativeBoundary, TrustGate, build_cache_key};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf, absolute},
};
use tempfile::NamedTempFile;

#[derive(Default)]
pub struct HostTrustPin {
    pub granted: bool,
    pub project_root: Option<PathBuf>,
    pub pinned_digest: Option<String>,
    pub build_cache_key: Option<String>,
    pub build_inputs: Option<BuildInputs>,
    pub runtime_gate: Option<TrustGate>,
    pub read_only_reason: Option<String>,
}

impl HostTrustPin {
    pub fn to_status_payload(&self) -> Value {
        payload::trust_status(
            self.granted,
            self.pinned_digest.as_deref(),
            self.read_only_reason.as_deref(),
        )
    }

    pub fn revoke(&mut self, reason: impl Into<String>) {
        self.granted = false;
        self.project_root = None;
        self.pinned_digest = None;
        self.build_cache_key = None;
        self.build_inputs = None;
        self.runtime_gate = None;
        self.read_only_reason = Some(reason.into());
    }
}

#[derive(Default)]
pub struct ProjectOps {
    pub entry_path: Option<PathBuf>,
    pub root_path: Option<PathBuf>,
    pub redirected_from_entry: bool,
    pub current_document: Option<Value>,
    pub root_document: Option<Value>,
    pub entry_digest: Option<String>,
    pub known_digests: BTreeMap<String, String>,
    pub saved_revision: u64,
    pub trust: HostTrustPin,
}

pub fn without_view(mut doc: Value) -> Value {
    if let Some(obj) = doc.as_object_mut() {
        obj.remove("view");
    }
    doc
}

pub fn template_digest(doc: &Value) -> String {
    sha256(canonical_json(&without_view(doc.clone())).as_bytes())
}

// JSON.stringify(10.0) sends 10, but the record format distinguishes the two.
// Recover only unchanged, exactly representable integral floats from the loaded
// root. Never copy missing fields, changed parameters or edited array contents.
fn restore_float_kinds(original: &Value, incoming: &mut Value) {
    match (original, incoming) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, value) in b {
                if let Some(old) = a.get(key) {
                    restore_float_kinds(old, value);
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for (old, value) in a.iter().zip(b) {
                restore_float_kinds(old, value);
            }
        }
        (Value::Number(old), Value::Number(value))
            if old.is_f64()
                && value.as_i64().is_some_and(|n| n.unsigned_abs() < (1 << 53))
                && old.as_f64() == value.as_f64() =>
        {
            *value = old.clone();
        }
        _ => {}
    }
}

fn canonical_dir(path: &Path) -> Result<PathBuf> {
    let abs = absolute(path)?;
    Ok(abs.canonicalize().unwrap_or(abs))
}

#[derive(Default)]
struct BuildInputAccumulator {
    sources: Vec<String>,
    seen_sources: BTreeSet<String>,
    headers: BTreeSet<String>,
    generated_interfaces: Vec<String>,
    options: Vec<String>,
    seen_options: BTreeSet<String>,
    toolchain: Option<String>,
    architecture: Option<String>,
}

impl BuildInputAccumulator {
    fn collect(&mut self, doc: &Value, subdir: Option<&str>) {
        let prefix_path = |raw: &str| -> String {
            let norm = raw.replace('\\', "/");
            match subdir {
                Some(sub) => {
                    if norm == "." {
                        sub.to_owned()
                    } else {
                        format!("{sub}/{norm}")
                    }
                }
                None => norm,
            }
        };
        let mut collect_obj = |cb: &Value| {
            let has_sources = cb["sources"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|v| v.as_str().is_some()));
            for s in cb["sources"].as_array().into_iter().flatten() {
                if let Some(s) = s.as_str() {
                    let p = prefix_path(s);
                    if self.seen_sources.insert(p.clone()) {
                        self.sources.push(p);
                    }
                }
            }
            if !has_sources {
                return;
            }
            for h in cb["headers"].as_array().into_iter().flatten() {
                if let Some(h) = h.as_str() {
                    self.headers.insert(prefix_path(h));
                }
            }
            if let Some(gi) = cb["generatedInterface"].as_str()
                && !gi.trim().is_empty()
            {
                let p = prefix_path(gi);
                if !self.generated_interfaces.contains(&p) {
                    self.generated_interfaces.push(p);
                }
            }
            if self.toolchain.is_none()
                && let Some(tc) = cb["toolchain"].as_str()
                && !tc.trim().is_empty()
            {
                self.toolchain = Some(tc.to_owned());
            }
            if self.architecture.is_none()
                && let Some(arch) = cb["architecture"].as_str()
                && !arch.trim().is_empty()
            {
                self.architecture = Some(arch.to_owned());
            }
            for inc in cb["includeDirs"].as_array().into_iter().flatten() {
                if let Some(inc) = inc.as_str()
                    && !inc.trim().is_empty()
                {
                    let opt = format!("-I{}", prefix_path(inc.trim()));
                    if self.seen_options.insert(opt.clone()) {
                        self.options.push(opt);
                    }
                }
            }
            match &cb["defines"] {
                Value::Array(arr) => {
                    for def in arr {
                        if let Some(def) = def.as_str()
                            && !def.trim().is_empty()
                        {
                            let opt = format!("-D{}", def.trim());
                            if self.seen_options.insert(opt.clone()) {
                                self.options.push(opt);
                            }
                        }
                    }
                }
                Value::Object(map) => {
                    for (k, v) in map {
                        if k.trim().is_empty() {
                            continue;
                        }
                        let opt = match v {
                            Value::Null => format!("-D{}", k.trim()),
                            Value::String(s) => format!("-D{}={s}", k.trim()),
                            other => format!("-D{}={other}", k.trim()),
                        };
                        if self.seen_options.insert(opt.clone()) {
                            self.options.push(opt);
                        }
                    }
                }
                _ => {}
            }
            for opt in cb["options"].as_array().into_iter().flatten() {
                if let Some(opt) = opt.as_str() {
                    let opt_s = opt.to_owned();
                    if self.seen_options.insert(opt_s.clone()) {
                        self.options.push(opt_s);
                    }
                }
            }
        };

        if let Some(cb) = doc.get("cblock").filter(|v| v.is_object()) {
            collect_obj(cb);
        }
        if let Some(cb) = doc
            .pointer("/experiment/workload/cblock")
            .filter(|v| v.is_object())
        {
            collect_obj(cb);
        }
        for comp in doc["components"].as_array().into_iter().flatten() {
            if comp["type"] == "CBlock" {
                collect_obj(comp);
            }
        }
    }
}

pub fn extract_tree_build_inputs(
    doc: &Value,
    templates: Option<&BTreeMap<String, Value>>,
) -> Option<BuildInputs> {
    let mut acc = BuildInputAccumulator::default();
    acc.collect(doc, None);

    if let Some(tmpls) = templates {
        for (src, tdoc) in tmpls {
            let subdir = if src.is_empty() {
                None
            } else {
                src.rsplit_once('/').map(|(s, _)| s)
            };
            acc.collect(tdoc, subdir);
        }
    }

    if acc.sources.is_empty() {
        return None;
    }

    let primary_generated_interface = if acc.generated_interfaces.is_empty() {
        String::new()
    } else {
        let first = acc.generated_interfaces.remove(0);
        for extra in acc.generated_interfaces {
            acc.headers.insert(extra);
        }
        first
    };

    Some(BuildInputs {
        sources: acc.sources,
        headers: acc.headers.into_iter().collect(),
        generated_interface: primary_generated_interface,
        toolchain: acc.toolchain.unwrap_or_else(|| "MSVC".to_owned()),
        architecture: acc.architecture.unwrap_or_else(|| "x64".to_owned()),
        options: acc.options,
    })
}

pub fn requires_native_trust(doc: &Value, templates: Option<&BTreeMap<String, Value>>) -> bool {
    let is_native_mode = |d: &Value| {
        matches!(
            d.pointer("/experiment/workload/mode")
                .and_then(Value::as_str),
            Some("native" | "native-hardware")
        )
    };
    if is_native_mode(doc) || extract_tree_build_inputs(doc, None).is_some() {
        return true;
    }
    if let Some(tmpls) = templates {
        return tmpls
            .values()
            .any(|t| is_native_mode(t) || extract_tree_build_inputs(t, None).is_some());
    }
    false
}

fn compute_closure_digest(source_path: &Path, doc: &Value) -> Result<(PathBuf, String)> {
    let abs = absolute(source_path)?;
    let proj = Project {
        source: abs.clone(),
        document: doc.clone(),
    };
    if let Ok(resolved) = resolve_project_tree(&proj) {
        let root_dir = resolved
            .root_path
            .parent()
            .map(canonical_dir)
            .transpose()?
            .unwrap_or_else(|| PathBuf::from("."));
        let snap = lock_tree_snapshot(&proj)?;
        let digest = snap["digest"]
            .as_str()
            .context("Missing snapshot digest")?
            .to_owned();
        return Ok((root_dir, digest));
    }
    let root_dir = abs
        .parent()
        .map(canonical_dir)
        .transpose()?
        .unwrap_or_else(|| PathBuf::from("."));
    Ok((root_dir, template_digest(doc)))
}

fn compute_native_cache_key(
    project_root: &Path,
    closure_digest: &str,
    build_inputs: Option<&BuildInputs>,
) -> Result<(String, Option<TrustGate>)> {
    if let Some(inputs) = build_inputs {
        if !inputs.headers.is_empty() && !inputs.generated_interface.is_empty() {
            let key = build_cache_key(project_root, inputs)?;
            let gate = TrustGate::approve_fixture(project_root, inputs, NativeAction::Load)?;
            return Ok((key, Some(gate)));
        }
        // Sources declared without headers/generatedInterface: hash all sources, headers,
        // options, and closure digest on disk.
        let mut file_hashes = Vec::new();
        let extra_gi: Vec<&String> = if inputs.generated_interface.is_empty() {
            Vec::new()
        } else {
            vec![&inputs.generated_interface]
        };
        for rel in inputs.sources.iter().chain(&inputs.headers).chain(extra_gi) {
            let norm = rel.replace('\\', "/");
            if norm.contains("..") || Path::new(&norm).is_absolute() {
                bail!("Unsafe C-Block source path: {rel}");
            }
            let bytes = fs::read(project_root.join(&norm))
                .with_context(|| format!("Missing C-Block file: {norm}"))?;
            file_hashes.push(json!({
                "relativePath": norm,
                "sha256": sha256(&bytes),
            }));
        }
        let key = sha256(
            canonical_json(&json!({
                "root": project_root.to_string_lossy(),
                "closureDigest": closure_digest,
                "toolchain": inputs.toolchain,
                "architecture": inputs.architecture,
                "options": inputs.options,
                "files": file_hashes,
            }))
            .as_bytes(),
        );
        return Ok((key, None));
    }
    let key = sha256(
        canonical_json(&json!({
            "root": project_root.to_string_lossy(),
            "closureDigest": closure_digest,
        }))
        .as_bytes(),
    );
    Ok((key, None))
}

impl ProjectOps {
    pub fn restore_editor_numbers(&self, kind: &str, payload: &mut Value) {
        let (path_key, doc_key) = match kind {
            "job.run" => ("sourcePath", "frozenDocument"),
            "project.save" | "project.validateTree" | "project.checkExternalDiff" => {
                ("path", "document")
            }
            _ => return,
        };
        if let (Some(root), Some(doc)) = (&self.root_path, &self.root_document)
            && payload[path_key].as_str().map(Path::new) == Some(root.as_path())
            && let Some(input) = payload.get_mut(doc_key)
        {
            restore_float_kinds(doc, input);
        }
    }

    /// Open and inspect a `.ddec` or `.ddea` project in read-only native-trust state.
    /// Returns `(project_loaded_payload, trust_status_payload, document_is_null)`.
    pub fn open_path(&mut self, path: &Path) -> (Value, Value, bool) {
        let abs = absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let report = inspect_composite_project(&abs);
        let doc_null = report.document.is_null();

        self.entry_path = Some(report.source_path.clone());
        self.root_path = Some(report.root_path.clone());
        self.redirected_from_entry = report.redirected_from_entry;
        self.current_document = if doc_null {
            None
        } else {
            Some(report.document.clone())
        };
        self.entry_digest = self.current_document.as_ref().map(template_digest);
        self.root_document = if doc_null {
            None
        } else if report.redirected_from_entry {
            report.root_document.clone()
        } else {
            Some(report.document.clone())
        };
        self.known_digests = report.known_digests.clone();
        self.saved_revision = 1;
        self.trust
            .revoke("Read-only inspection mode (native trust not granted)");

        let loaded = json!({
            "sourcePath": report.source_path,
            "document": report.document,
            "rootDocument": report.root_document,
            "tree": report.tree,
            "probeTree": report.probe_tree,
            "normalizedPlan": report.normalized_plan,
            "trustGranted": false,
            "readOnly": report.inspect_only,
            "knownDigests": report.known_digests,
            "diagnostics": report.diagnostics,
        });
        (loaded, self.trust.to_status_payload(), doc_null)
    }

    /// Save project document (`viewOnly` or full save), updating `known_digests` atomically
    /// so self-saves never trigger external-change alerts. `viewOnly` or view-only edits
    /// never invalidate an active `TrustGate`.
    /// Returns `(project_saved_payload, optional_trust_status_if_invalidated)`.
    pub fn save(
        &mut self,
        path: Option<&Path>,
        document: &Value,
        view_only: bool,
    ) -> Result<(Value, Option<Value>)> {
        let target = if let Some(p) = path {
            absolute(p)?
        } else if let Some(p) = &self.entry_path {
            p.clone()
        } else {
            bail!("No project path specified for save");
        };

        let doc_to_write = if view_only && target.is_file() {
            let mut existing = read_json(&target).unwrap_or_else(|_| document.clone());
            if let Some(obj) = existing.as_object_mut() {
                if let Some(view) = document.get("view") {
                    obj.insert("view".into(), view.clone());
                } else {
                    obj.remove("view");
                }
            }
            existing
        } else {
            document.clone()
        };

        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;

        let formatted = serde_json::to_string_pretty(&doc_to_write)? + "\n";
        let mut tmp = NamedTempFile::new_in(parent)?;
        tmp.write_all(formatted.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(&target).map_err(|e| e.error)?;

        let digest = template_digest(&doc_to_write);

        // Atomically update known_digests (or entry_digest when saving an experimentRoot alias)
        // so self-saves never trigger false external-diff modals.
        if self.entry_path.is_none() {
            self.entry_path = Some(target.clone());
            self.root_path = Some(target.clone());
        }
        let target_canon = target.canonicalize().unwrap_or_else(|_| target.clone());
        let is_root_file = self
            .root_path
            .as_ref()
            .is_some_and(|r| r.canonicalize().unwrap_or_else(|_| r.clone()) == target_canon);
        let is_entry_file = self
            .entry_path
            .as_ref()
            .is_some_and(|e| e.canonicalize().unwrap_or_else(|_| e.clone()) == target_canon);

        if is_entry_file {
            self.current_document = Some(doc_to_write.clone());
            self.entry_digest = Some(digest.clone());
        }
        if is_root_file {
            self.known_digests.insert(String::new(), digest.clone());
            self.root_document = Some(doc_to_write.clone());
            if !self.redirected_from_entry {
                self.current_document = Some(doc_to_write.clone());
                self.entry_digest = Some(digest.clone());
            }
        }
        if let Some(root_dir) = self.root_path.as_ref().and_then(|r| r.parent()) {
            let root_dir_canon = root_dir
                .canonicalize()
                .unwrap_or_else(|_| root_dir.to_path_buf());
            if let Ok(rel) = target_canon.strip_prefix(&root_dir_canon) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if self.known_digests.contains_key(&rel_str) {
                    self.known_digests.insert(rel_str, digest.clone());
                }
            }
        }

        if !view_only {
            self.saved_revision += 1;
        }

        let trust_update = if self.trust.granted && !view_only {
            let eff_path = if is_root_file && self.redirected_from_entry {
                self.root_path.as_deref().unwrap_or(&target)
            } else {
                self.entry_path.as_deref().unwrap_or(&target)
            };
            let still_matches = compute_closure_digest(eff_path, &doc_to_write)
                .is_ok_and(|(_, d)| self.trust.pinned_digest.as_deref() == Some(d.as_str()));
            if !still_matches {
                self.trust
                    .revoke("Model saved with non-view changes; native trust invalidated");
                Some(self.trust.to_status_payload())
            } else {
                None
            }
        } else {
            None
        };

        let payload = json!({
            "sourcePath": target,
            "digest": digest,
            "viewOnly": view_only,
            "savedRevision": self.saved_revision,
        });
        Ok((payload, trust_update))
    }

    /// Validate an in-memory project tree without modifying disk files or running native code.
    /// Returns `(project_treeValidated_payload, optional_trust_status_if_invalidated)`.
    pub fn validate_tree(
        &mut self,
        path: Option<&Path>,
        document: &Value,
    ) -> (Value, Option<Value>) {
        let eff_path = path
            .map(|p| absolute(p).unwrap_or_else(|_| p.to_path_buf()))
            .or_else(|| self.entry_path.clone());
        // Keep the alias paired with entry_path when validating the editable root.
        if !self.redirected_from_entry || eff_path == self.entry_path {
            self.current_document = Some(document.clone());
        }
        if document.get("experimentRoot").is_none() {
            if eff_path.as_ref() == self.root_path.as_ref() || !self.redirected_from_entry {
                self.root_document = Some(document.clone());
            }
        } else if let Some(rp) = &self.root_path {
            self.root_document = read_json(rp).ok().or(self.root_document.clone());
        }

        let report = validate_composite_document(eff_path.as_deref(), document);
        let trust_update = if self.trust.granted {
            let check_path = eff_path
                .as_deref()
                .or(self.root_path.as_deref())
                .unwrap_or_else(|| Path::new("unsaved.ddec"));
            let still_matches = compute_closure_digest(check_path, document)
                .is_ok_and(|(_, d)| self.trust.pinned_digest.as_deref() == Some(d.as_str()));
            if !still_matches {
                self.trust.revoke("Model edited; native trust invalidated");
                Some(self.trust.to_status_payload())
            } else {
                None
            }
        } else {
            None
        };

        let payload = json!({
            "valid": report.valid,
            "tree": report.tree,
            "probeTree": report.probe_tree,
            "normalizedPlan": report.normalized_plan,
            "diagnostics": report.diagnostics,
        });
        (payload, trust_update)
    }

    /// Check referenced templates (including nested descendants), `experimentRoot` alias,
    /// and root file on disk against `known_digests`.
    /// Returns `(external_diff_payload, has_changes, optional_trust_status_if_invalidated)`.
    pub fn check_external_diff(
        &mut self,
        path: Option<&Path>,
        document: Option<&Value>,
    ) -> (Value, bool, Option<Value>) {
        let req_path = path.map(|p| absolute(p).unwrap_or_else(|_| p.to_path_buf()));
        let is_alias_context = self.redirected_from_entry
            && (document.is_some_and(|d| d.get("experimentRoot").is_some())
                || req_path.as_ref().is_none_or(|rp| {
                    self.entry_path.as_ref().is_some_and(|ep| {
                        rp.canonicalize().unwrap_or_else(|_| rp.clone())
                            == ep.canonicalize().unwrap_or_else(|_| ep.clone())
                    })
                }));

        let (eff_root_path, eff_root_doc) = if is_alias_context {
            let rp = self.root_path.clone().or(req_path.clone());
            let rdoc = self
                .root_document
                .as_ref()
                .or(document)
                .or(self.current_document.as_ref());
            (rp, rdoc)
        } else {
            let rp = req_path
                .clone()
                .or_else(|| self.root_path.clone())
                .or_else(|| self.entry_path.clone());
            let rdoc = document
                .or(self.root_document.as_ref())
                .or(self.current_document.as_ref());
            (rp, rdoc)
        };

        let (Some(root_path), Some(doc)) = (eff_root_path, eff_root_doc) else {
            return (
                json!({
                    "hasChanges": false,
                    "breaking": false,
                    "items": [],
                    "affectedConnections": [],
                }),
                false,
                None,
            );
        };

        let mut report = diff_composite_project(&self.known_digests, &root_path, doc);

        // If opened via an experimentRoot alias, also detect external changes to the alias file itself.
        if self.redirected_from_entry
            && let (Some(ep), Some(known_entry)) = (&self.entry_path, &self.entry_digest)
            && ep.is_file()
            && let Ok(disk_entry) = read_json(ep)
            && &template_digest(&disk_entry) != known_entry
        {
            report.has_changes = true;
            let file_name = ep
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("entry")
                .to_owned();
            report.items.push(ExternalDiffItem {
                source: file_name.clone(),
                project_id: disk_entry["projectId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                kind: disk_entry["kind"].as_str().unwrap_or_default().to_owned(),
                change_type: "advisory".into(),
                breaking: false,
                code: "reference.changed".into(),
                message: format!("Entry alias file {file_name} changed on disk"),
                migratable: true,
                affected_connections: Vec::new(),
            });
        }

        // Also detect if the root project file itself was externally modified on disk.
        if let Some(known_root) = self.known_digests.get("")
            && root_path.is_file()
            && let Ok(disk_doc) = read_json(&root_path)
            && &template_digest(&disk_doc) != known_root
        {
            report.has_changes = true;
            let file_name = root_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("root")
                .to_owned();
            report.items.push(ExternalDiffItem {
                source: file_name.clone(),
                project_id: disk_doc["projectId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                kind: disk_doc["kind"].as_str().unwrap_or_default().to_owned(),
                change_type: "advisory".into(),
                breaking: false,
                code: "reference.changed".into(),
                message: format!("Root project file {file_name} changed on disk"),
                migratable: true,
                affected_connections: Vec::new(),
            });
        }

        // Also detect external changes to nested grandchild templates in known_digests.
        if let Some(root_dir) = root_path.parent() {
            let reported_sources: BTreeSet<String> =
                report.items.iter().map(|i| i.source.clone()).collect();
            for (rel, known_hash) in &self.known_digests {
                if rel.is_empty() || reported_sources.contains(rel) {
                    continue;
                }
                let child_path = root_dir.join(rel);
                match read_json(&child_path) {
                    Ok(child_doc) => {
                        if &template_digest(&child_doc) != known_hash {
                            report.has_changes = true;
                            let nested = validate_composite_document(Some(&root_path), doc);
                            let breaking_diag = nested.diagnostics.iter().find(|d| {
                                matches!(
                                    d.code.as_str(),
                                    "connection.port"
                                        | "connection.kind"
                                        | "connection.dtype"
                                        | "connection.width"
                                        | "connection.unit"
                                        | "connection.clock"
                                        | "connection.direction"
                                        | "override.unknown"
                                        | "override.hidden"
                                        | "override.range"
                                        | "reference.target"
                                        | "reference.port_breaking"
                                )
                            });
                            let (breaking, code, msg, change_type) = if let Some(d) = breaking_diag
                            {
                                report.breaking = true;
                                (
                                    true,
                                    "reference.port_breaking".to_owned(),
                                    format!(
                                        "Breaking change in nested template {rel}: {}",
                                        d.message
                                    ),
                                    "port_breaking".to_owned(),
                                )
                            } else {
                                (
                                    false,
                                    "reference.changed".to_owned(),
                                    format!(
                                        "Referenced nested template {rel} changed on disk (non-breaking / migratable)"
                                    ),
                                    "advisory".to_owned(),
                                )
                            };
                            report.items.push(ExternalDiffItem {
                                source: rel.clone(),
                                project_id: child_doc["projectId"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_owned(),
                                kind: child_doc["kind"].as_str().unwrap_or_default().to_owned(),
                                change_type,
                                breaking,
                                code,
                                message: msg,
                                migratable: !breaking,
                                affected_connections: Vec::new(),
                            });
                        }
                    }
                    Err(e) => {
                        report.has_changes = true;
                        report.breaking = true;
                        report.items.push(ExternalDiffItem {
                            source: rel.clone(),
                            project_id: String::new(),
                            kind: String::new(),
                            change_type: "missing_or_invalid".into(),
                            breaking: true,
                            code: "reference.read".into(),
                            message: format!("Failed to read nested template {rel}: {e}"),
                            migratable: false,
                            affected_connections: Vec::new(),
                        });
                    }
                }
            }
        }

        let has_changes = report.has_changes;
        let trust_update = if has_changes && self.trust.granted {
            self.trust
                .revoke("External dependency changed on disk; native trust invalidated");
            Some(self.trust.to_status_payload())
        } else {
            None
        };

        (json!(report), has_changes, trust_update)
    }

    /// Server-side `trust.grant { scope: "native" }`: computes and pins `(project_root,
    /// pinned_snapshot_digest, build_cache_key)` directly from host state/disk without
    /// trusting any client-supplied digest.
    pub fn grant_trust(&mut self, scope: &str) -> Value {
        if scope != "native" {
            self.trust.revoke(format!(
                "Unsupported trust scope '{scope}'; expected 'native'"
            ));
            return self.trust.to_status_payload();
        }
        let (Some(entry_or_root), Some(doc)) =
            (self.root_path.as_ref(), self.root_document.as_ref())
        else {
            self.trust.revoke("No project is open");
            return self.trust.to_status_payload();
        };

        let templates = resolve_project_tree(&Project {
            source: entry_or_root.clone(),
            document: doc.clone(),
        })
        .ok()
        .map(|r| r.templates);

        let build_inputs = extract_tree_build_inputs(doc, templates.as_ref());
        let (project_root, pinned_digest) = match compute_closure_digest(entry_or_root, doc) {
            Ok(pair) => pair,
            Err(e) => {
                self.trust
                    .revoke(format!("Cannot freeze project for trust pinning: {e}"));
                return self.trust.to_status_payload();
            }
        };

        let (cache_key, runtime_gate) =
            match compute_native_cache_key(&project_root, &pinned_digest, build_inputs.as_ref()) {
                Ok(pair) => pair,
                Err(e) => {
                    self.trust
                        .revoke(format!("Cannot verify native build inputs: {e}"));
                    return self.trust.to_status_payload();
                }
            };

        self.trust = HostTrustPin {
            granted: true,
            project_root: Some(project_root),
            pinned_digest: Some(pinned_digest),
            build_cache_key: Some(cache_key),
            build_inputs,
            runtime_gate,
            read_only_reason: None,
        };
        self.trust.to_status_payload()
    }

    pub fn revoke_trust(&mut self) -> Value {
        self.trust.revoke("Native trust revoked");
        self.trust.to_status_payload()
    }

    /// Verify host-pinned trust before `job.run` creates an output directory or spawns a worker.
    /// Returns `Ok(())` if permitted, or `Err((trust_status_payload, diagnostic_item))` on denial.
    pub fn verify_trust_for_run(
        &mut self,
        source_path: &Path,
        frozen_doc: &Value,
    ) -> std::result::Result<(), (Value, Value)> {
        let templates = resolve_project_tree(&Project {
            source: source_path.to_path_buf(),
            document: frozen_doc.clone(),
        })
        .ok()
        .map(|r| r.templates);

        if !requires_native_trust(frozen_doc, templates.as_ref()) {
            return Ok(());
        }

        let check = || -> std::result::Result<(), String> {
            if !self.trust.granted {
                return Err(
                    "Native or C-Block execution requires explicit host-pinned trust grant".into(),
                );
            }

            let (project_root, frozen_digest) = compute_closure_digest(source_path, frozen_doc)
                .map_err(|e| format!("Cannot verify frozen project digest: {e}"))?;

            if self.trust.project_root.as_ref() != Some(&project_root) {
                return Err("Frozen project root does not match pinned trust root".into());
            }
            if self.trust.pinned_digest.as_deref() != Some(frozen_digest.as_str()) {
                return Err(
                    "Frozen snapshot digest does not match host-pinned trust digest; fresh grant required"
                        .into(),
                );
            }

            let current_inputs = extract_tree_build_inputs(frozen_doc, templates.as_ref());
            let (current_key, _) =
                compute_native_cache_key(&project_root, &frozen_digest, current_inputs.as_ref())
                    .map_err(|e| format!("Native build inputs verification failed: {e}"))?;
            if self.trust.build_cache_key.as_deref() != Some(current_key.as_str()) {
                return Err("Native build inputs changed since trust was granted".into());
            }

            if let (Some(gate), Some(inputs)) = (&self.trust.runtime_gate, &current_inputs) {
                gate.authorize(
                    &project_root,
                    inputs,
                    NativeAction::Load,
                    NativeBoundary::FixtureWorker,
                )
                .map_err(|e| format!("TrustGate authorization failed: {e}"))?;
            }

            Ok(())
        };

        check().map_err(|msg| {
            self.trust.revoke(msg.clone());
            (
                self.trust.to_status_payload(),
                payload::diag_item("error", "trust.denied", &msg, ""),
            )
        })
    }

    pub fn resolve_peer_summary(&self, raw_target_path: &str) -> (PathBuf, bool, Option<String>) {
        let candidate = Path::new(raw_target_path);
        let resolved = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else if let Some(base) = self
            .root_path
            .as_ref()
            .or(self.entry_path.as_ref())
            .and_then(|p| p.parent())
        {
            absolute(base.join(candidate)).unwrap_or_else(|_| base.join(candidate))
        } else {
            absolute(candidate).unwrap_or_else(|_| candidate.to_path_buf())
        };

        if !resolved.is_file() {
            return (resolved, false, None);
        }

        let summary = read_json(&resolved).ok().map(|doc| {
            let pid = doc["projectId"].as_str().unwrap_or("unknown");
            let kind = doc["kind"].as_str().unwrap_or("unknown");
            format!("{pid} ({kind}) — {}", resolved.display())
        });
        (resolved, true, summary)
    }
}

pub fn handle_generate_cblock_header(payload_val: &Value) -> Value {
    let spec_val = if payload_val.get("spec").is_some() {
        &payload_val["spec"]
    } else {
        payload_val
    };
    match serde_json::from_value::<CBlockSpec>(spec_val.clone()) {
        Ok(spec) => match generate_cblock_header(&spec) {
            Ok(header_text) => json!({ "headerText": header_text }),
            Err(diag) => json!({ "headerText": "", "diagnostics": [diag] }),
        },
        Err(e) => json!({
            "headerText": "",
            "diagnostics": [payload::diag_item("error", "cblock.invalid_spec", &e.to_string(), "")],
        }),
    }
}

pub fn handle_import_cblock_header(payload_val: &Value, header_text: &str) -> Value {
    let port_table_val = if payload_val.get("portTable").is_some() {
        &payload_val["portTable"]
    } else {
        payload_val
    };
    match serde_json::from_value::<CBlockSpec>(port_table_val.clone()) {
        Ok(spec) => match parse_and_diff_cblock_header(&spec, header_text) {
            Ok(diff) => json!({ "diff": diff, "diagnostics": [] }),
            Err(diag) => json!({ "diff": null, "diagnostics": [diag] }),
        },
        Err(e) => json!({
            "diff": null,
            "diagnostics": [payload::diag_item("error", "cblock.invalid_spec", &e.to_string(), "")],
        }),
    }
}

pub fn handle_tuning_analyze(payload_val: &Value) -> Value {
    let req_val = if payload_val.get("request").is_some() {
        &payload_val["request"]
    } else {
        payload_val
    };

    if req_val.get("blocks").is_some() {
        match serde_json::from_value::<ControlCanvasSubgraph>(req_val.clone()) {
            Ok(sub) => match compile_control_canvas(&sub) {
                Ok(compiled) => return json!(analyze_tuning(&compiled.request)),
                Err(diag) => {
                    return json!({
                        "ok": false,
                        "continuous": null,
                        "discrete": null,
                        "discretePoles": [],
                        "margins": { "continuous": null, "discrete": null },
                        "multirate": null,
                        "algebraicLoop": null,
                        "diagnostics": [diag],
                    });
                }
            },
            Err(e) => {
                return json!({
                    "ok": false,
                    "continuous": null,
                    "discrete": null,
                    "discretePoles": [],
                    "margins": { "continuous": null, "discrete": null },
                    "multirate": null,
                    "algebraicLoop": null,
                    "diagnostics": [payload::diag_item("error", "tuning.invalid_request", &e.to_string(), "")],
                });
            }
        }
    }

    match serde_json::from_value::<TuningAnalyzeRequest>(req_val.clone()) {
        Ok(req) => json!(analyze_tuning(&req)),
        Err(e) => json!({
            "ok": false,
            "continuous": null,
            "discrete": null,
            "discretePoles": [],
            "margins": { "continuous": null, "discrete": null },
            "multirate": null,
            "algebraicLoop": null,
            "diagnostics": [payload::diag_item("error", "tuning.invalid_request", &e.to_string(), "")],
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn copy_buck_dir(dir: &Path, mode: &str) -> PathBuf {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/fixtures");
        fs::copy(
            fixtures.join("buck-model.json"),
            dir.join("buck-model.json"),
        )
        .unwrap();
        let mut doc = read_json(fixtures.join("buck.ddec")).unwrap();
        doc["experiment"]["workload"] = json!({"kind": "buck-g1", "mode": mode});
        let p = dir.join("buck.ddec");
        fs::write(&p, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
        p
    }

    #[test]
    fn webview_round_trip_preserves_integral_floats_without_undoing_edits() {
        let original = json!({"gains": [10.0, 1.0, 2, 3.5], "dropped": true});
        let mut input = json!({"gains": [10, 4, 2, 3], "added": 7});
        restore_float_kinds(&original, &mut input);
        assert_eq!(input, json!({"gains": [10.0, 4, 2, 3], "added": 7}));
    }

    #[test]
    fn open_sets_untrusted_and_self_save_suppresses_external_diff() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();

        let ctrl = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "pi-sub",
            "kind": "control",
            "clocks": [{"clockId": "pwm", "period": 1e-5}],
            "ports": [
                {"portId": "vout", "name": "Vout", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm"},
                {"portId": "duty", "name": "Duty", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": ["vout"]}
            ],
            "components": [{"id": "PI1", "type": "PI", "kp": 0.01, "ki": 10.0}]
        });
        fs::write(
            dir.join("sub.ddea"),
            serde_json::to_string_pretty(&ctrl).unwrap(),
        )
        .unwrap();

        let mut parent = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "parent",
            "kind": "circuit",
            "clocks": [{"clockId": "pwm", "period": 1e-5}],
            "ports": [
                {"portId": "duty", "name": "Duty", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm"},
                {"portId": "vout", "name": "Vout", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm", "directInputs": []}
            ],
            "instances": [
                {"instanceId": "c", "targetProjectId": "pi-sub", "relativePath": "sub.ddea", "interfaceVersion": "1.0"}
            ],
            "connections": [
                {"from": {"instanceId": "self", "portId": "vout"}, "to": {"instanceId": "c", "portId": "vout"}}
            ]
        });
        let parent_path = dir.join("parent.ddec");
        fs::write(&parent_path, serde_json::to_string_pretty(&parent).unwrap()).unwrap();

        let mut ops = ProjectOps::default();
        let (loaded, trust, doc_null) = ops.open_path(&parent_path);
        assert!(!doc_null);
        assert_eq!(loaded["trustGranted"], false);
        assert_eq!(trust["trustGranted"], false);

        // Self-save full document must NOT trigger external diff.
        parent["ports"][0]["name"] = json!("Duty Updated");
        let (saved, _) = ops.save(None, &parent, false).unwrap();
        assert_eq!(saved["viewOnly"], false);
        assert_eq!(saved["savedRevision"], 2);
        let (diff, has_changes, _) = ops.check_external_diff(None, None);
        assert!(!has_changes, "{diff}");

        // View-only save leaves non-view file content untouched and does not trigger diff.
        let mut view_doc = parent.clone();
        view_doc["view"] = json!({"zoom": 1.75});
        view_doc["projectId"] = json!("ignored-in-viewOnly");
        let (saved_view, _) = ops.save(None, &view_doc, true).unwrap();
        assert_eq!(saved_view["viewOnly"], true);
        assert_eq!(saved_view["savedRevision"], 2);
        let on_disk = read_json(&parent_path).unwrap();
        assert_eq!(on_disk["projectId"], "parent");
        assert_eq!(on_disk["view"]["zoom"], 1.75);
        let (_, has_changes_after_view, _) = ops.check_external_diff(None, None);
        assert!(!has_changes_after_view);

        // External breaking edit to sub.ddea IS detected.
        let mut broken_ctrl = ctrl;
        broken_ctrl["ports"] = json!([
            {"portId": "duty", "name": "Duty", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": []}
        ]);
        fs::write(
            dir.join("sub.ddea"),
            serde_json::to_string_pretty(&broken_ctrl).unwrap(),
        )
        .unwrap();
        let (diff_broken, has_broken, _) = ops.check_external_diff(None, None);
        assert!(has_broken);
        assert_eq!(diff_broken["breaking"], true);
        assert_eq!(diff_broken["items"][0]["code"], "reference.port_breaking");
    }

    #[test]
    fn host_pinned_trust_gate_blocks_untrusted_allows_view_edits_and_invalidates_on_model_edit() {
        let tmp = tempdir().unwrap();
        let path = copy_buck_dir(tmp.path(), "native");

        let mut ops = ProjectOps::default();
        let (_loaded, trust, _) = ops.open_path(&path);
        assert_eq!(trust["trustGranted"], false);

        let doc = ops.current_document.clone().unwrap();
        let denied = ops.verify_trust_for_run(&path, &doc).unwrap_err();
        assert_eq!(denied.0["trustGranted"], false);
        assert_eq!(denied.1["code"], "trust.denied");

        // Grant trust server-side
        let granted = ops.grant_trust("native");
        assert_eq!(granted["trustGranted"], true);
        assert!(granted["pinnedDigest"].is_string());

        // View-only edit does NOT invalidate trust
        let mut view_edit = doc.clone();
        view_edit["view"] = json!({"pan": [10, 20], "zoom": 2.0});
        let (_, trust_after_view) = ops.validate_tree(None, &view_edit);
        assert!(trust_after_view.is_none());
        assert!(ops.trust.granted);
        assert!(ops.verify_trust_for_run(&path, &view_edit).is_ok());

        // Model parameter edit invalidates trust
        let mut model_edit = view_edit;
        model_edit["components"][5]["value"] = json!(24);
        let (_, trust_after_model) = ops.validate_tree(None, &model_edit);
        assert_eq!(trust_after_model.unwrap()["trustGranted"], false);
        assert!(!ops.trust.granted);
        let denied2 = ops.verify_trust_for_run(&path, &model_edit).unwrap_err();
        assert_eq!(denied2.1["code"], "trust.denied");
    }

    #[test]
    fn cblock_sources_trust_gate_pins_and_detects_source_modification() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("ctrl.c"), "int step(void) { return 1; }\n").unwrap();
        fs::write(dir.join("ctrl.h"), "#define GAIN 1\n").unwrap();
        fs::write(dir.join("abi.h"), "void ddea_step(void);\n").unwrap();
        let doc = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "cblock-native",
            "kind": "control",
            "clocks": [{"clockId": "pwm", "period": 1e-5}],
            "ports": [
                {"portId": "vout", "name": "Vout", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm"},
                {"portId": "duty", "name": "Duty", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": ["vout"]}
            ],
            "cblock": {
                "sources": ["ctrl.c"],
                "headers": ["ctrl.h"],
                "generatedInterface": "abi.h"
            },
            "components": [{"id": "CB1", "type": "CBlock"}]
        });
        let p = dir.join("cblock.ddea");
        fs::write(&p, serde_json::to_string_pretty(&doc).unwrap()).unwrap();

        let mut ops = ProjectOps::default();
        ops.open_path(&p);
        assert!(ops.verify_trust_for_run(&p, &doc).is_err());
        assert_eq!(ops.grant_trust("native")["trustGranted"], true);
        assert!(ops.verify_trust_for_run(&p, &doc).is_ok());

        // Tamper C source file on disk -> TrustGate immediately denies run
        fs::write(dir.join("ctrl.c"), "int step(void) { return 2; }\n").unwrap();
        let err = ops.verify_trust_for_run(&p, &doc).unwrap_err();
        assert_eq!(err.0["trustGranted"], false);
        assert_eq!(err.1["code"], "trust.denied");
    }

    #[test]
    fn cblock_header_and_tuning_handlers_work_end_to_end() {
        let generated = handle_generate_cblock_header(&json!({
            "spec": {
                "blockName": "pi_ctrl",
                "params": [{"id": "kp", "dtype": "double", "width": 1}],
                "inputs": [{"id": "vout", "dtype": "double", "width": 1}],
                "outputs": [{"id": "duty", "dtype": "double", "width": 1}],
                "state": []
            }
        }));
        let header = generated["headerText"].as_str().unwrap();
        assert!(header.contains("BlockParams"));

        let diff = handle_import_cblock_header(
            &json!({
                "portTable": {
                    "blockName": "pi_ctrl",
                    "params": [{"id": "kp", "dtype": "float", "width": 1}],
                    "inputs": [{"id": "vout", "dtype": "double", "width": 1}],
                    "outputs": [{"id": "duty", "dtype": "double", "width": 1}],
                    "state": []
                }
            }),
            header,
        );
        assert!(diff["diagnostics"].as_array().unwrap().is_empty());
        assert_eq!(diff["diff"]["typeChanged"][0]["id"], "kp");

        let tuning = handle_tuning_analyze(&json!({
            "request": {
                "plant": {"kind": "firstOrder", "gain": 1.0, "tau": 0.001},
                "ts": 0.001,
                "method": {"kind": "zoh"},
                "omegaRadS": [1000.0]
            }
        }));
        assert_eq!(tuning["ok"], true);
        assert!(
            (tuning["continuous"]["points"][0]["gainDb"]
                .as_f64()
                .unwrap()
                + 3.0103)
                .abs()
                < 0.01
        );
    }

    #[test]
    fn multi_cblock_templates_aggregate_build_inputs_and_detect_second_sibling_tamper() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        fs::create_dir_all(dir.join("sub_a")).unwrap();
        fs::create_dir_all(dir.join("sub_b")).unwrap();
        fs::write(dir.join("sub_a/a.c"), "int step_a(void) { return 1; }\n").unwrap();
        fs::write(dir.join("sub_a/a.h"), "#define GAIN_A 1\n").unwrap();
        fs::write(dir.join("sub_a/a_abi.h"), "void ddea_step(void);\n").unwrap();
        fs::write(dir.join("sub_b/b.c"), "int step_b(void) { return 2; }\n").unwrap();
        fs::write(dir.join("sub_b/b.h"), "#define GAIN_B 2\n").unwrap();
        fs::write(dir.join("sub_b/b_abi.h"), "void ddea_step(void);\n").unwrap();

        let sub_a = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "cb-a",
            "kind": "control",
            "clocks": [{"clockId": "pwm", "period": 1e-5}],
            "ports": [
                {"portId": "in_a", "name": "InA", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm"},
                {"portId": "out_a", "name": "OutA", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": ["in_a"]}
            ],
            "cblock": {
                "sources": ["a.c"],
                "headers": ["a.h"],
                "generatedInterface": "a_abi.h",
                "includeDirs": ["."],
                "defines": ["USE_A=1"]
            },
            "components": [{"id": "CB_A", "type": "CBlock"}]
        });
        let sub_b = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "cb-b",
            "kind": "control",
            "clocks": [{"clockId": "pwm", "period": 1e-5}],
            "ports": [
                {"portId": "in_b", "name": "InB", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm"},
                {"portId": "out_b", "name": "OutB", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": ["in_b"]}
            ],
            "cblock": {
                "sources": ["b.c"],
                "headers": ["b.h"],
                "generatedInterface": "b_abi.h",
                "includeDirs": ["."],
                "defines": {"USE_B": "2"}
            },
            "components": [{"id": "CB_B", "type": "CBlock"}]
        });
        fs::write(
            dir.join("sub_a/a.ddea"),
            serde_json::to_string_pretty(&sub_a).unwrap(),
        )
        .unwrap();
        fs::write(
            dir.join("sub_b/b.ddea"),
            serde_json::to_string_pretty(&sub_b).unwrap(),
        )
        .unwrap();

        let root_doc = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "multi-cb-root",
            "kind": "circuit",
            "clocks": [{"clockId": "pwm", "period": 1e-5}],
            "ports": [],
            "instances": [
                {"instanceId": "inst_a", "targetProjectId": "cb-a", "relativePath": "sub_a/a.ddea", "interfaceVersion": "1.0"},
                {"instanceId": "inst_b", "targetProjectId": "cb-b", "relativePath": "sub_b/b.ddea", "interfaceVersion": "1.0"}
            ],
            "connections": []
        });
        let root_path = dir.join("root.ddec");
        fs::write(&root_path, serde_json::to_string_pretty(&root_doc).unwrap()).unwrap();

        let mut ops = ProjectOps::default();
        ops.open_path(&root_path);
        assert_eq!(ops.grant_trust("native")["trustGranted"], true);
        let bi = ops.trust.build_inputs.as_ref().unwrap();
        assert!(bi.sources.contains(&"sub_a/a.c".to_owned()));
        assert!(bi.sources.contains(&"sub_b/b.c".to_owned()));
        assert!(bi.headers.contains(&"sub_a/a.h".to_owned()));
        assert!(bi.headers.contains(&"sub_b/b.h".to_owned()));
        assert!(bi.options.contains(&"-Isub_a".to_owned()));
        assert!(bi.options.contains(&"-Isub_b".to_owned()));
        assert!(bi.options.contains(&"-DUSE_A=1".to_owned()));
        assert!(bi.options.contains(&"-DUSE_B=2".to_owned()));
        assert!(ops.verify_trust_for_run(&root_path, &root_doc).is_ok());

        // Tamper the 2nd sibling's C source file -> TrustGate immediately denies run.
        fs::write(dir.join("sub_b/b.c"), "int step_b(void) { return 999; }\n").unwrap();
        let err = ops.verify_trust_for_run(&root_path, &root_doc).unwrap_err();
        assert_eq!(err.0["trustGranted"], false);
        assert_eq!(err.1["code"], "trust.denied");
    }

    #[test]
    fn experiment_root_alias_preserves_known_digests_trust_and_detects_child_diff() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/fixtures");
        fs::copy(
            fixtures.join("buck-model.json"),
            dir.join("buck-model.json"),
        )
        .unwrap();

        let mut pi_doc = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "buck-pi",
            "kind": "control",
            "clocks": [{"clockId": "sample", "period": 1e-5}],
            "parameters": [
                {"parameterId": "kp", "default": 0.01, "min": 0.0, "max": 1.0, "unit": "1"},
                {"parameterId": "ki", "default": 10.0, "min": 0.0, "max": 100.0, "unit": "1"}
            ],
            "ports": [
                {"portId": "vout", "name": "Vout", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "sample"},
                {"portId": "duty", "name": "Duty", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "sample", "directInputs": ["vout"]}
            ],
            "components": [{"id": "PI1", "type": "PI", "kp": 0.01, "ki": 10.0}]
        });
        fs::write(
            dir.join("buck_pi.ddea"),
            serde_json::to_string_pretty(&pi_doc).unwrap(),
        )
        .unwrap();

        let coupled_doc = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "buck-coupled",
            "kind": "circuit",
            "clocks": [{"clockId": "sample", "period": 1e-5}],
            "ports": [
                {"portId": "duty", "name": "Duty", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "sample"},
                {"portId": "vout", "name": "Vout", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "sample", "directInputs": []}
            ],
            "instances": [
                {"instanceId": "ctrl_pi", "targetProjectId": "buck-pi", "relativePath": "buck_pi.ddea", "interfaceVersion": "1.0", "overrides": {"kp": 0.01, "ki": 10.0}}
            ],
            "connections": [
                {"from": {"instanceId": "self", "portId": "vout"}, "to": {"instanceId": "ctrl_pi", "portId": "vout"}},
                {"from": {"instanceId": "ctrl_pi", "portId": "duty"}, "to": {"instanceId": "self", "portId": "duty"}}
            ],
            "components": [
                {"id": "Vin", "type": "Voltage", "p": "in", "n": "0", "value": 24},
                {"id": "Q1", "type": "Switch", "p": "in", "n": "sw", "model": "buck-model.json", "drive": "duty"},
                {"id": "D1", "type": "Diode", "p": "0", "n": "sw", "model": "buck-model.json"},
                {"id": "L1", "type": "L", "p": "sw", "n": "out", "value": 0.0001, "initialCurrent": 1},
                {"id": "C1", "type": "C", "p": "out", "n": "0", "value": 0.00022, "initialVoltage": 12},
                {"id": "load", "type": "R", "p": "out", "n": "0", "value": 12}
            ],
            "resources": [{"relativePath": "buck-model.json"}],
            "experiment": {
                "endTime": 0.02,
                "switchFrequency": 100000,
                "workload": {"kind": "buck-g1", "mode": "native"},
                "step": {"time": 0.005, "component": "load", "value": 6}
            }
        });
        let root_path = dir.join("buck_coupled.ddec");
        fs::write(
            &root_path,
            serde_json::to_string_pretty(&coupled_doc).unwrap(),
        )
        .unwrap();

        let mut alias_doc = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "buck-control-entry",
            "kind": "control",
            "ports": [],
            "experimentRoot": {
                "targetProjectId": "buck-coupled",
                "relativePath": "buck_coupled.ddec",
                "interfaceVersion": "1.0"
            }
        });
        let alias_path = dir.join("buck_control_entry.ddea");
        fs::write(
            &alias_path,
            serde_json::to_string_pretty(&alias_doc).unwrap(),
        )
        .unwrap();

        let mut ops = ProjectOps::default();
        let (loaded, _, doc_null) = ops.open_path(&alias_path);
        assert!(!doc_null);
        assert_eq!(loaded["document"]["projectId"], "buck-control-entry");
        assert_eq!(loaded["rootDocument"]["projectId"], "buck-coupled");
        let orig_root_digest = ops.known_digests[""].clone();

        // Saving the alias (even viewOnly=false) must NOT overwrite known_digests[""].
        alias_doc["view"] = json!({"zoom": 1.25});
        let (_, trust_upd) = ops.save(None, &alias_doc, false).unwrap();
        assert!(trust_upd.is_none());
        assert_eq!(ops.known_digests[""], orig_root_digest);

        let (diff, has_changes, _) = ops.check_external_diff(None, None);
        assert!(!has_changes, "{diff}");

        // Grant trust on the alias and verify check_external_diff + verify_trust_for_run succeed.
        assert_eq!(ops.grant_trust("native")["trustGranted"], true);
        let (diff2, has_changes2, trust_upd2) =
            ops.check_external_diff(Some(&alias_path), Some(&alias_doc));
        assert!(!has_changes2, "{diff2}");
        assert!(trust_upd2.is_none());
        assert!(ops.verify_trust_for_run(&alias_path, &alias_doc).is_ok());

        // Now break a port on buck_pi.ddea (child of the redirected root) -> detected!
        pi_doc["ports"] = json!([
            {"portId": "duty", "name": "Duty", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "sample", "directInputs": []}
        ]);
        fs::write(
            dir.join("buck_pi.ddea"),
            serde_json::to_string_pretty(&pi_doc).unwrap(),
        )
        .unwrap();
        let (diff3, has_changes3, trust_upd3) = ops.check_external_diff(None, None);
        assert!(has_changes3);
        assert_eq!(diff3["breaking"], true);
        assert_eq!(diff3["items"][0]["code"], "reference.port_breaking");
        assert_eq!(trust_upd3.unwrap()["trustGranted"], false);
    }
}
