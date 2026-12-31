use crate::payload;
use anyhow::{Context, Result, bail, ensure};
use ddea_app::cblock_build::{
    CBlockBuildConfig, CBlockBuildProfile, CBlockToolchain, cblock_compiler_digest,
    scan_transitive_includes, validate_cblock_build_config,
};
use ddea_app::cblock_header::{CBlockSpec, generate_cblock_header, parse_and_diff_cblock_header};
use ddea_app::project_tree::{
    diff_composite_project, inspect_composite_project, validate_composite_document,
};
use ddea_app::tuning::{
    ControlCanvasSubgraph, TuningAnalyzeRequest, analyze_tuning, compile_control_canvas,
};
use ddea_project::{
    ExternalDiffItem, Project, canonical_json, control_inspection, lock_tree_snapshot, read_json,
    resolve_project_tree, sha256,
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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PinnedCBlockConfig {
    pub compiler_digest: Option<String>,
    pub sources: Vec<String>,
    pub include_dirs: Vec<String>,
    pub defines: Vec<String>,
    pub extra_options: Vec<String>,
    pub toolchain: CBlockToolchain,
    pub profile: CBlockBuildProfile,
    pub generated_interface: Option<String>,
    pub closure_digest: String,
    pub file_hashes: BTreeMap<String, String>,
}

#[derive(Default)]
pub struct HostTrustPin {
    pub granted: bool,
    pub project_root: Option<PathBuf>,
    pub pinned_digest: Option<String>,
    pub closure_digest: Option<String>,
    pub build_cache_key: Option<String>,
    pub build_inputs: Option<BuildInputs>,
    pub pinned_cblock_config: Option<PinnedCBlockConfig>,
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
        self.closure_digest = None;
        self.build_cache_key = None;
        self.build_inputs = None;
        self.pinned_cblock_config = None;
        self.runtime_gate = None;
        self.read_only_reason = Some(reason.into());
    }
}

#[derive(Default)]
pub struct ProjectOps {
    // 只统计本宿主实例，其他并行测试中的编译和调试不计入预检。
    #[cfg(test)]
    pub(super) native_requests: [usize; 2],
    pub(super) circuit_receipt: Option<super::circuit::Receipt>,
    pub entry_path: Option<PathBuf>,
    pub root_path: Option<PathBuf>,
    pub redirected_from_entry: bool,
    pub current_document: Option<Value>,
    pub root_document: Option<Value>,
    /// 仅成功打开或保存时更新。内存校验会改写 root_document，不能据此允许覆盖旧工程。
    pub(super) saved_root_document: Option<Value>,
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
            for s in cb["sources"].as_array().into_iter().flatten() {
                if let Some(s) = s.as_str() {
                    let p = prefix_path(s);
                    if self.seen_sources.insert(p.clone()) {
                        self.sources.push(p);
                    }
                }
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
            for key in ["options", "extraOptions"] {
                for opt in cb[key].as_array().into_iter().flatten() {
                    if let Some(opt) = opt.as_str() {
                        let opt_s = opt.to_owned();
                        if self.seen_options.insert(opt_s.clone()) {
                            self.options.push(opt_s);
                        }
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
                if let Some(nested) = comp.get("cblock").filter(|v| v.is_object()) {
                    collect_obj(nested);
                }
                collect_obj(comp);
            }
        }
    }
}

#[derive(Default)]
struct CBlockConfigAccumulator {
    sources: Vec<String>,
    seen_sources: BTreeSet<String>,
    include_dirs: Vec<String>,
    seen_include_dirs: BTreeSet<String>,
    defines: Vec<String>,
    seen_defines: BTreeSet<String>,
    extra_options: Vec<String>,
    seen_extra_options: BTreeSet<String>,
    generated_interface: Option<String>,
    toolchain: Option<CBlockToolchain>,
    profile: Option<CBlockBuildProfile>,
}

impl CBlockConfigAccumulator {
    fn collect(&mut self, doc: &Value, subdir: Option<&str>, target_comp_id: Option<&str>) {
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
            for s in cb["sources"].as_array().into_iter().flatten() {
                if let Some(s) = s.as_str() {
                    let p = prefix_path(s.trim());
                    if self.seen_sources.insert(p.clone()) {
                        self.sources.push(p);
                    }
                }
            }
            if self.generated_interface.is_none()
                && let Some(gi) = cb["generatedInterface"].as_str()
                && !gi.trim().is_empty()
            {
                self.generated_interface = Some(prefix_path(gi.trim()));
            }
            for inc in cb["includeDirs"].as_array().into_iter().flatten() {
                if let Some(inc) = inc.as_str()
                    && !inc.trim().is_empty()
                {
                    let p = prefix_path(inc.trim());
                    if self.seen_include_dirs.insert(p.clone()) {
                        self.include_dirs.push(p);
                    }
                }
            }
            match &cb["defines"] {
                Value::Array(arr) => {
                    for def in arr {
                        if let Some(def) = def.as_str()
                            && !def.trim().is_empty()
                        {
                            let d = def.trim().to_owned();
                            if self.seen_defines.insert(d.clone()) {
                                self.defines.push(d);
                            }
                        }
                    }
                }
                Value::Object(map) => {
                    for (k, v) in map {
                        if k.trim().is_empty() {
                            continue;
                        }
                        let d = match v {
                            Value::Null => k.trim().to_owned(),
                            Value::String(s) => format!("{}={s}", k.trim()),
                            other => format!("{}={other}", k.trim()),
                        };
                        if self.seen_defines.insert(d.clone()) {
                            self.defines.push(d);
                        }
                    }
                }
                _ => {}
            }
            for key in ["options", "extraOptions"] {
                for opt in cb[key].as_array().into_iter().flatten() {
                    if let Some(opt) = opt.as_str()
                        && !opt.trim().is_empty()
                    {
                        let s = opt.trim().to_owned();
                        if self.seen_extra_options.insert(s.clone()) {
                            self.extra_options.push(s);
                        }
                    }
                }
            }
            if self.toolchain.is_none()
                && let Some(tc) = cb["toolchain"].as_str()
            {
                self.toolchain = match tc.to_ascii_lowercase().as_str() {
                    "clang" => Some(CBlockToolchain::Clang),
                    "msvc" => Some(CBlockToolchain::Msvc),
                    "auto" => Some(CBlockToolchain::Auto),
                    _ => None,
                };
            }
            if self.profile.is_none()
                && let Some(pr) = cb["profile"].as_str()
            {
                self.profile = match pr.to_ascii_lowercase().as_str() {
                    "release" => Some(CBlockBuildProfile::Release),
                    "debug" => Some(CBlockBuildProfile::Debug),
                    _ => None,
                };
            }
        };

        if target_comp_id.is_none() {
            if let Some(cb) = doc.get("cblock").filter(|v| v.is_object()) {
                collect_obj(cb);
            }
            if let Some(cb) = doc
                .pointer("/experiment/workload/cblock")
                .filter(|v| v.is_object())
            {
                collect_obj(cb);
            }
        }
        for comp in doc["components"].as_array().into_iter().flatten() {
            if comp["type"] == "CBlock"
                && target_comp_id.is_none_or(|id| comp["id"].as_str() == Some(id))
            {
                if let Some(nested) = comp.get("cblock").filter(|v| v.is_object()) {
                    collect_obj(nested);
                }
                collect_obj(comp);
            }
        }
    }
}

pub fn extract_cblock_build_config(
    doc: &Value,
    templates: Option<&BTreeMap<String, Value>>,
    component_id: Option<&str>,
) -> Option<(CBlockBuildConfig, Option<String>)> {
    let mut acc = CBlockConfigAccumulator::default();
    acc.collect(doc, None, component_id);
    if let Some(tmpls) = templates {
        for (src, tdoc) in tmpls {
            let subdir = if src.is_empty() {
                None
            } else {
                src.rsplit_once('/').map(|(s, _)| s)
            };
            acc.collect(tdoc, subdir, component_id);
        }
    }
    if acc.sources.is_empty() {
        return None;
    }
    Some((
        CBlockBuildConfig {
            sources: acc.sources,
            include_dirs: acc.include_dirs,
            defines: acc.defines,
            extra_options: acc.extra_options,
            toolchain: acc.toolchain.unwrap_or(CBlockToolchain::Auto),
            profile: acc.profile.unwrap_or(CBlockBuildProfile::Debug),
        },
        acc.generated_interface,
    ))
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

struct NativePinComputation {
    cache_key: String,
    closure_digest: String,
    build_inputs: Option<BuildInputs>,
    pinned_cblock_config: Option<PinnedCBlockConfig>,
    runtime_gate: Option<TrustGate>,
}

fn compute_native_cache_key(
    project_root: &Path,
    closure_digest: &str,
    build_inputs: Option<&BuildInputs>,
    cblock_cfg: Option<&(CBlockBuildConfig, Option<String>)>,
) -> Result<NativePinComputation> {
    if let Some(inputs) = build_inputs {
        let mut enriched_inputs = inputs.clone();
        let mut header_set: BTreeSet<String> = enriched_inputs.headers.iter().cloned().collect();
        let mut cblock_closure_digest = closure_digest.to_owned();
        let mut pinned_cblock_config: Option<PinnedCBlockConfig> = None;

        if let Some((cfg, gi)) = cblock_cfg {
            validate_cblock_build_config(project_root, cfg, gi.as_deref())
                .map_err(|d| anyhow::anyhow!("{}: {}", d.code, d.message))?;
            let scanned = scan_transitive_includes(project_root, cfg, gi.as_deref())
                .map_err(|d| anyhow::anyhow!("{}: {}", d.code, d.message))?;
            let mut file_hashes = BTreeMap::new();
            for s in &scanned.sources {
                file_hashes.insert(s.relative_path.clone(), s.sha256.clone());
            }
            for h in &scanned.headers {
                header_set.insert(h.relative_path.clone());
                file_hashes.insert(h.relative_path.clone(), h.sha256.clone());
            }
            enriched_inputs.headers = header_set.into_iter().collect();
            cblock_closure_digest = scanned.closure_digest.clone();
            pinned_cblock_config = Some(PinnedCBlockConfig {
                compiler_digest: cblock_compiler_digest(cfg.toolchain).ok(),
                sources: cfg.sources.iter().map(|s| s.replace('\\', "/")).collect(),
                include_dirs: cfg
                    .include_dirs
                    .iter()
                    .map(|s| s.replace('\\', "/"))
                    .collect(),
                defines: cfg.defines.clone(),
                extra_options: cfg.extra_options.clone(),
                toolchain: cfg.toolchain,
                profile: cfg.profile,
                generated_interface: gi.as_ref().map(|s| s.replace('\\', "/")),
                closure_digest: scanned.closure_digest,
                file_hashes,
            });
        }

        if !enriched_inputs.headers.is_empty() && !enriched_inputs.generated_interface.is_empty() {
            let gate_key = build_cache_key(project_root, &enriched_inputs)?;
            let gate =
                TrustGate::approve_fixture(project_root, &enriched_inputs, NativeAction::Load)?;
            let key = sha256(
                canonical_json(&json!({
                    "gateKey": gate_key,
                    "compilerDigest":pinned_cblock_config.as_ref().and_then(|p|p.compiler_digest.as_ref()),
                    "closureDigest": closure_digest,
                    "cblockClosureDigest": cblock_closure_digest,
                    "options": enriched_inputs.options,
                }))
                .as_bytes(),
            );
            return Ok(NativePinComputation {
                cache_key: key,
                closure_digest: cblock_closure_digest,
                build_inputs: Some(enriched_inputs),
                pinned_cblock_config,
                runtime_gate: Some(gate),
            });
        }

        // Sources declared without explicit headers/generatedInterface: hash all sources,
        // scanned transitive headers, options, and closure digest on disk.
        let mut file_hashes = Vec::new();
        let extra_gi: Vec<&String> = if enriched_inputs.generated_interface.is_empty() {
            Vec::new()
        } else {
            vec![&enriched_inputs.generated_interface]
        };
        for rel in enriched_inputs
            .sources
            .iter()
            .chain(&enriched_inputs.headers)
            .chain(extra_gi)
        {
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
                "cblockClosureDigest": cblock_closure_digest,
                "toolchain": enriched_inputs.toolchain,
                "compilerDigest":pinned_cblock_config.as_ref().and_then(|p|p.compiler_digest.as_ref()),
                "architecture": enriched_inputs.architecture,
                "options": enriched_inputs.options,
                "files": file_hashes,
            }))
            .as_bytes(),
        );
        return Ok(NativePinComputation {
            cache_key: key,
            closure_digest: cblock_closure_digest,
            build_inputs: Some(enriched_inputs),
            pinned_cblock_config,
            runtime_gate: None,
        });
    }

    let key = sha256(
        canonical_json(&json!({
            "root": project_root.to_string_lossy(),
            "closureDigest": closure_digest,
        }))
        .as_bytes(),
    );
    Ok(NativePinComputation {
        cache_key: key,
        closure_digest: closure_digest.to_owned(),
        build_inputs: None,
        pinned_cblock_config: None,
        runtime_gate: None,
    })
}

impl ProjectOps {
    /// 只读投影不得替换当前编辑文档、执行回执或原生授权。
    pub fn control_preview(&self, path: Option<&Path>, doc: &Value) -> Value {
        let inspection = if let Some(bound) = path.filter(|p| {
            Some(*p) == self.root_path.as_deref() || Some(*p) == self.entry_path.as_deref()
        }) {
            control_inspection::inspect(bound, doc, "draft")
        } else if doc.get("experimentRoot").is_none()
            && ["instances", "resources"].into_iter().all(|key| {
                doc.get(key)
                    .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
            })
        {
            let name = if doc["kind"] == "control" {
                "unsaved.ddea"
            } else {
                "unsaved.ddec"
            };
            control_inspection::inspect(Path::new(name), doc, "draft")
        } else {
            let e = ddea_project::Diagnostics::one(
                "reference.path",
                "/instances",
                "含外部依赖的预检需要绑定当前工程路径。",
            )
            .into();
            control_inspection::failure(&e, "未绑定的草稿", doc, "draft")
        };
        json!({"valid":inspection["ok"],"diagnostics":inspection["diagnostics"],
            "controlInspection":inspection})
    }

    pub fn restore_editor_numbers(&self, kind: &str, payload: &mut Value) {
        let (path_key, doc_key) = match kind {
            "job.run" | "circuit.compile.v1" | "circuit.sweep.v1" => {
                ("sourcePath", "frozenDocument")
            }
            "cblock.compile" | "cblock.debugRun" | "circuit.saveAs.v1" | "project.upgrade.v1" => {
                ("sourcePath", "document")
            }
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
        if let Err(reason) = ddea_project::check_wiring_version(
            report.root_document.as_ref().unwrap_or(&report.document),
        ) {
            return self.failed_open(
                &abs,
                json!([payload::diag_item(
                    "error",
                    "circuit.wiring_version",
                    &reason.to_string(),
                    "/experiment/wiringVersion"
                )]),
            );
        }
        // 打开失败不切换工作区；可识别但存在校验错误的工程仍可只读检视。
        if !matches!(
            report.document["kind"].as_str(),
            Some("circuit" | "control")
        ) || report.document["projectId"]
            .as_str()
            .is_none_or(|id| id.trim().is_empty())
        {
            let mut diagnostics = json!(report.diagnostics);
            if diagnostics.as_array().is_none_or(Vec::is_empty) {
                diagnostics = json!([payload::diag_item(
                    "error",
                    "project.invalid",
                    "请选择有效的电路或控制算法工程。",
                    ""
                )]);
            }
            return self.failed_open(&abs, diagnostics);
        }

        self.circuit_receipt = None;
        self.entry_path = Some(report.source_path.clone());
        self.root_path = Some(report.root_path.clone());
        self.redirected_from_entry = report.redirected_from_entry;
        self.current_document = Some(report.document.clone());
        self.entry_digest = self.current_document.as_ref().map(template_digest);
        self.root_document = if report.redirected_from_entry {
            report.root_document.clone()
        } else {
            Some(report.document.clone())
        };
        self.saved_root_document.clone_from(&self.root_document);
        self.known_digests = report.known_digests.clone();
        self.saved_revision = 1;
        self.trust.revoke("只读检视模式（未授予原生信任）");

        let mut loaded = json!({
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
        if control_inspection::relevant(&report.document) {
            let inspection = control_inspection::inspect(&abs, &report.document, "file");
            if inspection["ok"] != true
                && self
                    .root_document
                    .as_ref()
                    .is_some_and(control_inspection::is_unified)
            {
                loaded["readOnly"] = true.into();
                loaded["diagnostics"] = inspection["diagnostics"].clone();
            }
            loaded["controlInspection"] = inspection;
        }
        (loaded, self.trust.to_status_payload(), false)
    }

    pub fn failed_open(&self, path: &Path, diagnostics: Value) -> (Value, Value, bool) {
        let loaded = json!({
            "sourcePath": path, "document": null, "rootDocument": null, "tree": null,
            "probeTree": null, "normalizedPlan": null, "readOnly": true,
            "trustGranted": false, "knownDigests": {}, "diagnostics": diagnostics,
        });
        (loaded, self.trust.to_status_payload(), true)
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
        if control_inspection::is_unified(document) && document["kind"] == "control" {
            ensure!(
                path.is_some_and(|target| super::control::is_bound(self, target, document)),
                "新建控制实验或迁移旧控制图时，请先另存到新的 .ddea 文件。"
            );
        }
        if document["experiment"]["workload"]["kind"] == "circuit-l1" {
            ensure!(
                path.is_some()
                    && path == self.root_path.as_deref()
                    && self
                        .saved_root_document
                        .as_ref()
                        .is_some_and(|root| root["projectId"] == document["projectId"]
                            && root["experiment"]["workload"]["kind"] == "circuit-l1"),
                "新建电路或旧格式工程请先另存到新文件。"
            );
        }
        let target = if let Some(p) = path {
            absolute(p)?
        } else if let Some(p) = &self.entry_path {
            p.clone()
        } else {
            bail!("保存工程时未指定目标路径");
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
            self.saved_root_document.clone_from(&self.root_document);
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
                self.trust.revoke("保存了非视图模型变更，原生信任已失效");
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
                self.trust.revoke("模型已编辑，原生信任已失效");
                Some(self.trust.to_status_payload())
            } else {
                None
            }
        } else {
            None
        };

        let mut payload = json!({
            "valid": report.valid,
            "tree": report.tree,
            "probeTree": report.probe_tree,
            "normalizedPlan": report.normalized_plan,
            "diagnostics": report.diagnostics,
        });
        if control_inspection::relevant(document) {
            let preview = self.control_preview(eff_path.as_deref(), document);
            if control_inspection::is_unified(document) && preview["valid"] != true {
                payload["valid"] = false.into();
                payload["diagnostics"] = preview["diagnostics"].clone();
            }
            payload["controlInspection"] = preview["controlInspection"].clone();
        }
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
                message: format!("入口别名文件 {file_name} 在磁盘上已变更"),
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
                message: format!("根工程文件 {file_name} 在磁盘上已变更"),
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
                                    format!("嵌套模板 {rel} 存在破坏性变更：{}", d.message),
                                    "port_breaking".to_owned(),
                                )
                            } else {
                                (
                                    false,
                                    "reference.changed".to_owned(),
                                    format!(
                                        "引用的嵌套模板 {rel} 在磁盘上已变更（非破坏性 / 可迁移）"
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
                            message: format!("读取嵌套模板 {rel} 失败：{e}"),
                            migratable: false,
                            affected_connections: Vec::new(),
                        });
                    }
                }
            }
        }

        let has_changes = report.has_changes;
        let trust_update = if has_changes && self.trust.granted {
            self.trust.revoke("外部依赖在磁盘上已变更，原生信任已失效");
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
            self.trust
                .revoke(format!("不支持的信任范围 '{scope}'，预期 'native'"));
            return self.trust.to_status_payload();
        }
        let (Some(entry_or_root), Some(doc)) =
            (self.root_path.as_ref(), self.root_document.as_ref())
        else {
            self.trust.revoke("当前未打开工程");
            return self.trust.to_status_payload();
        };

        let templates = resolve_project_tree(&Project {
            source: entry_or_root.clone(),
            document: doc.clone(),
        })
        .ok()
        .map(|r| r.templates);

        let build_inputs = extract_tree_build_inputs(doc, templates.as_ref());
        let cblock_cfg = extract_cblock_build_config(doc, templates.as_ref(), None);
        let (project_root, pinned_digest) = match compute_closure_digest(entry_or_root, doc) {
            Ok(pair) => pair,
            Err(e) => {
                self.trust.revoke(format!("无法冻结工程以锁定信任：{e}"));
                return self.trust.to_status_payload();
            }
        };

        let pin = match compute_native_cache_key(
            &project_root,
            &pinned_digest,
            build_inputs.as_ref(),
            cblock_cfg.as_ref(),
        ) {
            Ok(p) => p,
            Err(e) => {
                self.trust.revoke(format!("无法校验原生构建输入：{e}"));
                return self.trust.to_status_payload();
            }
        };

        self.trust = HostTrustPin {
            granted: true,
            project_root: Some(project_root),
            pinned_digest: Some(pinned_digest),
            closure_digest: Some(pin.closure_digest),
            build_cache_key: Some(pin.cache_key),
            build_inputs: pin.build_inputs,
            pinned_cblock_config: pin.pinned_cblock_config,
            runtime_gate: pin.runtime_gate,
            read_only_reason: None,
        };
        self.trust.to_status_payload()
    }

    pub fn revoke_trust(&mut self) -> Value {
        self.trust.revoke("已撤销原生信任");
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
                return Err("原生代码或 C-Block 执行需要显式授予宿主锁定的原生信任".into());
            }

            let (project_root, frozen_digest) = compute_closure_digest(source_path, frozen_doc)
                .map_err(|e| format!("无法校验冻结工程摘要：{e}"))?;

            if self.trust.project_root.as_ref() != Some(&project_root) {
                return Err("冻结工程根目录与已锁定信任根目录不匹配".into());
            }
            if self.trust.pinned_digest.as_deref() != Some(frozen_digest.as_str()) {
                return Err("冻结快照摘要与宿主锁定的信任摘要不匹配，请重新授予信任".into());
            }

            let current_inputs = extract_tree_build_inputs(frozen_doc, templates.as_ref());
            let current_cblock = extract_cblock_build_config(frozen_doc, templates.as_ref(), None);
            let pin = compute_native_cache_key(
                &project_root,
                &frozen_digest,
                current_inputs.as_ref(),
                current_cblock.as_ref(),
            )
            .map_err(|e| format!("原生构建输入校验失败：{e}"))?;
            if self.trust.build_cache_key.as_deref() != Some(pin.cache_key.as_str())
                || self.trust.closure_digest.as_deref() != Some(pin.closure_digest.as_str())
            {
                return Err("自上次授予信任后原生构建输入已变更".into());
            }

            if let (Some(gate), Some(inputs)) = (&self.trust.runtime_gate, &pin.build_inputs) {
                gate.authorize(
                    &project_root,
                    inputs,
                    NativeAction::Load,
                    NativeBoundary::FixtureWorker,
                )
                .map_err(|e| format!("TrustGate 授权校验失败：{e}"))?;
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

    /// Verify host-pinned trust and security validation for `cblock.compile` and
    /// `cblock.debugRun`. Rejects ungranted/tampered state with `trust.denied`,
    /// and unsafe paths/defines/options with the corresponding `cblock.*` diagnostic.
    pub fn verify_cblock_trust(
        &mut self,
        source_path: Option<&Path>,
        doc: &Value,
        component_id: &str,
        cfg: &CBlockBuildConfig,
    ) -> std::result::Result<(PathBuf, Option<String>), (Option<Value>, Value)> {
        if !self.trust.granted {
            return Err((
                Some(self.trust.to_status_payload()),
                payload::diag_item(
                    "error",
                    "trust.denied",
                    "C-Block 编译与执行需要显式授予原生信任",
                    "",
                ),
            ));
        }

        let eff_source = source_path
            .map(|p| absolute(p).unwrap_or_else(|_| p.to_path_buf()))
            .or_else(|| self.root_path.clone())
            .or_else(|| self.entry_path.clone());
        let Some(eff_path) = eff_source else {
            self.trust
                .revoke("执行原生构建前必须先将 C-Block 工程保存或从磁盘打开");
            return Err((
                Some(self.trust.to_status_payload()),
                payload::diag_item(
                    "error",
                    "trust.denied",
                    "C-Block 工程缺少磁盘上的已锁定根目录",
                    "",
                ),
            ));
        };

        let (project_root, doc_digest) = match compute_closure_digest(&eff_path, doc) {
            Ok(pair) => pair,
            Err(e) => {
                let msg = format!("无法校验 C-Block 工程闭包：{e}");
                self.trust.revoke(msg.clone());
                return Err((
                    Some(self.trust.to_status_payload()),
                    payload::diag_item("error", "trust.denied", &msg, ""),
                ));
            }
        };

        if self.trust.project_root.as_ref() != Some(&project_root)
            || self.trust.pinned_digest.as_deref() != Some(doc_digest.as_str())
        {
            self.trust
                .revoke("自上次授予原生信任后工程根目录或文档已变更");
            return Err((
                Some(self.trust.to_status_payload()),
                payload::diag_item(
                    "error",
                    "trust.denied",
                    "自上次授予原生信任后 C-Block 文档已变更，请重新授予信任",
                    "",
                ),
            ));
        }

        let comp_gi = extract_cblock_build_config(doc, None, Some(component_id))
            .and_then(|(_, gi)| gi)
            .or_else(|| {
                self.trust
                    .pinned_cblock_config
                    .as_ref()
                    .and_then(|p| p.generated_interface.clone())
            });

        if let Err(diag) = validate_cblock_build_config(&project_root, cfg, comp_gi.as_deref()) {
            return Err((None, json!(diag)));
        }

        let scanned = match scan_transitive_includes(&project_root, cfg, comp_gi.as_deref()) {
            Ok(s) => s,
            Err(diag) => return Err((None, json!(diag))),
        };

        let Some(pinned) = self.trust.pinned_cblock_config.as_ref() else {
            self.trust.revoke("授予信任时未锁定 C-Block 构建输入");
            return Err((
                Some(self.trust.to_status_payload()),
                payload::diag_item(
                    "error",
                    "trust.denied",
                    "授予原生信任时未锁定 C-Block 构建配置",
                    "",
                ),
            ));
        };

        let req_sources: Vec<String> = cfg.sources.iter().map(|s| s.replace('\\', "/")).collect();
        let req_inc: Vec<String> = cfg
            .include_dirs
            .iter()
            .map(|s| s.replace('\\', "/"))
            .collect();
        let current = cblock_compiler_digest(cfg.toolchain);
        let config_matches = current
            .as_ref()
            .is_ok_and(|d| Some(d) == pinned.compiler_digest.as_ref())
            && req_sources == pinned.sources
            && req_inc == pinned.include_dirs
            && cfg.defines == pinned.defines
            && cfg.extra_options == pinned.extra_options
            && cfg.toolchain == pinned.toolchain
            && cfg.profile == pinned.profile
            && scanned.closure_digest == pinned.closure_digest;

        let files_match = scanned
            .sources
            .iter()
            .chain(&scanned.headers)
            .all(|f| pinned.file_hashes.get(&f.relative_path) == Some(&f.sha256));

        if !config_matches || !files_match {
            self.trust
                .revoke("C-Block 编译器、构建配置或传递依赖已变化，请重新授权。");
            return Err((
                Some(self.trust.to_status_payload()),
                payload::diag_item(
                    "error",
                    "trust.denied",
                    "自上次授予信任后 C-Block 配置或传递依赖源文件/头文件已变更",
                    "",
                ),
            ));
        }

        Ok((project_root, comp_gi))
    }

    // 仅解析当前工程声明的关联实例。真正切换由工作台确认后另发 project.openPath。
    pub fn resolve_peer(&self, path: &str, kind: &str) -> Result<(PathBuf, String)> {
        let label = match kind {
            "circuit" => "电路",
            "control" => "控制算法",
            _ => bail!("请选择电路或控制算法组件"),
        };
        let root = self
            .root_path
            .as_deref()
            .and_then(Path::parent)
            .context("当前尚未打开工程，请先打开含有关联实例的工程。")?;
        let candidate = Path::new(path);
        let relative = candidate.strip_prefix(root).unwrap_or(candidate);
        if path.trim().is_empty()
            || path.contains('\0')
            || !relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            bail!("关联工程路径无效。")
        }
        let instance = self
            .root_document
            .as_ref()
            .and_then(|doc| doc["instances"].as_array())
            .and_then(|list| {
                list.iter()
                    .find(|inst| inst["relativePath"].as_str().map(Path::new) == Some(relative))
            })
            .context("当前工程未声明此关联实例。")?;
        let target_id = instance["targetProjectId"]
            .as_str()
            .context("关联实例缺少目标工程标识。")?;
        let resolved = root.join(relative);
        let real = resolved
            .canonicalize()
            .with_context(|| format!("未找到关联工程：{}", resolved.display()))?;
        if !real.starts_with(root.canonicalize()?) || !real.is_file() {
            bail!("关联工程必须位于当前工程目录内。")
        }
        let doc = read_json(&resolved)
            .map_err(|_| anyhow::anyhow!("无法读取关联工程：{}", resolved.display()))?;
        if doc["kind"] != kind || doc["projectId"] != target_id {
            bail!("关联工程与声明的{label}组件 {target_id} 不匹配。")
        }
        Ok((resolved, format!("{target_id}（{label}）")))
    }
}

pub fn handle_generate_cblock_header(payload_val: &Value) -> Value {
    let spec_val = if payload_val.get("spec").is_some() {
        &payload_val["spec"]
    } else {
        payload_val
    };
    if payload_val["vectors"] == true {
        return match ddea_app::cblock_vectors::header(spec_val) {
            Ok(text) => json!({"headerText":text}),
            Err(e) => {
                json!({"headerText":"","diagnostics":[payload::diag_item("error","cblock.invalid_spec",&format!("无法生成逐端口接口。{e:#}"),"/spec")]})
            }
        };
    }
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

    if req_val.get("format").is_some() || req_val.get("loopSelection").is_some() {
        return ddea_app::tuning::analyze_control_loop(req_val);
    }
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
        Ok(req) => {
            let mut result = json!(analyze_tuning(&req));
            if let Some(design) = &req.buck_design {
                result["parameterVersion"] = sha256(canonical_json(design).as_bytes()).into();
            }
            if let Some(id) = req_val.get("requestId") {
                result["requestId"] = id.clone();
            }
            result
        }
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
impl ProjectOps {
    /// 旧的作业、重放及升级协议仅用私有测试快照验证。先证明用户入口拒绝了这个工程。
    pub(super) fn open_history_for_test(&mut self, path: &Path) {
        let (rejected, _, failed) = self.open_path(path);
        assert!(failed && rejected["document"].is_null(), "{rejected}");
        assert_eq!(
            rejected["diagnostics"][0]["code"], "circuit.wiring_version",
            "{rejected}"
        );
        let report = inspect_composite_project(&absolute(path).unwrap());
        let root = if report.redirected_from_entry {
            report.root_document.unwrap()
        } else {
            report.document.clone()
        };
        *self = Self {
            entry_path: Some(report.source_path),
            root_path: Some(report.root_path),
            redirected_from_entry: report.redirected_from_entry,
            entry_digest: Some(template_digest(&report.document)),
            current_document: Some(report.document),
            saved_root_document: Some(root.clone()),
            root_document: Some(root),
            known_digests: report.known_digests,
            saved_revision: 1,
            ..Self::default()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn uc13_control_loop_uses_versioned_graph_or_fails_closed() {
        let mut q: Value =
            serde_json::from_str(include_str!("../../../tests/control/unified/loop.json")).unwrap();
        let first = handle_tuning_analyze(&json!({"request":q}));
        assert_eq!(first["ok"], true, "{first}");
        assert_eq!(first["requestId"], "graph-1");
        assert_eq!(first["parameterVersion"].as_str().unwrap().len(), 64);
        q["blocks"].as_array_mut().unwrap().reverse();
        assert_eq!(first, handle_tuning_analyze(&q));
        q.as_object_mut().unwrap().remove("loopSelection");
        let missing = handle_tuning_analyze(&q);
        assert_eq!(missing["ok"], false);
        assert!(missing["continuous"].is_null());
        assert!(missing["parameterVersion"].is_null());
    }

    #[test]
    fn uc14_control_loop_buck_version_follows_design_not_request_number() {
        let source: Value =
            serde_json::from_str(include_str!("../../../tests/control/c3/buck.json")).unwrap();
        let mut q = json!({"requestId":"test-1","buckDesign":source});
        let first = handle_tuning_analyze(&q);
        assert_eq!(first["ok"], true, "{first}");
        assert!(first["l1Pi"].is_null());
        assert_eq!(first["requestId"], "test-1");
        q["requestId"] = json!("test-2");
        assert_eq!(
            first["parameterVersion"],
            handle_tuning_analyze(&q)["parameterVersion"]
        );
        q["buckDesign"]["derivative"]["filter_rad_s"] = json!(21_000.);
        assert_ne!(
            first["parameterVersion"],
            handle_tuning_analyze(&q)["parameterVersion"]
        );
        let d = &mut q["buckDesign"];
        d.as_object_mut().unwrap().remove("derivative");
        d.as_object_mut().unwrap().remove("prewarp_rad_s");
        d["method"] = json!("zoh");
        d["kp"] = json!(0.02);
        let mapped = handle_tuning_analyze(&q);
        assert!((mapped["l1Pi"]["kp"].as_f64().unwrap() - 0.0199).abs() < 1e-14);
        assert_eq!(mapped["l1Pi"]["ki"], 10.);
        assert_eq!(mapped["l1Pi"]["bias"], 0.5);
    }

    #[test]
    fn uc04_uc05_read_only_inspection_and_diagnostics() {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/plan");
        let mut files = vec![
            fixtures.join("standalone.ddea"),
            fixtures.join("native.ddea"),
            fixtures.join("control-root.ddea"),
            fixtures.join("circuit-root.ddec"),
            fixtures.join("../../../app/fixtures/a3/v06_buck_coupled/buck_control_entry.ddea"),
            fixtures.join("../../../app/fixtures/a3/v06_buck_coupled/buck_circuit_entry.ddec"),
            fixtures.join("missing-port.ddea"),
            fixtures.join("cross-rate.ddea"),
            fixtures.join("unknown.ddea"),
        ];
        let extra = std::env::var_os("DDEA_U1_DESKTOP_CASES").map(PathBuf::from);
        if let Some(dir) = &extra {
            files.extend(
                fs::read_dir(dir)
                    .unwrap()
                    .map(|r| r.unwrap().path())
                    .filter(|p| p.extension().is_some_and(|s| s == "ddea")),
            );
        }
        let mut reports = json!({});
        for file in files {
            let file = absolute(file).unwrap();
            let input = fs::read(&file).unwrap();
            let doc = read_json(&file).unwrap();
            let mut ops = ProjectOps::default();
            let (opened, _, null) = ops.open_path(&file);
            if matches!(
                file.file_name().and_then(|p| p.to_str()),
                Some("circuit-root.ddec" | "buck_circuit_entry.ddec" | "buck_control_entry.ddea")
            ) {
                assert!(null && opened["document"].is_null(), "{opened}");
                assert_eq!(opened["diagnostics"][0]["code"], "circuit.wiring_version");
                assert!(ops.current_document.is_none());
                assert!(!ops.trust.granted);
                assert!(ops.circuit_receipt.is_none());
                assert!(ops.trust.build_cache_key.is_none());
                assert_eq!(ops.native_requests, [0, 0]);
                assert_eq!(fs::read(&file).unwrap(), input);
                reports[file.file_name().unwrap().to_str().unwrap()] =
                    json!({"ok":false,"diagnostics":opened["diagnostics"]});
                continue;
            }
            assert!(!null, "{opened}");
            assert_eq!(opened["document"], doc);
            let before = ops.current_document.clone();
            let inspection = &opened["controlInspection"];
            assert!(inspection["ok"].is_boolean(), "{opened}");
            if inspection["ok"] == false {
                assert_eq!(opened["readOnly"], true);
                assert!(!inspection["diagnostics"].as_array().unwrap().is_empty());
            }
            for _ in 0..3 {
                let result = ops.control_preview(Some(&file), &doc);
                let preview = &result["controlInspection"];
                assert_eq!(preview["plan"], inspection["plan"]);
                assert_eq!(preview["diagnostics"], inspection["diagnostics"]);
                assert_eq!(ops.current_document, before);
                assert!(!ops.trust.granted);
                assert!(ops.circuit_receipt.is_none());
                assert!(ops.trust.build_cache_key.is_none());
                assert_eq!(ops.native_requests, [0, 0]);
            }
            if matches!(
                file.file_name().and_then(|p| p.to_str()),
                Some("native.ddea" | "standalone.ddea" | "control-root.ddea")
            ) {
                assert_eq!(inspection["ok"], true, "{inspection}");
                assert_eq!(inspection["requiresTrust"], file.ends_with("native.ddea"));
            }
            assert_eq!(fs::read(&file).unwrap(), input);
            reports[file.file_name().unwrap().to_str().unwrap()] = inspection.clone();
        }
        if let Some(dir) = extra {
            fs::write(
                dir.join("desktop.json"),
                serde_json::to_vec_pretty(&reports).unwrap(),
            )
            .unwrap();
        }
    }

    fn native_control(dir: &Path) -> PathBuf {
        fs::write(dir.join("ctrl.c"), "int step(void) { return 1; }\n").unwrap();
        let doc = json!({
            "schemaVersion":"1.0","interfaceVersion":"1.0","projectId":"native-control",
            "kind":"control","clocks":[{"clockId":"sample","period":1e-5}],"ports":[],
            "cblock":{"sources":["ctrl.c"]},
            "components":[{"id":"K","type":"Constant","value":12},{"id":"CB","type":"CBlock"}]
        });
        let p = dir.join("control.ddea");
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
    fn peer_resolution_does_not_switch_project_or_transfer_trust() -> Result<()> {
        let tmp = tempdir()?;
        let base = tmp.path();
        write_alias_project(base);
        let mut ops = ProjectOps::default();
        assert!(ops.resolve_peer("buck_pi.ddea", "control").is_err());
        for name in ["buck_coupled.ddec", "buck_control_entry.ddea"] {
            let (loaded, _, failed) = ops.open_path(&base.join(name));
            assert!(!failed, "{loaded}");
            let entry = ops.entry_path.clone();
            let (peer, summary) = ops.resolve_peer("buck_pi.ddea", "control")?;
            assert_eq!(peer, absolute(base.join("buck_pi.ddea"))?);
            assert!(summary.contains("buck-pi"));
            assert!(ops.resolve_peer("buck_pi.ddea", "circuit").is_err());
            assert!(ops.resolve_peer("../buck_pi.ddea", "control").is_err());
            assert!(ops.resolve_peer("buck-model.json", "control").is_err());
            assert!(ops.resolve_peer("", "control").is_err());
            assert_eq!(ops.entry_path, entry);
            let (child, trust, failed) = ops.open_path(&peer);
            assert!(!failed);
            assert_eq!(child["document"]["projectId"], "buck-pi");
            assert_eq!(trust["trustGranted"], false);
        }
        Ok(())
    }

    #[test]
    fn failed_open_keeps_current_project_and_trust_pin() -> Result<()> {
        let tmp = tempdir()?;
        let path = native_control(tmp.path());
        let mut ops = ProjectOps::default();
        ops.open_path(&path);
        let trusted = ops.grant_trust("native");
        assert_eq!(trusted["trustGranted"], true);
        let doc = ops.current_document.clone().unwrap();
        let bad = tmp.path().join("bad.ddec");
        fs::write(&bad, "{}")?;
        let legacy =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/fixtures/buck.ddec");
        for invalid in [tmp.path().join("missing.ddea"), bad, legacy] {
            let (error, status, failed) = ops.open_path(&invalid);
            assert!(failed);
            assert!(error["document"].is_null());
            assert!(error["diagnostics"][0]["message"].is_string());
            assert_eq!(status, trusted);
            assert_eq!(ops.entry_path.as_ref(), Some(&path));
            assert_eq!(ops.current_document.as_ref(), Some(&doc));
        }
        assert!(ops.verify_trust_for_run(&path, &doc).is_ok());
        let (_, trust, failed) = ops.open_path(&path);
        assert!(!failed);
        assert_eq!(trust["trustGranted"], false);
        Ok(())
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
            "kind": "control",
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
        let parent_path = dir.join("parent.ddea");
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
        let path = native_control(tmp.path());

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
        model_edit["components"][0]["value"] = json!(24);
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
            "kind": "control",
            "clocks": [{"clockId": "pwm", "period": 1e-5}],
            "ports": [],
            "instances": [
                {"instanceId": "inst_a", "targetProjectId": "cb-a", "relativePath": "sub_a/a.ddea", "interfaceVersion": "1.0"},
                {"instanceId": "inst_b", "targetProjectId": "cb-b", "relativePath": "sub_b/b.ddea", "interfaceVersion": "1.0"}
            ],
            "connections": []
        });
        let root_path = dir.join("root.ddea");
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

    fn write_alias_project(dir: &Path) -> (Value, Value) {
        fs::write(dir.join("ctrl.c"), "int step(void) { return 1; }\n").unwrap();
        let pi_doc = json!({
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
            "cblock": {"sources": ["ctrl.c"]},
            "components": [{"id": "PI1", "type": "PI", "kp": 0.01, "ki": 10.0}, {"id":"CB1","type":"CBlock"}]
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
                {"id": "Vin", "type": "Voltage", "p": "out", "n": "0", "value": 24},
                {"id": "load", "type": "R", "p": "out", "n": "0", "value": 12}
            ],
            "experiment": {
                "wiringVersion":2, "endTime":0.02, "samplePeriod":1e-5, "maxStep":1e-6,
                "workload":{"kind":"circuit-l1"}
            }
        });
        let root_path = dir.join("buck_coupled.ddec");
        fs::write(
            &root_path,
            serde_json::to_string_pretty(&coupled_doc).unwrap(),
        )
        .unwrap();

        let alias_doc = json!({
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
        (alias_doc, pi_doc)
    }

    #[test]
    fn experiment_root_alias_preserves_known_digests_trust_and_detects_child_diff() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let (mut alias_doc, mut pi_doc) = write_alias_project(dir);
        let alias_path = dir.join("buck_control_entry.ddea");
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

    #[test]
    fn nested_comp_cblock_pins_transitive_headers_and_rejects_tamper_and_unsafe_paths() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        fs::create_dir_all(dir.join("inc/sub")).unwrap();
        fs::write(dir.join("inc/sub/helper.h"), "#define SCALE 1.0\n").unwrap();
        fs::write(
            dir.join("inc/ctrl.h"),
            "#include \"sub/helper.h\"\nvoid ddea_step(double t, double dt, const void *u, void *y, void *s, const void *p);\n",
        )
        .unwrap();
        fs::write(
            dir.join("ctrl.c"),
            "#include \"ctrl.h\"\nvoid ddea_step(double t, double dt, const void *u, void *y, void *s, const void *p) { (void)t;(void)dt;(void)u;(void)y;(void)s;(void)p; }\n",
        )
        .unwrap();

        let doc = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "cblock-nested-schema",
            "kind": "control",
            "clocks": [{"clockId": "pwm", "period": 1e-5}],
            "ports": [
                {"portId": "u", "name": "U", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm"},
                {"portId": "y", "name": "Y", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": ["u"]}
            ],
            "components": [{
                "id": "CB1",
                "type": "CBlock",
                "cblock": {
                    "blockName": "ctrl",
                    "sources": ["ctrl.c"],
                    "includeDirs": ["inc"],
                    "defines": ["GAIN=1"],
                    "extraOptions": ["-std=c11"]
                }
            }]
        });
        let p = dir.join("nested.ddea");
        fs::write(&p, serde_json::to_string_pretty(&doc).unwrap()).unwrap();

        let mut ops = ProjectOps::default();
        ops.open_path(&p);
        assert_eq!(ops.grant_trust("native")["trustGranted"], true);
        let bi = ops.trust.build_inputs.as_ref().unwrap();
        assert!(bi.headers.contains(&"inc/ctrl.h".to_owned()));
        assert!(bi.headers.contains(&"inc/sub/helper.h".to_owned()));

        let valid_cfg = CBlockBuildConfig {
            sources: vec!["ctrl.c".into()],
            include_dirs: vec!["inc".into()],
            defines: vec!["GAIN=1".into()],
            extra_options: vec!["-std=c11".into()],
            toolchain: CBlockToolchain::Auto,
            profile: CBlockBuildProfile::Debug,
        };
        assert!(
            ops.verify_cblock_trust(Some(&p), &doc, "CB1", &valid_cfg)
                .is_ok()
        );

        // Unsafe path rejected even while trusted
        let bad_cfg = CBlockBuildConfig {
            sources: vec!["../escape.c".into()],
            ..valid_cfg.clone()
        };
        let (_, bad_diag) = ops
            .verify_cblock_trust(Some(&p), &doc, "CB1", &bad_cfg)
            .unwrap_err();
        assert_eq!(bad_diag["code"], "cblock.unsafe_path");

        // Changing defines without re-granting trust -> trust.denied
        let mut changed_cfg = valid_cfg.clone();
        changed_cfg.defines = vec!["GAIN=2".into()];
        let (trust_upd, denied_diag) = ops
            .verify_cblock_trust(Some(&p), &doc, "CB1", &changed_cfg)
            .unwrap_err();
        assert_eq!(denied_diag["code"], "trust.denied");
        assert_eq!(trust_upd.unwrap()["trustGranted"], false);

        // Re-grant and mutate profile (debug -> release) -> trust.denied
        assert_eq!(ops.grant_trust("native")["trustGranted"], true);
        let mut release_cfg = valid_cfg.clone();
        release_cfg.profile = CBlockBuildProfile::Release;
        let (trust_upd_prof, denied_prof) = ops
            .verify_cblock_trust(Some(&p), &doc, "CB1", &release_cfg)
            .unwrap_err();
        assert_eq!(denied_prof["code"], "trust.denied");
        assert_eq!(trust_upd_prof.unwrap()["trustGranted"], false);

        // Re-grant and mutate toolchain (auto -> clang) -> trust.denied
        assert_eq!(ops.grant_trust("native")["trustGranted"], true);
        let mut clang_cfg = valid_cfg.clone();
        clang_cfg.toolchain = CBlockToolchain::Clang;
        let (trust_upd_tc, denied_tc) = ops
            .verify_cblock_trust(Some(&p), &doc, "CB1", &clang_cfg)
            .unwrap_err();
        assert_eq!(denied_tc["code"], "trust.denied");
        assert_eq!(trust_upd_tc.unwrap()["trustGranted"], false);

        // Re-grant and tamper transitive header inc/sub/helper.h -> trust.denied
        assert_eq!(ops.grant_trust("native")["trustGranted"], true);
        fs::write(dir.join("inc/sub/helper.h"), "#define SCALE 9.0\n").unwrap();
        let (trust_upd2, denied_diag2) = ops
            .verify_cblock_trust(Some(&p), &doc, "CB1", &valid_cfg)
            .unwrap_err();
        assert_eq!(denied_diag2["code"], "trust.denied");
        assert_eq!(trust_upd2.unwrap()["trustGranted"], false);
    }
}
