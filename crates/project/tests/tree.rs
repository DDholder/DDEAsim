use ddea_project::{
    Diagnostics, MAX_DEPTH, Project, compute_known_digests, diff_project_tree,
    inspect_project_tree, lock_tree_snapshot, normalize_run_plan, prepare_tree_entry, read_json,
    read_project, resolve_project_tree, validate_circuit_netlist, verify_tree_snapshot,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn a3_fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/app/fixtures/a3")
        .join(rel)
}

fn write_json(path: &Path, doc: &Value) {
    fs::write(path, serde_json::to_string_pretty(doc).unwrap()).unwrap();
}

fn expect_diag(err: anyhow::Error, expected_code: &str) -> Diagnostics {
    let diags = err.downcast::<Diagnostics>().unwrap();
    assert!(
        diags.0.iter().any(|d| d.code == expected_code),
        "expected diagnostic code {expected_code}, got: {diags}"
    );
    diags
}

fn control_template(id: &str) -> Value {
    json!({
        "schemaVersion": "1.0",
        "interfaceVersion": "1.0",
        "projectId": id,
        "kind": "control",
        "clocks": [{"clockId": "pwm", "period": 1e-5}],
        "parameters": [
            {"parameterId": "kp", "default": 0.01, "min": 0.0, "max": 1.0, "unit": "1", "visible": true, "structural": false},
            {"parameterId": "ki", "default": 10.0, "min": 0.0, "max": 100.0, "unit": "1", "visible": true, "structural": false},
            {"parameterId": "gain", "default": 1.0, "min": 0.1, "max": 10.0, "unit": "1", "visible": true},
            {"parameterId": "internal_trim", "default": 0.5, "unit": "1", "visible": false}
        ],
        "ports": [
            {"portId": "vout", "name": "Vout", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm"},
            {"portId": "duty", "name": "Duty", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": ["vout"]}
        ],
        "probes": [
            {"probeId": "p", "name": "Duty Probe", "unit": "1", "dtype": "double", "policy": "commit", "side": "right"}
        ],
        "components": [
            {"id": "PI1", "type": "PI", "kp": 0.01, "ki": 10.0}
        ]
    })
}

fn circuit_parent(
    id: &str,
    instances: Value,
    connections: Value,
    path_overrides: Option<Value>,
) -> Value {
    let mut doc = json!({
        "schemaVersion": "1.0",
        "interfaceVersion": "1.0",
        "projectId": id,
        "kind": "circuit",
        "clocks": [{"clockId": "pwm", "period": 1e-5}],
        "ports": [
            {"portId": "vout_l", "name": "Vout L", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm", "directInputs": []},
            {"portId": "duty_l", "name": "Duty L", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm"},
            {"portId": "vout_r", "name": "Vout R", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm", "directInputs": []},
            {"portId": "duty_r", "name": "Duty R", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm"}
        ],
        "instances": instances,
        "connections": connections,
        "components": [
            {"id": "Vin", "type": "Voltage", "p": "in", "n": "0", "value": 24},
            {"id": "R1", "type": "R", "p": "in", "n": "0", "value": 10}
        ],
        "probes": [
            {"probeId": "p_root", "name": "Bus Voltage", "unit": "V", "dtype": "double", "policy": "commit", "side": "left"}
        ]
    });
    if let Some(po) = path_overrides {
        doc["pathOverrides"] = po;
    }
    doc
}

#[test]
fn cycle_detection_and_sibling_reuse_with_probe_rename() {
    // Disk fixture cycle A -> B -> A
    let fixture_cycle = read_project(a3_fixture("cycle/node_a.ddec")).unwrap();
    let diags = expect_diag(
        resolve_project_tree(&fixture_cycle).unwrap_err(),
        "reference.cycle",
    );
    assert!(diags.0[0].message.contains("cycle-a -> cycle-b -> cycle-a"));

    // Programmatic cycle A -> B -> A
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let a_doc = json!({
        "schemaVersion": "1.0", "interfaceVersion": "1.0", "projectId": "A", "kind": "circuit", "ports": [],
        "instances": [{"instanceId": "b", "targetProjectId": "B", "relativePath": "b.ddea", "interfaceVersion": "1.0"}]
    });
    let b_doc = json!({
        "schemaVersion": "1.0", "interfaceVersion": "1.0", "projectId": "B", "kind": "control", "ports": [],
        "instances": [{"instanceId": "a", "targetProjectId": "A", "relativePath": "a.ddec", "interfaceVersion": "1.0"}]
    });
    write_json(&dir.join("a.ddec"), &a_doc);
    write_json(&dir.join("b.ddea"), &b_doc);
    let diags = expect_diag(
        resolve_project_tree(&Project {
            source: dir.join("a.ddec"),
            document: a_doc,
        })
        .unwrap_err(),
        "reference.cycle",
    );
    assert!(diags.0[0].message.contains("A -> B -> A"));

    // Sibling reuse (`left`, `right` referencing the same template) with distinct probeTree keys (`left/p`, `right/p`)
    let tpl = control_template("pi-tpl");
    write_json(&dir.join("pi_tpl.ddea"), &tpl);
    let root_doc = circuit_parent(
        "sibling-root",
        json!([
            {"instanceId": "left", "targetProjectId": "pi-tpl", "relativePath": "pi_tpl.ddea", "interfaceVersion": "1.0", "overrides": {"kp": 0.02}},
            {"instanceId": "right", "targetProjectId": "pi-tpl", "relativePath": "pi_tpl.ddea", "interfaceVersion": "1.0", "overrides": {"kp": 0.04}}
        ]),
        json!([
            {"from": {"instanceId": "self", "portId": "vout_l"}, "to": {"instanceId": "left", "portId": "vout"}},
            {"from": {"instanceId": "left", "portId": "duty"}, "to": {"instanceId": "self", "portId": "duty_l"}},
            {"from": {"instanceId": "self", "portId": "vout_r"}, "to": {"instanceId": "right", "portId": "vout"}},
            {"from": {"instanceId": "right", "portId": "duty"}, "to": {"instanceId": "self", "portId": "duty_r"}}
        ]),
        None,
    );
    let root_path = dir.join("sibling_root.ddec");
    write_json(&root_path, &root_doc);

    let proj = Project {
        source: root_path.clone(),
        document: root_doc,
    };
    let resolved = resolve_project_tree(&proj).unwrap();
    assert_eq!(resolved.plan.probe_tree.node_id, "");
    assert_eq!(resolved.plan.probe_tree.probes[0].key, "p_root");
    assert_eq!(resolved.plan.probe_tree.children.len(), 2);
    assert_eq!(resolved.plan.probe_tree.children[0].instance_path, "left");
    assert_eq!(resolved.plan.probe_tree.children[0].probes[0].key, "left/p");
    assert_eq!(resolved.plan.probe_tree.children[1].instance_path, "right");
    assert_eq!(
        resolved.plan.probe_tree.children[1].probes[0].key,
        "right/p"
    );

    // Probe display rename in template preserves probeId/key and connections across sibling instances
    let mut renamed_tpl = tpl;
    renamed_tpl["probes"][0]["name"] = json!("Renamed Duty Output");
    write_json(&dir.join("pi_tpl.ddea"), &renamed_tpl);
    let after_rename = resolve_project_tree(&proj).unwrap();
    assert_eq!(after_rename.plan.connections, resolved.plan.connections);
    for (idx, path) in [(0, "left"), (1, "right")] {
        let p = &after_rename.plan.probe_tree.children[idx].probes[0];
        assert_eq!(p.id, "p");
        assert_eq!(p.key, format!("{path}/p"));
        assert_eq!(p.name, "Renamed Duty Output");
    }

    // Fixture sibling reuse sanity
    let sib_fixture = read_project(a3_fixture("sibling_reuse/dual_channel_root.ddec")).unwrap();
    let sib_resolved = resolve_project_tree(&sib_fixture).unwrap();
    assert_eq!(sib_resolved.plan.probe_tree.children.len(), 2);
    assert_eq!(
        sib_resolved.plan.probe_tree.children[0].probes[0].key,
        "left/p_duty"
    );
    assert_eq!(
        sib_resolved.plan.probe_tree.children[1].probes[0].key,
        "right/p_duty"
    );
}

#[test]
fn overrides_precedence_disk_immutability_fidelity_and_diagnostics() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    // Three-level hierarchy: root -> mid -> inner
    let inner = control_template("inner-tpl");
    let inner_path = dir.join("inner.ddea");
    write_json(&inner_path, &inner);
    let inner_bytes_before = fs::read(&inner_path).unwrap();

    let mid = json!({
        "schemaVersion": "1.0",
        "interfaceVersion": "1.0",
        "projectId": "mid-tpl",
        "kind": "control",
        "clocks": [{"clockId": "pwm", "period": 1e-5}],
        "ports": [
            {"portId": "vout", "name": "Vout", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm"},
            {"portId": "duty", "name": "Duty", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": ["vout"]}
        ],
        "instances": [
            {
                "instanceId": "leaf",
                "targetProjectId": "inner-tpl",
                "relativePath": "inner.ddea",
                "interfaceVersion": "1.0",
                "fidelity": "L1",
                "overrides": {"kp": 0.05, "ki": 20.0}
            }
        ],
        "connections": []
    });
    let mid_path = dir.join("mid.ddea");
    write_json(&mid_path, &mid);
    let mid_bytes_before = fs::read(&mid_path).unwrap();

    let root = circuit_parent(
        "override-root",
        json!([
            {
                "instanceId": "mid_a",
                "targetProjectId": "mid-tpl",
                "relativePath": "mid.ddea",
                "interfaceVersion": "1.0"
            },
            {
                "instanceId": "direct_b",
                "targetProjectId": "inner-tpl",
                "relativePath": "inner.ddea",
                "interfaceVersion": "1.0",
                "overrides": {"kp": 0.08}
            }
        ]),
        json!([
            {"from": {"instanceId": "self", "portId": "vout_l"}, "to": {"instanceId": "mid_a", "portId": "vout"}},
            {"from": {"instanceId": "mid_a", "portId": "duty"}, "to": {"instanceId": "self", "portId": "duty_l"}}
        ]),
        Some(json!([
            {"path": "mid_a/leaf", "fidelity": "L0", "overrides": {"kp": 0.12}}
        ])),
    );
    let root_path = dir.join("root.ddec");
    write_json(&root_path, &root);

    let proj = Project {
        source: root_path.clone(),
        document: root.clone(),
    };
    let resolved = resolve_project_tree(&proj).unwrap();
    let by_path: std::collections::BTreeMap<_, _> = resolved
        .plan
        .instances
        .iter()
        .map(|i| (i.path.as_str(), i))
        .collect();

    // mid_a/leaf: template default (gain=1.0) < instances[].overrides (ki=20.0, kp=0.05) < pathOverrides[] (kp=0.12, fidelity=L0)
    let leaf = by_path["mid_a/leaf"];
    assert_eq!(leaf.effective.parameters["gain"], 1.0);
    assert_eq!(leaf.effective.parameters["ki"], 20.0);
    assert_eq!(leaf.effective.parameters["kp"], 0.12);
    assert_eq!(leaf.effective.fidelity, "L0");

    // direct_b: template default (ki=10.0) < instances[].overrides (kp=0.08)
    let direct_b = by_path["direct_b"];
    assert_eq!(direct_b.effective.parameters["kp"], 0.08);
    assert_eq!(direct_b.effective.parameters["ki"], 10.0);
    assert_eq!(direct_b.effective.fidelity, "L1");

    // Source template files on disk remain completely unmodified after resolution & freezing
    let _snap = lock_tree_snapshot(&proj).unwrap();
    assert_eq!(fs::read(&inner_path).unwrap(), inner_bytes_before);
    assert_eq!(fs::read(&mid_path).unwrap(), mid_bytes_before);

    // Table-driven override & fidelity rejection cases
    let cases = [
        (
            "L2 on instance",
            circuit_parent(
                "bad",
                json!([{"instanceId": "c", "targetProjectId": "inner-tpl", "relativePath": "inner.ddea", "interfaceVersion": "1.0", "fidelity": "L2"}]),
                json!([]),
                None,
            ),
            "fidelity.unavailable",
        ),
        (
            "L2 on pathOverride",
            circuit_parent(
                "bad",
                json!([{"instanceId": "c", "targetProjectId": "inner-tpl", "relativePath": "inner.ddea", "interfaceVersion": "1.0"}]),
                json!([]),
                Some(json!([{"path": "c", "fidelity": "L2"}])),
            ),
            "fidelity.unavailable",
        ),
        (
            "unknown override parameter",
            circuit_parent(
                "bad",
                json!([{"instanceId": "c", "targetProjectId": "inner-tpl", "relativePath": "inner.ddea", "interfaceVersion": "1.0", "overrides": {"does_not_exist": 1.0}}]),
                json!([]),
                None,
            ),
            "override.unknown",
        ),
        (
            "hidden override parameter",
            circuit_parent(
                "bad",
                json!([{"instanceId": "c", "targetProjectId": "inner-tpl", "relativePath": "inner.ddea", "interfaceVersion": "1.0", "overrides": {"internal_trim": 0.9}}]),
                json!([]),
                None,
            ),
            "override.hidden",
        ),
        (
            "out-of-range override parameter",
            circuit_parent(
                "bad",
                json!([{"instanceId": "c", "targetProjectId": "inner-tpl", "relativePath": "inner.ddea", "interfaceVersion": "1.0", "overrides": {"kp": 99.0}}]),
                json!([]),
                None,
            ),
            "override.range",
        ),
        (
            "empty pathOverride",
            circuit_parent(
                "bad",
                json!([{"instanceId": "c", "targetProjectId": "inner-tpl", "relativePath": "inner.ddea", "interfaceVersion": "1.0"}]),
                json!([]),
                Some(json!([{"path": "c"}])),
            ),
            "override.empty",
        ),
    ];

    for (label, bad_doc, code) in cases {
        let err = resolve_project_tree(&Project {
            source: root_path.clone(),
            document: bad_doc,
        })
        .unwrap_err();
        let diags = expect_diag(err, code);
        assert!(!diags.0[0].message.is_empty(), "{label}");
    }
}

#[test]
fn view_digest_isolation_across_root_and_templates() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let mut tpl = control_template("pi-tpl");
    write_json(&dir.join("pi_tpl.ddea"), &tpl);

    let mut root_doc = circuit_parent(
        "view-root",
        json!([{"instanceId": "ctrl", "targetProjectId": "pi-tpl", "relativePath": "pi_tpl.ddea", "interfaceVersion": "1.0"}]),
        json!([
            {"from": {"instanceId": "self", "portId": "vout_l"}, "to": {"instanceId": "ctrl", "portId": "vout"}},
            {"from": {"instanceId": "ctrl", "portId": "duty"}, "to": {"instanceId": "self", "portId": "duty_l"}}
        ]),
        None,
    );
    let root_path = dir.join("view_root.ddec");
    write_json(&root_path, &root_doc);

    let base_proj = Project {
        source: root_path.clone(),
        document: root_doc.clone(),
    };
    let snap_base = lock_tree_snapshot(&base_proj).unwrap();
    let plan_base = normalize_run_plan(&base_proj).unwrap();
    verify_tree_snapshot(&snap_base, dir).unwrap();

    // Mutate view metadata (pan/zoom, component coordinates/rotation, wire waypoints) in both root and child template
    root_doc["view"] = json!({
        "pan": [320.5, -140.0],
        "zoom": 1.75,
        "components": {
            "Vin": {"x": 120, "y": 240, "rotation": 90},
            "R1": {"x": 420, "y": 240, "rotation": 180}
        },
        "waypoints": {
            "conn_0": [{"x": 200, "y": 100}, {"x": 300, "y": 100}]
        }
    });
    tpl["view"] = json!({
        "pan": [-50, 80],
        "zoom": 0.5,
        "components": {"PI1": {"x": 300, "y": 150, "rotation": 0}},
        "waypoints": {"w1": [{"x": 10, "y": 20}]}
    });
    write_json(&dir.join("pi_tpl.ddea"), &tpl);

    let moved_proj = Project {
        source: root_path,
        document: root_doc.clone(),
    };
    let snap_moved = lock_tree_snapshot(&moved_proj).unwrap();
    let plan_moved = normalize_run_plan(&moved_proj).unwrap();

    assert_eq!(snap_base["digest"], snap_moved["digest"]);
    assert_eq!(plan_base.content_digest, plan_moved.content_digest);
    assert_eq!(plan_base, plan_moved);

    // Changing a model parameter MUST change digest
    root_doc["instances"][0]["overrides"] = json!({"kp": 0.09});
    let changed_proj = Project {
        source: dir.join("view_root.ddec"),
        document: root_doc,
    };
    let snap_changed = lock_tree_snapshot(&changed_proj).unwrap();
    let plan_changed = normalize_run_plan(&changed_proj).unwrap();
    assert_ne!(snap_base["digest"], snap_changed["digest"]);
    assert_ne!(plan_base.content_digest, plan_changed.content_digest);
}

#[test]
fn v06_dual_entry_equivalence() {
    let circuit_entry =
        read_project(a3_fixture("v06_buck_coupled/buck_circuit_entry.ddec")).unwrap();
    let control_entry =
        read_project(a3_fixture("v06_buck_coupled/buck_control_entry.ddea")).unwrap();
    let direct_coupled = read_project(a3_fixture("v06_buck_coupled/buck_coupled.ddec")).unwrap();

    let plan_circ = normalize_run_plan(&circuit_entry).unwrap();
    let plan_ctrl = normalize_run_plan(&control_entry).unwrap();
    let plan_direct = normalize_run_plan(&direct_coupled).unwrap();

    assert_eq!(plan_circ.instances, plan_ctrl.instances);
    assert_eq!(plan_circ.connections, plan_ctrl.connections);
    assert_eq!(plan_circ.clocks, plan_ctrl.clocks);
    assert_eq!(plan_circ.probe_tree, plan_ctrl.probe_tree);
    assert_eq!(plan_circ.content_digest, plan_ctrl.content_digest);
    assert_eq!(plan_circ, plan_direct);

    // Frozen snapshots prepared from either entry are also identical
    let (dir_circ, snap_circ) =
        prepare_tree_entry(a3_fixture("v06_buck_coupled/buck_circuit_entry.ddec")).unwrap();
    let (dir_ctrl, snap_ctrl) =
        prepare_tree_entry(a3_fixture("v06_buck_coupled/buck_control_entry.ddea")).unwrap();
    assert_eq!(dir_circ, dir_ctrl);
    assert_eq!(snap_circ["digest"], snap_ctrl["digest"]);
    assert_eq!(snap_circ, snap_ctrl);
}

#[test]
fn external_diff_non_breaking_vs_breaking_port_blocking() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let mut tpl = control_template("pi-tpl");
    write_json(&dir.join("pi_tpl.ddea"), &tpl);

    let root_doc = circuit_parent(
        "diff-root",
        json!([{"instanceId": "ctrl", "targetProjectId": "pi-tpl", "relativePath": "pi_tpl.ddea", "interfaceVersion": "1.0", "overrides": {"kp": 0.02}}]),
        json!([
            {"from": {"instanceId": "self", "portId": "vout_l"}, "to": {"instanceId": "ctrl", "portId": "vout"}},
            {"from": {"instanceId": "ctrl", "portId": "duty"}, "to": {"instanceId": "self", "portId": "duty_l"}}
        ]),
        None,
    );
    let root_path = dir.join("diff_root.ddec");
    write_json(&root_path, &root_doc);

    let known = compute_known_digests(&root_path, &root_doc).unwrap();
    let clean = diff_project_tree(&known, &root_path, &root_doc);
    assert!(!clean.has_changes);
    assert!(!clean.breaking);

    // Non-breaking tweak: change default param & probe display name & add unconnected port
    tpl["parameters"][0]["default"] = json!(0.015);
    tpl["probes"][0]["name"] = json!("Duty Renamed");
    tpl["ports"].as_array_mut().unwrap().push(json!({
        "portId": "aux", "name": "Aux", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": []
    }));
    write_json(&dir.join("pi_tpl.ddea"), &tpl);

    let non_breaking = diff_project_tree(&known, &root_path, &root_doc);
    assert!(non_breaking.has_changes);
    assert!(!non_breaking.breaking);
    assert_eq!(non_breaking.items.len(), 1);
    assert!(non_breaking.items[0].migratable);
    assert!(non_breaking.affected_connections.is_empty());

    // Breaking tweak 1: mutate connected port dtype/unit on `vout`
    tpl["ports"][0]["dtype"] = json!("float");
    write_json(&dir.join("pi_tpl.ddea"), &tpl);
    let mutated = diff_project_tree(&known, &root_path, &root_doc);
    assert!(mutated.has_changes);
    assert!(mutated.breaking);
    assert_eq!(mutated.items[0].code, "reference.port_breaking");
    assert_eq!(mutated.affected_connections.len(), 1);
    assert_eq!(mutated.affected_connections[0].to_instance, "ctrl");
    assert_eq!(mutated.affected_connections[0].to_port, "vout");

    // Breaking tweak 2: delete connected port `vout`
    tpl["ports"] = json!([
        {"portId": "duty", "name": "Duty", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": []}
    ]);
    write_json(&dir.join("pi_tpl.ddea"), &tpl);
    let deleted = diff_project_tree(&known, &root_path, &root_doc);
    assert!(deleted.has_changes);
    assert!(deleted.breaking);
    assert_eq!(deleted.items[0].code, "reference.port_breaking");
    assert_eq!(deleted.affected_connections.len(), 1);
    assert_eq!(deleted.affected_connections[0].from_instance, "self");
    assert_eq!(deleted.affected_connections[0].from_port, "vout_l");
    assert_eq!(deleted.affected_connections[0].to_instance, "ctrl");
    assert_eq!(deleted.affected_connections[0].to_port, "vout");

    // Fixture breaking_port check
    let bp_root = a3_fixture("breaking_port/parent.ddec");
    let bp_doc = read_json(&bp_root).unwrap();
    let bp_diff = diff_project_tree(&Default::default(), &bp_root, &bp_doc);
    assert!(bp_diff.breaking);
    assert_eq!(bp_diff.items[0].code, "reference.port_breaking");
    assert_eq!(bp_diff.affected_connections[0].to_port, "vout");
}

#[test]
fn generic_storage_is_distinct_from_open_terminals_and_disconnected_islands() {
    let mut root = read_project(a3_fixture("v06_buck_coupled/buck_coupled.ddec")).unwrap();
    root.document["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"C_11","type":"C","p":"node_1","n":"0","value":1e-5,"initialVoltage":2}));
    expect_diag(
        resolve_project_tree(&root).unwrap_err(),
        "circuit.floating_terminal",
    );
    root.document["experiment"]["workload"]["kind"] = json!("circuit-l1");
    let locked = lock_tree_snapshot(&root).unwrap();
    assert_eq!(locked, ddea_project::prepare_input(&root).unwrap().1);
    let plan = ddea_project::circuit_plan(&locked).unwrap();
    assert_eq!(plan["nets"]["node_1"], json!(["C_11.p"]));
    let mut open = root.clone();
    open.document["view"]["openNets"] = json!(["node_1"]);
    for failure in [
        lock_tree_snapshot(&open).unwrap_err(),
        ddea_project::prepare_input(&open).unwrap_err(),
    ] {
        let diagnostic = expect_diag(failure, "circuit.open_terminal");
        assert_eq!(diagnostic.0[0].pointer, "/view/openNets");
    }
    let mut missing = root.clone();
    missing.document["components"][6]
        .as_object_mut()
        .unwrap()
        .remove("p");
    let diagnostic = expect_diag(
        resolve_project_tree(&missing).unwrap_err(),
        "circuit.open_terminal",
    );
    assert_eq!(diagnostic.0[0].pointer, "/components/6/p");
    let mut island = root.clone();
    island.document["components"][6]["n"] = json!("unreferenced");
    expect_diag(
        resolve_project_tree(&island).unwrap_err(),
        "circuit.floating_terminal",
    );
    root.document["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"Voltage","id":"conflict","p":"in","n":"0","value":13}));
    expect_diag(
        resolve_project_tree(&root).unwrap_err(),
        "circuit.voltage_loop",
    );
}

#[test]
fn power_interface_and_netlist_validation() {
    // 1. Valid electrical net merge across physical ports
    let valid_circuit = json!({
        "schemaVersion": "1.0",
        "interfaceVersion": "1.0",
        "projectId": "net-merge",
        "kind": "circuit",
        "ports": [
            {"portId": "bus_a", "name": "Bus A", "direction": "inout", "kind": "physical", "dtype": "double", "width": 1, "unit": "V", "clockId": "continuous"},
            {"portId": "bus_b", "name": "Bus B", "direction": "inout", "kind": "physical", "dtype": "double", "width": 1, "unit": "V", "clockId": "continuous"}
        ],
        "connections": [
            {"from": {"instanceId": "self", "portId": "bus_a"}, "to": {"instanceId": "self", "portId": "bus_b"}}
        ],
        "components": [
            {"id": "V1", "type": "Voltage", "p": "bus_a", "n": "0", "value": 12.0},
            {"id": "R1", "type": "R", "p": "bus_b", "n": "0", "value": 6.0}
        ]
    });
    assert!(
        validate_circuit_netlist(&valid_circuit).is_empty(),
        "merged physical net should satisfy ground & reachability"
    );
    let tmp = tempfile::tempdir().unwrap();
    let valid_path = tmp.path().join("net_merge.ddec");
    write_json(&valid_path, &valid_circuit);
    assert!(
        resolve_project_tree(&Project {
            source: valid_path,
            document: valid_circuit
        })
        .is_ok()
    );

    // 2. Direct physical <-> signal connection rejected
    let phys_to_sig = json!({
        "schemaVersion": "1.0",
        "interfaceVersion": "1.0",
        "projectId": "bad-cross",
        "kind": "circuit",
        "ports": [
            {"portId": "node_sw", "name": "SW", "direction": "inout", "kind": "physical", "dtype": "double", "width": 1, "unit": "V", "clockId": "continuous"},
            {"portId": "sig_in", "name": "Sig", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "continuous"}
        ],
        "connections": [
            {"from": {"instanceId": "self", "portId": "node_sw"}, "to": {"instanceId": "self", "portId": "sig_in"}}
        ],
        "components": [
            {"id": "V1", "type": "Voltage", "p": "node_sw", "n": "0", "value": 12.0},
            {"id": "R1", "type": "R", "p": "node_sw", "n": "0", "value": 6.0}
        ]
    });
    expect_diag(
        resolve_project_tree(&Project {
            source: tmp.path().join("bad_cross.ddec"),
            document: phys_to_sig,
        })
        .unwrap_err(),
        "connection.kind",
    );

    // 3. Missing ground
    let no_ground = json!({
        "kind": "circuit",
        "components": [
            {"id": "V1", "type": "Voltage", "p": "a", "n": "b", "value": 12.0},
            {"id": "R1", "type": "R", "p": "a", "n": "b", "value": 10.0}
        ]
    });
    assert!(
        validate_circuit_netlist(&no_ground)
            .iter()
            .any(|d| d.code == "circuit.missing_ground")
    );

    // 4. Parallel ideal voltage sources -> circuit.voltage_loop
    let parallel_v = json!({
        "kind": "circuit",
        "components": [
            {"id": "V1", "type": "Voltage", "p": "bus", "n": "0", "value": 12.0},
            {"id": "V2", "type": "Voltage", "p": "bus", "n": "0", "value": 15.0},
            {"id": "R1", "type": "R", "p": "bus", "n": "0", "value": 10.0}
        ]
    });
    assert!(
        validate_circuit_netlist(&parallel_v)
            .iter()
            .any(|d| d.code == "circuit.voltage_loop")
    );
}

#[test]
fn max_depth_64_enforcement() {
    assert_eq!(MAX_DEPTH, 64);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let leaf = json!({
        "schemaVersion": "1.0", "interfaceVersion": "1.0", "projectId": "p_leaf", "kind": "control", "ports": []
    });
    write_json(&dir.join("p_leaf.ddea"), &leaf);

    let mut prev_id = "p_leaf".to_owned();
    let mut prev_file = "p_leaf.ddea".to_owned();
    for depth in (0..=MAX_DEPTH).rev() {
        let pid = format!("p_{depth}");
        let fname = format!("p_{depth}.ddea");
        let doc = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": pid,
            "kind": "control",
            "ports": [],
            "instances": [
                {"instanceId": "child", "targetProjectId": prev_id, "relativePath": prev_file, "interfaceVersion": "1.0"}
            ]
        });
        write_json(&dir.join(&fname), &doc);
        prev_id = pid;
        prev_file = fname;
    }

    // Chain of MAX_DEPTH child hops (p_1 -> ... -> p_64 -> p_leaf has stack max len 64 <= 64, wait: p_1 is root, p_leaf is 64th child)
    // Wait: p_1 -> p_2 -> ... -> p_64 -> p_leaf has 64 child hops (p_1 has depth 0, p_leaf has depth 64). That passes!
    let ok_path = dir.join("p_1.ddea");
    let ok_doc = read_json(&ok_path).unwrap();
    let ok_res = resolve_project_tree(&Project {
        source: ok_path,
        document: ok_doc,
    })
    .unwrap();
    assert_eq!(ok_res.plan.instances.len(), MAX_DEPTH + 1);

    // Adding one more level (p_0 -> p_1 -> ... -> p_leaf = 65 child hops > MAX_DEPTH=64) fails with reference.limit
    let over_path = dir.join("p_0.ddea");
    let over_doc = read_json(&over_path).unwrap();
    expect_diag(
        resolve_project_tree(&Project {
            source: over_path,
            document: over_doc,
        })
        .unwrap_err(),
        "reference.limit",
    );

    // Unknown major schemaVersion puts inspect_project_tree into inspect_only mode
    let inspect_doc = json!({
        "schemaVersion": "2.0",
        "interfaceVersion": "1.0",
        "projectId": "future-root",
        "kind": "control",
        "ports": []
    });
    let inspected = inspect_project_tree(&Project {
        source: dir.join("future.ddea"),
        document: inspect_doc,
    })
    .unwrap();
    assert!(inspected.inspect_only);
    assert_eq!(inspected.diagnostics[0].code, "version.unsupported");
}

#[test]
fn external_diff_detects_grandchild_breaking_change() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let mut leaf = json!({
        "schemaVersion": "1.0",
        "interfaceVersion": "1.0",
        "projectId": "leaf-tpl",
        "kind": "control",
        "clocks": [{"clockId": "pwm", "period": 1e-5}],
        "ports": [
            {"portId": "in_sig", "name": "In", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm"}
        ]
    });
    write_json(&dir.join("leaf.ddea"), &leaf);

    let mid = json!({
        "schemaVersion": "1.0",
        "interfaceVersion": "1.0",
        "projectId": "mid-tpl",
        "kind": "control",
        "clocks": [{"clockId": "pwm", "period": 1e-5}],
        "ports": [
            {"portId": "vout", "name": "Vout", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm"},
            {"portId": "fwd", "name": "Fwd", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm", "directInputs": []}
        ],
        "instances": [
            {"instanceId": "l", "targetProjectId": "leaf-tpl", "relativePath": "leaf.ddea", "interfaceVersion": "1.0"}
        ],
        "connections": [
            {"from": {"instanceId": "self", "portId": "fwd"}, "to": {"instanceId": "l", "portId": "in_sig"}}
        ]
    });
    write_json(&dir.join("mid.ddea"), &mid);

    let root = circuit_parent(
        "depth2-root",
        json!([
            {"instanceId": "m", "targetProjectId": "mid-tpl", "relativePath": "mid.ddea", "interfaceVersion": "1.0"}
        ]),
        json!([
            {"from": {"instanceId": "self", "portId": "vout_l"}, "to": {"instanceId": "m", "portId": "vout"}}
        ]),
        None,
    );
    let root_path = dir.join("root.ddec");
    write_json(&root_path, &root);

    let known = compute_known_digests(&root_path, &root).unwrap();
    assert!(known.contains_key("leaf.ddea"));

    // Delete connected port `in_sig` on grandchild `leaf.ddea`
    leaf["ports"] = json!([]);
    write_json(&dir.join("leaf.ddea"), &leaf);

    let diff = diff_project_tree(&known, &root_path, &root);
    assert!(diff.has_changes, "grandchild disk change must be detected");
    assert!(
        diff.breaking,
        "deleting a connected grandchild port must be reported as breaking"
    );
    assert!(
        diff.items
            .iter()
            .any(|item| item.source == "leaf.ddea" && item.code == "reference.port_breaking"),
        "expected breaking item for leaf.ddea, got: {diff:?}"
    );
}
