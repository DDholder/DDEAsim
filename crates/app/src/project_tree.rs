//! App-level composite project inspection, diffing, lowering to worker payloads,
//! and live/paused run prefix decoding without `manifest.json` (M1).
use crate::{
    Diagnostic, Result, RunDiagnosticEntry, RunDirectoryResult, RunManifestInfo,
    fixture::project_error, run::p2,
};
use ddea_project::{
    AffectedConnection, ClockPlan, Effective, ExternalDiffReport, ProbeTreeNode, Project,
    ResolvedTree, Snapshot, diff_project_tree, inspect_project_tree, lock_project, prepare_input,
    read_json, read_project, resolve_project_tree,
    tree::{Instance, InstancePlan, Probe},
};
use ddea_record::{Recorder, authorize_builtin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompositeTreeSummary {
    pub root_path: PathBuf,
    pub entry_path: PathBuf,
    pub redirected_from_entry: bool,
    pub nodes: BTreeMap<String, String>,
    pub instances: Vec<Instance>,
    pub clocks: Vec<ClockPlan>,
    pub content_digest: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompositeProjectReport {
    pub valid: bool,
    pub inspect_only: bool,
    pub source_path: PathBuf,
    pub root_path: PathBuf,
    pub redirected_from_entry: bool,
    pub document: Value,
    /// The editable root from the same resolution as the plan, only for entry aliases.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_document: Option<Value>,
    pub tree: Option<CompositeTreeSummary>,
    pub probe_tree: Option<ProbeTreeNode>,
    pub normalized_plan: Option<InstancePlan>,
    pub known_digests: BTreeMap<String, String>,
    pub diagnostics: Vec<Diagnostic>,
}

fn from_resolved(
    source_path: PathBuf,
    document: Value,
    resolved: ResolvedTree,
) -> CompositeProjectReport {
    let valid = resolved.diagnostics.is_empty();
    let tree = CompositeTreeSummary {
        root_path: resolved.root_path.clone(),
        entry_path: resolved.entry_path.clone(),
        redirected_from_entry: resolved.redirected_from_entry,
        nodes: resolved.nodes,
        instances: resolved.plan.instances.clone(),
        clocks: resolved.plan.clocks.clone(),
        content_digest: resolved.plan.content_digest.clone(),
    };
    CompositeProjectReport {
        valid,
        inspect_only: resolved.inspect_only,
        source_path,
        root_path: resolved.root_path,
        redirected_from_entry: resolved.redirected_from_entry,
        document,
        root_document: resolved
            .redirected_from_entry
            .then(|| resolved.templates[""].clone()),
        tree: Some(tree),
        probe_tree: Some(resolved.plan.probe_tree.clone()),
        normalized_plan: Some(resolved.plan),
        known_digests: resolved.known_digests,
        diagnostics: resolved
            .diagnostics
            .into_iter()
            .map(|d| Diagnostic::new(&d.code, &d.message).at(&d.pointer))
            .collect(),
    }
}

/// Read-only inspection of a standalone or composite `.ddec`/`.ddea` project on disk.
/// Never compiles or executes native code.
pub fn inspect_composite_project(path: &Path) -> CompositeProjectReport {
    let project = match read_project(path) {
        Ok(p) => p,
        Err(e) => {
            return CompositeProjectReport {
                valid: false,
                inspect_only: true,
                source_path: path.to_path_buf(),
                root_path: path.to_path_buf(),
                redirected_from_entry: false,
                document: Value::Null,
                root_document: None,
                tree: None,
                probe_tree: None,
                normalized_plan: None,
                known_digests: BTreeMap::new(),
                diagnostics: project_error(e).into_list(),
            };
        }
    };
    let doc = project.document.clone();
    match inspect_project_tree(&project) {
        Ok(resolved) => from_resolved(path.to_path_buf(), doc, resolved),
        Err(e) => CompositeProjectReport {
            valid: false,
            inspect_only: true,
            source_path: path.to_path_buf(),
            root_path: path.to_path_buf(),
            redirected_from_entry: false,
            document: doc,
            root_document: None,
            tree: None,
            probe_tree: None,
            normalized_plan: None,
            known_digests: BTreeMap::new(),
            diagnostics: project_error(e).into_list(),
        },
    }
}

/// Validate an in-memory (possibly unsaved) project document against disk templates.
pub fn validate_composite_document(
    source_path: Option<&Path>,
    document: &Value,
) -> CompositeProjectReport {
    let fallback = source_path.map(Path::to_path_buf).unwrap_or_else(|| {
        if document["kind"] == "control" {
            PathBuf::from("unsaved.ddea")
        } else {
            PathBuf::from("unsaved.ddec")
        }
    });
    let project = Project {
        source: fallback.clone(),
        document: document.clone(),
    };
    match resolve_project_tree(&project) {
        Ok(resolved) => from_resolved(fallback, document.clone(), resolved),
        Err(e) => CompositeProjectReport {
            valid: false,
            inspect_only: false,
            source_path: fallback.clone(),
            root_path: fallback,
            redirected_from_entry: false,
            document: document.clone(),
            root_document: None,
            tree: None,
            probe_tree: None,
            normalized_plan: None,
            known_digests: BTreeMap::new(),
            diagnostics: project_error(e).into_list(),
        },
    }
}

/// Check referenced templates on disk against `known_digests` without losing unsaved edits.
pub fn diff_composite_project(
    known_digests: &BTreeMap<String, String>,
    root_path: &Path,
    current_doc: &Value,
) -> ExternalDiffReport {
    diff_project_tree(known_digests, root_path, current_doc)
}

pub fn format_affected_connections(affected: &[AffectedConnection]) -> String {
    affected
        .iter()
        .map(|c| {
            format!(
                "{}:{} -> {}:{} ({})",
                c.from_instance, c.from_port, c.to_instance, c.to_port, c.reason
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoweredRunPayload {
    pub format: String,
    pub workload_kind: String,
    pub project_root: PathBuf,
    pub snapshot: Snapshot,
    pub worker_payload: Value,
    pub plan: InstancePlan,
}

fn portable(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn unsupported_topology(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new("execution.unsupported_topology", msg)
}

fn strip_composite_fields(doc: &mut Value) {
    if let Some(obj) = doc.as_object_mut() {
        for key in [
            "view",
            "instances",
            "connections",
            "parameters",
            "pathOverrides",
            "probes",
            "templates",
            "fidelity",
            "experimentRoot",
        ] {
            obj.remove(key);
        }
    }
}

fn apply_effective_to_pi(comp: &mut Value, eff: &Effective) {
    for key in [
        "kp",
        "ki",
        "bias",
        "initialIntegral",
        "min",
        "max",
        "target",
    ] {
        if let Some(&val) = eff.parameters.get(key) {
            comp[key] = json!(val);
        }
    }
}

fn doc_has_l2_annotations(doc: &Value) -> bool {
    doc["components"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|c| c.get("l2Model").is_some() || c.get("l2Config").is_some())
}

fn project_l1_without_l2(doc: &mut Value) {
    let mut l1_models = std::collections::HashSet::<String>::new();
    let mut l2_models = std::collections::HashSet::<String>::new();
    if let Some(comps) = doc["components"].as_array() {
        for c in comps {
            if let Some(m) = c["model"].as_str() {
                l1_models.insert(m.replace('\\', "/"));
            }
            if let Some(m) = c["l2Model"].as_str() {
                l2_models.insert(m.replace('\\', "/"));
            }
            if let Some(m) = c["l2Config"]["spiceFile"].as_str() {
                l2_models.insert(m.replace('\\', "/"));
            }
        }
    }
    if let Some(comps) = doc.get_mut("components").and_then(Value::as_array_mut) {
        for c in comps {
            if let Some(obj) = c.as_object_mut() {
                obj.remove("l2Model");
                obj.remove("l2Config");
            }
        }
    }
    if let Some(resources) = doc.get_mut("resources").and_then(Value::as_array_mut) {
        resources.retain(|r| {
            let Some(rel) = r["relativePath"].as_str() else {
                return true;
            };
            let norm = rel.replace('\\', "/");
            if l1_models.contains(&norm) {
                return true;
            }
            if l2_models.contains(&norm) {
                return false;
            }
            norm.ends_with(".json")
        });
    }
}

struct TempStagingDir(PathBuf);

impl TempStagingDir {
    fn new() -> Result<Self> {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ddea-l1-stage-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).map_err(|e| {
            Diagnostic::new("io.error", format!("Failed creating L1 staging dir: {e}"))
        })?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempStagingDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn copy_projected_resources(
    src_root: &Path,
    dst_root: &Path,
    templates: &BTreeMap<String, Value>,
) -> Result<()> {
    for (src, doc) in templates {
        let base_rel = src.rsplit_once('/').map(|(d, _)| d);
        for res in doc["resources"].as_array().into_iter().flatten() {
            let Some(rel) = res["relativePath"].as_str() else {
                continue;
            };
            let norm = rel.replace('\\', "/");
            let full_rel = match base_rel {
                Some(dir) => format!("{dir}/{norm}"),
                None => norm,
            };
            let src_file = src_root.join(&full_rel);
            let dst_file = dst_root.join(&full_rel);
            if src_file.is_file() {
                if let Some(parent) = dst_file.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        Diagnostic::new("io.error", format!("Create dir failed: {e}"))
                    })?;
                }
                std::fs::copy(&src_file, &dst_file).map_err(|e| {
                    Diagnostic::new("io.error", format!("Copy resource failed: {e}"))
                })?;
            }
        }
    }
    Ok(())
}

/// Lower a validated standalone or composite project (from either `circuit` or `control` entry)
/// into the canonical `ddea_worker.exe` input payload.
pub fn lower_composite_run(project: &Project) -> Result<LoweredRunPayload> {
    lower_run(project, &mut Value::Null)
}

/// 预检和真正运行使用相同的冻结、授权和初始化入口。只返回报告，不保留可执行对象。
pub fn compile_circuit(project: &Project) -> Result<Value> {
    let mut report = Value::Null;
    let run = lower_run(project, &mut report)?;
    if run.workload_kind != "circuit-l1" {
        return Err(unsupported_topology("当前实验类型不支持通用 L1 电路编译。")
            .at("/experiment/workload/kind"));
    }
    Ok(report)
}

/// 扫频仅使用内置执行器。重新冻结并核对预检计划后，所有频点共用同一份输入。
pub fn circuit_sweep(
    project: &Project,
    expected: &Value,
    config: &Value,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<Value> {
    let mut report = Value::Null;
    let run = lower_run(project, &mut report)?;
    if run.workload_kind != "circuit-l1"
        || !expected.is_string()
        || report["planDigest"] != *expected
    {
        return Err(Diagnostic::new(
            "circuit.stale_plan",
            "扫频计划已变化，请重新预检。",
        ));
    }
    let result = ddea_compiler::small_signal::run_cancellable(
        &run.snapshot,
        &run.project_root,
        config,
        cancelled,
    )
    .map_err(project_error)?;
    if result["planDigest"] != *expected {
        return Err(Diagnostic::new(
            "circuit.stale_plan",
            "扫频过程中执行计划已变化，请重新预检。",
        ));
    }
    Ok(result)
}

fn lower_run(project: &Project, report: &mut Value) -> Result<LoweredRunPayload> {
    let mut resolved = resolve_project_tree(project).map_err(project_error)?;
    let root_dir = resolved
        .root_path
        .parent()
        .ok_or_else(|| unsupported_topology("Missing project root directory"))?
        .to_path_buf();

    // Reject any uncompiled C-Blocks across the entire resolved tree.
    for (src, doc) in &resolved.templates {
        for (index, comp) in doc["components"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            if comp["type"] == "CBlock" {
                let id = comp["id"].as_str().unwrap_or("未命名");
                return Err(unsupported_topology(format!(
                    "{}的 C-Block 元件 {id} 尚未编译，内置工作进程无法直接运行。",
                    if src.is_empty() { "根工程" } else { src }
                ))
                .at(if src.is_empty() {
                    format!("/components/{index}")
                } else {
                    format!(
                        "/templates/{}/components/{index}",
                        src.replace('~', "~0").replace('/', "~1")
                    )
                }));
            }
        }
    }

    // 与命令行使用同一器件模型分离规则，冻结后仍逐字段核对。
    let circuit = resolved.templates[""]["experiment"]["workload"]["kind"] == "circuit-l1";
    if circuit {
        ddea_project::project_circuit_l1(
            resolved.templates.get_mut("").expect("已解析根工程"),
            &root_dir,
        )
        .map_err(project_error)?;
    }
    let unified = ddea_project::control_inspection::is_unified(&resolved.templates[""]);
    let any_l2 = !circuit && resolved.templates.values().any(doc_has_l2_annotations);
    if unified && any_l2 {
        return Err(unsupported_topology("独立控制执行不接受器件级配置。"));
    }
    let child_has_l2 = resolved
        .templates
        .iter()
        .any(|(src, doc)| !src.is_empty() && doc_has_l2_annotations(doc));
    if any_l2 {
        for doc in resolved.templates.values_mut() {
            project_l1_without_l2(doc);
        }
    }

    let root_doc = &resolved.templates[""];
    let workload = &root_doc["experiment"]["workload"];
    let workload_kind = workload["kind"]
        .as_str()
        .ok_or_else(|| unsupported_topology("Missing experiment.workload.kind"))?;

    match workload_kind {
        "buck-g1" | "instance-samples" | "circuit-l1" | "control-unified" => {
            // The editor plan is for inspection only. Freeze and authorize the complete
            // executable graph exactly as the CLI does, never just its power stage.
            let workload_kind = workload_kind.to_owned();
            let buck = workload_kind == "buck-g1";
            if buck {
                // 与命令行及求解器共享端子校验，不能再按元件标识或固定数量筛选。
                ddea_project::BuckPlant::from_model(root_doc).map_err(|e| {
                    let mut diagnostic = project_error(e);
                    if diagnostic.pointer != "/resources" {
                        diagnostic.code = "execution.unsupported_topology".into();
                    }
                    diagnostic
                })?;
            }
            let (base, snapshot, expected_base) = if !any_l2 {
                let (base, snapshot) = prepare_input(project).map_err(project_error)?;
                (base, snapshot, root_dir.clone())
            } else if !resolved.redirected_from_entry && !child_has_l2 {
                let mut projected = project.clone();
                project_l1_without_l2(&mut projected.document);
                let (base, snapshot) = prepare_input(&projected).map_err(project_error)?;
                (base, snapshot, root_dir.clone())
            } else {
                let tmp = TempStagingDir::new()?;
                copy_projected_resources(&root_dir, tmp.path(), &resolved.templates)?;
                for (src, doc) in &resolved.templates {
                    if src.is_empty() {
                        continue;
                    }
                    let dst = tmp.path().join(src);
                    if let Some(parent) = dst.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| {
                            Diagnostic::new("io.error", format!("Create dir failed: {e}"))
                        })?;
                    }
                    std::fs::write(&dst, serde_json::to_vec(doc).unwrap()).map_err(|e| {
                        Diagnostic::new("io.error", format!("Write staged template failed: {e}"))
                    })?;
                }
                let root_name = resolved
                    .root_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("root.ddec");
                let staged_root = tmp.path().join(root_name);
                let staged_project = Project {
                    source: staged_root,
                    document: resolved.templates[""].clone(),
                };
                let (base, snapshot) = prepare_input(&staged_project).map_err(project_error)?;
                let tmp_abs = std::path::absolute(tmp.path()).map_err(|e| {
                    Diagnostic::new("io.error", format!("Resolve staged root failed: {e}"))
                })?;
                (base, snapshot, tmp_abs)
            };
            // Resolution and freezing can observe different disk revisions. Compare
            // all model fields (not view data) before pairing a plan with a snapshot.
            let mut templates = resolved.templates;
            for doc in templates.values_mut() {
                if let Some(fields) = doc.as_object_mut() {
                    fields.remove("view");
                }
            }
            let mut inspected = templates.remove("").expect("resolved root");
            if !templates.is_empty() {
                inspected["templates"] = Value::Object(templates.into_iter().collect());
            }
            if base != expected_base || inspected != snapshot["model"] {
                return Err(unsupported_topology("Project changed during preparation"));
            }
            if unified {
                let (info, worker_payload) =
                    ddea_record::control::prepare_worker(&snapshot, |plan| {
                        ddea_compiler::independent::Independent::compile(&snapshot, plan)?;
                        Ok(ddea_record::control::start_request(
                            &snapshot, &root_dir, plan,
                        ))
                    })
                    .map_err(project_error)?;
                *report = info;
                return Ok(LoweredRunPayload {
                    format: ddea_record::control::START.into(),
                    workload_kind,
                    project_root: root_dir,
                    snapshot,
                    worker_payload,
                    plan: resolved.plan,
                });
            }
            authorize_builtin(&snapshot).map_err(project_error)?;
            let format = if circuit {
                *report = ddea_compiler::preflight(&snapshot, &root_dir).map_err(project_error)?;
                "ddea.circuit-start/1"
            } else if buck {
                "ddea.buck-start/1"
            } else {
                "ddea.instance-start/1"
            };
            let mut worker_payload = json!({"format": format, "snapshot": snapshot});
            if circuit {
                worker_payload["planDigest"] = report["planDigest"].clone();
            }
            if buck || circuit {
                worker_payload["projectRoot"] = json!(portable(&root_dir));
            }

            Ok(LoweredRunPayload {
                format: format.into(),
                workload_kind,
                project_root: root_dir,
                snapshot,
                worker_payload,
                plan: resolved.plan,
            })
        }
        "pi-samples" => {
            let pi_inst = resolved
                .plan
                .instances
                .iter()
                .find(|inst| {
                    inst.kind == "control"
                        && resolved.templates[&inst.source]["components"]
                            .as_array()
                            .is_some_and(|c| c.len() == 1 && c[0]["type"] == "PI")
                })
                .ok_or_else(|| {
                    unsupported_topology(
                        "No single-PI control instance found for pi-samples workload",
                    )
                })?;

            let mut model = resolved.templates[&pi_inst.source].clone();
            strip_composite_fields(&mut model);
            model["experiment"] = root_doc["experiment"].clone();
            if let Some(comp) = model["components"]
                .as_array_mut()
                .and_then(|a| a.get_mut(0))
            {
                apply_effective_to_pi(comp, &pi_inst.effective);
            }

            let canonical_source = root_dir.join("pi_lowered.ddea");
            let standalone = Project {
                source: canonical_source,
                document: model,
            };
            let snapshot = lock_project(&standalone).map_err(project_error)?;
            authorize_builtin(&snapshot).map_err(project_error)?;
            let worker_payload = snapshot["model"].clone();

            Ok(LoweredRunPayload {
                format: "ddea.sample-start/1".into(),
                workload_kind: "pi-samples".into(),
                project_root: root_dir,
                snapshot,
                worker_payload,
                plan: resolved.plan,
            })
        }
        "stimulus" => {
            let circuit_inst = resolved
                .plan
                .instances
                .iter()
                .find(|inst| inst.kind == "circuit")
                .ok_or_else(|| {
                    unsupported_topology("No circuit instance found for stimulus workload")
                })?;

            let mut model = resolved.templates[&circuit_inst.source].clone();
            strip_composite_fields(&mut model);
            model["experiment"] = root_doc["experiment"].clone();

            let canonical_source = root_dir.join("stimulus_lowered.ddec");
            let standalone = Project {
                source: canonical_source,
                document: model,
            };
            let snapshot = lock_project(&standalone).map_err(project_error)?;
            authorize_builtin(&snapshot).map_err(project_error)?;
            let worker_payload = snapshot["model"].clone();

            Ok(LoweredRunPayload {
                format: "ddea.sample-start/1".into(),
                workload_kind: "stimulus".into(),
                project_root: root_dir,
                snapshot,
                worker_payload,
                plan: resolved.plan,
            })
        }
        other => Err(unsupported_topology(format!(
            "Unsupported composite workload '{other}'"
        ))),
    }
}

/// Read a live or paused run directory without requiring `manifest.json`, decoding
/// committed frames `1..=D` via `run::p2` into a `RunDirectoryResult`.
pub fn load_live_run_prefix(
    dir: &Path,
    snapshot: &Value,
    run_id: &str,
    status: &str,
    last_commit_s: Option<u64>,
    verified_prefix_d: u64,
) -> RunDirectoryResult {
    let model = &snapshot["model"];
    let workload = model["experiment"]["workload"]["kind"]
        .as_str()
        .unwrap_or_default();
    let buck = workload == "buck-g1";

    let mut out = RunDirectoryResult {
        run_dir: dir.to_path_buf(),
        manifest: RunManifestInfo {
            format: "ddea.p2/1".into(),
            run_id: run_id.to_owned(),
            workload: workload.to_owned(),
            engine_version: if workload == "circuit-l1" {
                "circuit-l1/1".into()
            } else if workload == "control-unified" {
                "control-unified/1".into()
            } else if buck {
                "buck-g1/1".into()
            } else {
                "sample-worker/1".into()
            },
            digest: snapshot["digest"].as_str().unwrap_or_default().to_owned(),
            simulated: false,
            status: status.to_owned(),
            last_commit_seq: last_commit_s,
            published_prefix_seq: Some(verified_prefix_d),
            ..Default::default()
        },
        snapshot_valid: true,
        is_complete: false,
        s_known: last_commit_s.is_some(),
        last_commit_s,
        snapshot_model: model.clone(),
        ..Default::default()
    };

    // 进度消息可能滞后于写入端，只读本次已发布的 D，不追读后续块。
    let mut count = 0u64;
    let decoded = {
        let mut frames = Recorder::verified_frames(dir)
            .take(usize::try_from(verified_prefix_d).unwrap_or(usize::MAX))
            .inspect(|_| count += 1);
        let decoded = p2::decode(&mut frames, &out.manifest, snapshot);
        // 解码异常时仍按实际校验通过的物理前缀报告 D。
        frames.for_each(drop);
        decoded
    };
    out.manifest.published_prefix_seq = Some(count);
    out.verified_wave_seq = count;
    out.verified_event_seq = count;
    out.indexed_seq = count;
    out.verified_prefix_d = count;
    out.has_waveforms = count > 0;

    let waves = dir.join("waves");
    if waves.is_dir() {
        out.waves_dir = Some(waves.clone());
        let mut last = 0u64;
        while last < count {
            let idx_path = waves.join(format!("{}.index.json", out.verified_block_count + 1));
            if let Ok(idx) = read_json(&idx_path)
                && let Some(next) = idx["last"].as_u64()
                && idx["first"].as_u64() == Some(last + 1)
                && next > last
                && next <= count
            {
                last = next;
                out.verified_block_count += 1;
            } else {
                break;
            }
        }
    }
    let events_path = dir.join("events.jsonl");
    if events_path.is_file() {
        out.events_path = Some(events_path);
    }

    match decoded {
        Ok(dataset) => {
            out.dataset = dataset;
            out.ok = true;
        }
        Err(e) => {
            out.diagnostics.push(RunDiagnosticEntry::from(e));
            out.ok = false;
        }
    }

    out
}

/// Flatten all probes in a `ProbeTreeNode` in deterministic order.
pub fn flatten_probe_tree(node: &ProbeTreeNode) -> Vec<Probe> {
    let mut out = node.probes.clone();
    for child in &node.children {
        out.extend(flatten_probe_tree(child));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn topology_v06_preserves_legacy_and_projects_extra_nodes() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/app/fixtures/a3/v06_buck_coupled");
        let mut project = read_project(root.join("buck_coupled.ddec"))?;
        let legacy = lower_composite_run(&project)?;
        assert_eq!(legacy.format, "ddea.buck-start/1");
        let experiment = &mut project.document["experiment"];
        experiment["workload"]["kind"] = json!("circuit-l1");
        experiment["feedback"] = json!({"p":"out","n":"0"});
        experiment["observations"] = json!({"version":1,"pairs":[{"p":"out","n":"node_1"}]});
        project.document["components"].as_array_mut().unwrap().extend([
            json!({"id":"Rf","type":"R","p":"out","n":"node_1","value":10}),
            json!({"id":"C_11","type":"C","p":"node_1","n":"0","value":0.00001,"initialVoltage":0}),
        ]);
        let plan = compile_circuit(&project)?;
        let run = lower_composite_run(&project)?;
        assert_eq!(run.format, "ddea.circuit-start/1");
        assert_eq!(plan["planDigest"], run.worker_payload["planDigest"]);
        let (mut engine, _) = ddea_compiler::CircuitRun::start(&run.snapshot, &run.project_root)?;
        let info = RunManifestInfo {
            workload: run.workload_kind,
            ..Default::default()
        };
        let meta = ddea_record::circuit_worker(&run.snapshot)?;
        let mut trace = ddea_record::CircuitTrace::new(&run.snapshot, &meta)?;
        let mut frames = vec![
            trace.observe_sample(engine.step()?)?,
            trace.observe_sample(engine.step()?)?,
        ];
        let dataset = p2::decode(frames.clone().into_iter(), &info, &run.snapshot)?;
        for (id, expected) in [
            (r#"I["Rf"]"#, 1.2),
            (r#"V["out","node_1"]"#, 12.),
            (r#"V["node_1","0"]"#, 0.),
        ] {
            let signal = dataset.find_signal(id).unwrap();
            assert!((signal.samples[0].value - expected).abs() < 1e-6);
        }
        frames[1]["units"][r#"I["Rf"]"#] = json!("V");
        assert!(p2::decode(frames.into_iter(), &info, &run.snapshot).is_err());
        assert_eq!(
            lower_composite_run(&read_project(root.join("buck_coupled.ddec"))?)?,
            legacy
        );
        Ok(())
    }

    #[test]
    fn load_live_run_prefix_reads_paused_frames_without_manifest() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let tmp = tempfile::tempdir_in(root).unwrap();
        let mut project =
            read_project(root.join("../../tests/platform/fixtures/buck.ddec")).unwrap();
        project.document["experiment"]["workload"] = json!({"kind": "buck-g1", "mode": "open"});
        let snapshot = lock_project(&project).unwrap();

        let mut writer = Recorder::new(tmp.path(), 1, 4).unwrap();
        for i in 0..=1 {
            let trace = (i..=100 * i)
                .map(|k| json!([k as f64 * 1e-7, 12.0, 1.0, 0]))
                .collect::<Vec<_>>();
            writer
                .push(json!({
                    "s": i + 1,
                    "time": (100 * i) as f64 * 1e-7,
                    "microstep": 0,
                    "values": {"vout": 12.0, "iL": 1.0, "gate": 0, "duty": 0.5},
                    "units": {"vout": "V", "iL": "A", "gate": "1", "duty": "1"},
                    "events": [],
                    "trace": trace
                }))
                .unwrap();
        }
        writer.flush().unwrap();
        drop(writer);
        assert!(!tmp.path().join("manifest.json").exists());

        let res = load_live_run_prefix(tmp.path(), &snapshot, "live-1", "paused", Some(2), 2);
        assert!(res.ok, "{:?}", res.diagnostics);
        assert!(!res.is_complete);
        assert_eq!(res.last_commit_s, Some(2));
        assert_eq!(res.verified_prefix_d, 2);
        assert_eq!(res.verified_block_count, 2);
        assert_eq!(res.dataset.find_signal("vout").unwrap().samples.len(), 101);

        let zero = load_live_run_prefix(tmp.path(), &snapshot, "live-1", "running", Some(2), 0);
        assert!(zero.ok, "{:?}", zero.diagnostics);
        assert_eq!(zero.verified_prefix_d, 0);
        assert!(!zero.has_waveforms);
        assert!(zero.dataset.signals.is_empty());
    }

    #[test]
    fn buck_freezes_the_cli_snapshot_and_never_discards_the_controller() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/app/fixtures/a3/v06_buck_coupled");
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in [
            "buck-model.json",
            "buck_pi.ddea",
            "buck_coupled.ddec",
            "buck_circuit_entry.ddec",
            "buck_control_entry.ddea",
        ] {
            fs::copy(fixture.join(name), dir.join(name)).unwrap();
        }
        let mut root = read_project(dir.join("buck_coupled.ddec")).unwrap();
        let cli = ddea_project::prepare_entry(&root.source).unwrap();
        for name in ["buck_circuit_entry.ddec", "buck_control_entry.ddea"] {
            let run = lower_composite_run(&read_project(dir.join(name)).unwrap()).unwrap();
            assert_eq!(run.project_root, cli.0);
            assert_eq!(run.snapshot, cli.1);
            assert_eq!(run.worker_payload["snapshot"], cli.1);
            assert!(run.snapshot["model"]["templates"]["buck_pi.ddea"].is_object());
        }
        root.document["instances"][0]["overrides"]["kp"] = json!(0.0199);
        let edited = lower_composite_run(&root).unwrap();
        assert_eq!(
            edited.snapshot["model"]["instances"][0]["overrides"]["kp"],
            0.0199
        );
        assert_ne!(edited.snapshot["digest"], cli.1["digest"]);
        assert_eq!(ddea_project::prepare_entry(&root.source).unwrap(), cli);

        let mut untrusted = root.clone();
        untrusted.document["components"][1]["model"] = json!("undeclared.json");
        let err = lower_composite_run(&untrusted).unwrap_err();
        assert_eq!(err.code, "component.resource");
        assert_eq!(err.pointer, "/components/1/model");

        untrusted.document["components"][1]
            .as_object_mut()
            .unwrap()
            .remove("model");
        let err = lower_composite_run(&untrusted).unwrap_err();
        assert_eq!(err.code, "trust.denied");
        assert_eq!(err.pointer, "/resources");

        let mut miswired = root.clone();
        miswired.document["components"][1]["n"] = json!("0");
        let err = lower_composite_run(&miswired).unwrap_err();
        assert_eq!(err.code, "execution.unsupported_topology");
        assert_eq!(err.pointer, "/components");

        let mut cblock_ctrl = read_json(dir.join("buck_pi.ddea")).unwrap();
        cblock_ctrl["components"] = json!([{"id": "CB1", "type": "CBlock"}]);
        fs::write(dir.join("buck_pi.ddea"), cblock_ctrl.to_string()).unwrap();
        let err = lower_composite_run(&root).unwrap_err();
        assert_eq!(err.code, "execution.unsupported_topology");

        // A valid graph with an unimplemented PI component must not run a default PI.
        cblock_ctrl["components"][0] = json!({"id": "PI1", "type": "Gain"});
        fs::write(dir.join("buck_pi.ddea"), cblock_ctrl.to_string()).unwrap();
        assert!(validate_composite_document(Some(&root.source), &root.document).valid);
        assert!(lower_composite_run(&root).is_err());
    }

    #[test]
    fn sibling_instances_keep_cli_slots_overrides_and_resource_restrictions() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/p3");
        let (base, snapshot) = ddea_project::prepare_entry(dir.join("root.ddec")).unwrap();
        for name in ["entry.ddea", "root.ddec"] {
            let input = read_project(dir.join(name)).unwrap();
            let run = lower_composite_run(&input).unwrap();
            assert_eq!(run.project_root, base);
            assert_eq!(run.plan.instances.len(), 3);
            assert_eq!(
                run.worker_payload,
                json!({"format":"ddea.instance-start/1", "snapshot": snapshot})
            );
            for (inst, (path, gain)) in run.plan.instances[1..]
                .iter()
                .zip([("left", 3.), ("right", 2.)])
            {
                assert_eq!(inst.path, path);
                assert_eq!(inst.effective.parameters["gain"], gain);
            }
        }
        let mut invalid = read_project(dir.join("root.ddec")).unwrap();
        invalid.document["resources"] = json!([{"relativePath": "block.ddea"}]);
        assert_eq!(
            lower_composite_run(&invalid).unwrap_err().code,
            "trust.denied"
        );
    }

    #[test]
    fn a3_disk_fixtures_validate_and_lower_consistently() {
        let a3_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/app/fixtures/a3");

        // V06 dual-entry equivalence on disk fixtures
        let circ_report =
            inspect_composite_project(&a3_dir.join("v06_buck_coupled/buck_coupled.ddec"));
        let ctrl_report =
            inspect_composite_project(&a3_dir.join("v06_buck_coupled/buck_control_entry.ddea"));
        let circ_alias_report =
            inspect_composite_project(&a3_dir.join("v06_buck_coupled/buck_circuit_entry.ddec"));
        assert!(circ_report.valid && ctrl_report.valid && circ_alias_report.valid);
        assert_eq!(circ_report.normalized_plan, ctrl_report.normalized_plan);
        assert_eq!(
            circ_report.normalized_plan,
            circ_alias_report.normalized_plan
        );

        let circ_proj = read_project(a3_dir.join("v06_buck_coupled/buck_coupled.ddec")).unwrap();
        let ctrl_proj =
            read_project(a3_dir.join("v06_buck_coupled/buck_control_entry.ddea")).unwrap();
        assert_eq!(
            lower_composite_run(&circ_proj).unwrap().worker_payload,
            lower_composite_run(&ctrl_proj).unwrap().worker_payload
        );

        // pi-samples composite applies overrides onto PI1
        let pi_proj =
            read_project(a3_dir.join("pi_samples_composite/pi_samples_root.ddea")).unwrap();
        let pi_lowered = lower_composite_run(&pi_proj).unwrap();
        assert_eq!(pi_lowered.workload_kind, "pi-samples");
        assert_eq!(pi_lowered.worker_payload["components"][0]["kp"], 0.02);
        assert_eq!(pi_lowered.worker_payload["components"][0]["ki"], 12.0);

        // cblock fixture fails cleanly with execution.unsupported_topology
        let cb_proj = read_project(a3_dir.join("cblock_sample/cblock_project.ddea")).unwrap();
        let err = lower_composite_run(&cb_proj).unwrap_err();
        assert_eq!(err.code, "execution.unsupported_topology");

        // breaking_port fixture reports invalid connection
        let broken = inspect_composite_project(&a3_dir.join("breaking_port/parent.ddec"));
        assert!(!broken.valid);
        assert_eq!(broken.diagnostics[0].code, "connection.port");

        // cycle fixture reports reference.cycle
        let cycle = inspect_composite_project(&a3_dir.join("cycle/node_a.ddec"));
        assert!(!cycle.valid);
        assert_eq!(cycle.diagnostics[0].code, "reference.cycle");
    }
}
