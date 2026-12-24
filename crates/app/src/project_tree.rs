//! App-level composite project inspection, diffing, lowering to worker payloads,
//! and live/paused run prefix decoding without `manifest.json` (M1).
use crate::{
    Diagnostic, Result, RunDiagnosticEntry, RunDirectoryResult, RunManifestInfo,
    fixture::project_error, run::p2,
};
use ddea_project::{
    AffectedConnection, ClockPlan, Effective, ExternalDiffReport, ProbeTreeNode, Project,
    ResolvedTree, Snapshot, diff_project_tree, inspect_project_tree, lock_project, read_json,
    read_project, resolve_project_tree,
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

fn check_buck_profile_shape(model: &Value) -> std::result::Result<(), Diagnostic> {
    let comps = model["components"]
        .as_array()
        .ok_or_else(|| unsupported_topology("Missing Buck components"))?;
    if comps.len() != 6 {
        return Err(unsupported_topology(
            "Custom circuit topology is not supported by built-in Buck-G1 solver",
        ));
    }
    let has = |id: &str, typ: &str| comps.iter().any(|c| c["id"] == id && c["type"] == typ);
    if !(has("Vin", "Voltage")
        && has("Q1", "Switch")
        && has("D1", "Diode")
        && has("L1", "L")
        && has("C1", "C")
        && has("load", "R"))
    {
        return Err(unsupported_topology(
            "Circuit topology does not match supported Buck-G1 template",
        ));
    }
    Ok(())
}

/// Lower a validated standalone or composite project (from either `circuit` or `control` entry)
/// into the canonical `ddea_worker.exe` input payload.
pub fn lower_composite_run(project: &Project) -> Result<LoweredRunPayload> {
    let resolved = resolve_project_tree(project).map_err(project_error)?;
    let root_dir = resolved
        .root_path
        .parent()
        .ok_or_else(|| unsupported_topology("Missing project root directory"))?
        .to_path_buf();

    // Reject any uncompiled C-Blocks across the entire resolved tree.
    for (src, doc) in &resolved.templates {
        for comp in doc["components"].as_array().into_iter().flatten() {
            if comp["type"] == "CBlock" {
                let id = comp["id"].as_str().unwrap_or("<unnamed>");
                return Err(unsupported_topology(format!(
                    "Uncompiled CBlock component '{id}' in '{}' cannot run directly in built-in worker",
                    if src.is_empty() { "root" } else { src }
                )));
            }
        }
    }

    let root_doc = &resolved.templates[""];
    let workload = &root_doc["experiment"]["workload"];
    let workload_kind = workload["kind"]
        .as_str()
        .ok_or_else(|| unsupported_topology("Missing experiment.workload.kind"))?;

    match workload_kind {
        "buck-g1" => {
            // Find the circuit document containing the Buck power stage (root or child circuit).
            let buck_inst = resolved
                .plan
                .instances
                .iter()
                .find(|inst| {
                    inst.kind == "circuit"
                        && resolved.templates[&inst.source]["components"]
                            .as_array()
                            .is_some_and(|c| {
                                c.iter().any(|x| x["id"] == "Q1" && x["type"] == "Switch")
                            })
                })
                .ok_or_else(|| {
                    unsupported_topology("No Buck circuit power stage found in composite")
                })?;

            let mut model = resolved.templates[&buck_inst.source].clone();
            strip_composite_fields(&mut model);
            check_buck_profile_shape(&model)?;

            // Ensure experiment comes from the experiment root and has only built-in fields.
            let mut experiment = root_doc["experiment"].clone();
            if let Some(obj) = experiment.as_object_mut() {
                obj.remove("view");
            }
            model["experiment"] = experiment;

            // Prefix relative resource paths if the circuit template lives in a subdirectory.
            if let Some((subdir, _)) = buck_inst.source.rsplit_once('/') {
                if let Some(res_arr) = model["resources"].as_array_mut() {
                    for r in res_arr.iter_mut() {
                        if let Some(rel) = r["relativePath"].as_str() {
                            r["relativePath"] = json!(format!("{subdir}/{rel}"));
                        }
                    }
                }
                if let Some(comps) = model["components"].as_array_mut() {
                    for c in comps.iter_mut() {
                        if let Some(m) = c["model"].as_str() {
                            c["model"] = json!(format!("{subdir}/{m}"));
                        }
                    }
                }
            }

            // Validate any PI controller instances present in the composite don't introduce unsupported blocks.
            for inst in &resolved.plan.instances {
                if inst.kind == "control" {
                    let cdoc = &resolved.templates[&inst.source];
                    for comp in cdoc["components"].as_array().into_iter().flatten() {
                        if comp["type"] != "PI" {
                            return Err(unsupported_topology(format!(
                                "Unsupported control component '{}' in Buck-G1 composite",
                                comp["type"]
                            )));
                        }
                    }
                }
            }

            // Ensure canonical circuit filename for lock_project / authorize_builtin.
            let canonical_source = root_dir.join("buck_lowered.ddec");
            let standalone = Project {
                source: canonical_source,
                document: model,
            };
            let snapshot = lock_project(&standalone).map_err(project_error)?;
            authorize_builtin(&snapshot).map_err(project_error)?;
            let worker_payload = json!({
                "format": "ddea.buck-start/1",
                "snapshot": snapshot,
                "projectRoot": portable(&root_dir),
            });

            Ok(LoweredRunPayload {
                format: "ddea.buck-start/1".into(),
                workload_kind: "buck-g1".into(),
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

    let mut frames = Recorder::read_verified(dir);
    if (frames.len() as u64) > verified_prefix_d {
        frames.truncate(verified_prefix_d as usize);
    }
    let count = frames.len() as u64;

    let mut out = RunDirectoryResult {
        run_dir: dir.to_path_buf(),
        manifest: RunManifestInfo {
            format: "ddea.p2/1".into(),
            run_id: run_id.to_owned(),
            workload: workload.to_owned(),
            engine_version: if buck {
                "buck-g1/1".into()
            } else {
                "sample-worker/1".into()
            },
            digest: snapshot["digest"].as_str().unwrap_or_default().to_owned(),
            simulated: false,
            status: status.to_owned(),
            last_commit_seq: last_commit_s,
            published_prefix_seq: Some(count),
            ..Default::default()
        },
        snapshot_valid: true,
        is_complete: false,
        s_known: last_commit_s.is_some(),
        last_commit_s,
        verified_wave_seq: count,
        verified_event_seq: count,
        indexed_seq: count,
        verified_prefix_d: count,
        has_waveforms: count > 0,
        snapshot_model: model.clone(),
        ..Default::default()
    };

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

    match p2::decode(&frames, &out.manifest, snapshot) {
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
    fn lower_composite_run_rejects_cblock_and_lowers_dual_entry_identically() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let tmp = tempfile::tempdir_in(root).unwrap();
        let dir = tmp.path();

        fs::copy(
            root.join("../../tests/platform/fixtures/buck-model.json"),
            dir.join("buck-model.json"),
        )
        .unwrap();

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
            "components": [{"id": "PI1", "type": "PI", "kp": 0.01, "ki": 10.0}]
        });
        fs::write(dir.join("buck_pi.ddea"), pi_doc.to_string()).unwrap();

        let coupled = json!({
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
                "workload": {"kind": "buck-g1", "mode": "pi"},
                "step": {"time": 0.005, "component": "load", "value": 6}
            }
        });
        fs::write(dir.join("buck_coupled.ddec"), coupled.to_string()).unwrap();

        let ctrl_entry = json!({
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
        fs::write(dir.join("buck_control_entry.ddea"), ctrl_entry.to_string()).unwrap();

        let from_circuit = lower_composite_run(&Project {
            source: dir.join("buck_coupled.ddec"),
            document: coupled.clone(),
        })
        .unwrap();
        let from_control = lower_composite_run(&Project {
            source: dir.join("buck_control_entry.ddea"),
            document: ctrl_entry,
        })
        .unwrap();
        assert_eq!(from_circuit.worker_payload, from_control.worker_payload);
        assert_eq!(from_circuit.plan, from_control.plan);
        assert_eq!(from_circuit.format, "ddea.buck-start/1");

        // CBlock rejection
        let mut cblock_ctrl = pi_doc.clone();
        cblock_ctrl["components"] = json!([{"id": "CB1", "type": "CBlock"}]);
        fs::write(dir.join("buck_pi.ddea"), cblock_ctrl.to_string()).unwrap();
        let err = lower_composite_run(&Project {
            source: dir.join("buck_coupled.ddec"),
            document: coupled,
        })
        .unwrap_err();
        assert_eq!(err.code, "execution.unsupported_topology");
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
