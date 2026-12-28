//! L1/L2 device model binding, SPICE `.lib`/`.subckt` static parsing,
//! static diff preview, folded parasitic network validation, and Double-Pulse
//! Test (DPT) switching metrics (A4a, V09).

use crate::{Diagnostic, Result, SignalSeries, WaveformDataset, WaveformSample};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParasiticPolicy {
    #[default]
    Keep,
    Open,
    Short,
}

impl ParasiticPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Open => "open",
            Self::Short => "short",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ParasiticSpec {
    pub l_gate_h: Option<f64>,
    pub l_drain_h: Option<f64>,
    pub l_source_h: Option<f64>,
    pub c_gs_f: Option<f64>,
    pub c_gd_f: Option<f64>,
    pub c_ds_f: Option<f64>,
}

impl ParasiticSpec {
    fn merge_with(&self, fallback: Option<&Self>) -> Self {
        let fb = fallback.cloned().unwrap_or_default();
        Self {
            l_gate_h: self.l_gate_h.or(fb.l_gate_h),
            l_drain_h: self.l_drain_h.or(fb.l_drain_h),
            l_source_h: self.l_source_h.or(fb.l_source_h),
            c_gs_f: self.c_gs_f.or(fb.c_gs_f),
            c_gd_f: self.c_gd_f.or(fb.c_gd_f),
            c_ds_f: self.c_ds_f.or(fb.c_ds_f),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct L2ComponentConfig {
    pub subckt: Option<String>,
    pub pin_map: BTreeMap<String, String>,
    pub drive_ref: Option<String>,
    pub rg_on_ohm: Option<f64>,
    pub rg_off_ohm: Option<f64>,
    pub vgs_on_v: Option<f64>,
    pub vgs_off_v: Option<f64>,
    pub temp_c: Option<f64>,
    pub parasitic_policy: Option<ParasiticPolicy>,
    pub parasitics: Option<ParasiticSpec>,
    pub spice_file: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct L2ModelCard {
    pub schema_version: String,
    pub kind: String,
    pub model_id: String,
    pub version: String,
    pub device_type: String,
    pub subckt_name: String,
    pub spice_file: Option<String>,
    pub pins: Vec<String>,
    pub default_drive_ref: Option<String>,
    pub default_rg_on_ohm: Option<f64>,
    pub default_rg_off_ohm: Option<f64>,
    pub default_vgs_on_v: Option<f64>,
    pub default_vgs_off_v: Option<f64>,
    pub default_temp_c: Option<f64>,
    pub parasitics: Option<ParasiticSpec>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelDiagnostic {
    pub severity: String,
    pub code: String,
    pub component_id: String,
    pub pointer: String,
    pub source_location: String,
    pub message: String,
    pub suggestion: String,
}

impl ModelDiagnostic {
    fn error(
        code: impl Into<String>,
        component_id: impl Into<String>,
        pointer: impl Into<String>,
        source_location: impl Into<String>,
        message: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            severity: "error".into(),
            code: code.into(),
            component_id: component_id.into(),
            pointer: pointer.into(),
            source_location: source_location.into(),
            message: message.into(),
            suggestion: suggestion.into(),
        }
    }

    fn warning(
        code: impl Into<String>,
        component_id: impl Into<String>,
        pointer: impl Into<String>,
        source_location: impl Into<String>,
        message: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            severity: "warning".into(),
            code: code.into(),
            component_id: component_id.into(),
            pointer: pointer.into(),
            source_location: source_location.into(),
            message: message.into(),
            suggestion: suggestion.into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelDiffItem {
    pub component_id: String,
    pub component_type: String,
    pub l1_model: Option<String>,
    pub l2_model_id: Option<String>,
    pub subckt_name: Option<String>,
    pub temp_c: f64,
    pub rg_on_ohm: f64,
    pub rg_off_ohm: f64,
    pub vgs_on_v: f64,
    pub vgs_off_v: f64,
    pub drive_ref: String,
    pub parasitic_policy: ParasiticPolicy,
    pub pin_mapping: BTreeMap<String, String>,
    pub folded_nodes: Vec<String>,
    pub status: String,
    pub diagnostics: Vec<ModelDiagnostic>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelDiffReport {
    pub ok: bool,
    pub project_root: Option<PathBuf>,
    pub items: Vec<ModelDiffItem>,
    pub netlist_preview: String,
    pub diagnostics: Vec<ModelDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpiceSubckt {
    pub name: String,
    pub pins: Vec<String>,
    pub body_lines: Vec<String>,
}

pub(crate) fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty()
        || path.bytes().any(|b| b < 32 || b":<>\"|?*".contains(&b))
        || Path::new(path).is_absolute()
    {
        return false;
    }
    path.split(['/', '\\']).all(|part| {
        if part.is_empty() || part.ends_with(['.', ' ']) {
            return false;
        }
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        if matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
        ) {
            return false;
        }
        !stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|s| {
                matches!(s, "¹" | "²" | "³") || (s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
            })
    })
}

pub(crate) fn read_safe_project_file(
    root: &Path,
    rel: &str,
) -> std::result::Result<String, String> {
    if !is_safe_relative_path(rel) {
        return Err(format!("Unsafe relative path '{rel}'"));
    }
    let norm = rel.replace('\\', "/");
    let mut cur = root.to_path_buf();
    for part in norm.split('/') {
        cur.push(part);
        let meta = fs::symlink_metadata(&cur)
            .map_err(|e| format!("Cannot inspect '{}': {e}", cur.display()))?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(format!("Path '{}' crosses a reparse point", cur.display()));
            }
        }
        #[cfg(unix)]
        if meta.is_symlink() {
            return Err(format!("Path '{}' crosses a symlink", cur.display()));
        }
    }
    if !cur.is_file() {
        return Err(format!("Expected regular file at '{}'", cur.display()));
    }
    fs::read_to_string(&cur).map_err(|e| format!("Failed reading '{}': {e}", cur.display()))
}

/// Parse `.SUBCKT <name> <pins...>` blocks from SPICE `.lib` / `.subckt` text.
pub fn parse_spice_subckts(spice_text: &str) -> std::result::Result<Vec<SpiceSubckt>, String> {
    let mut logical_lines: Vec<String> = Vec::new();
    for raw in spice_text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('*') || trimmed.starts_with(';') {
            continue;
        }
        if let Some(cont) = trimmed.strip_prefix('+')
            && let Some(last) = logical_lines.last_mut()
        {
            last.push(' ');
            last.push_str(cont.trim());
            continue;
        }
        logical_lines.push(trimmed.to_owned());
    }

    let mut out = Vec::new();
    let mut current: Option<SpiceSubckt> = None;

    for line in logical_lines {
        let upper = line.to_ascii_uppercase();
        if upper.starts_with(".SUBCKT ") || upper == ".SUBCKT" {
            if current.is_some() {
                return Err("Nested .SUBCKT blocks are not supported".into());
            }
            let tokens: Vec<&str> = line.split_whitespace().collect();
            if tokens.len() < 3 {
                return Err(format!("Malformed .SUBCKT header: '{line}'"));
            }
            let name = tokens[1].to_owned();
            let mut pins = Vec::new();
            for tok in &tokens[2..] {
                if tok.contains('=') || tok.eq_ignore_ascii_case("PARAMS:") {
                    break;
                }
                pins.push((*tok).to_owned());
            }
            if pins.is_empty() {
                return Err(format!("Subcircuit '{name}' declares no pins"));
            }
            current = Some(SpiceSubckt {
                name,
                pins,
                body_lines: Vec::new(),
            });
        } else if upper.starts_with(".ENDS") {
            let Some(finished) = current.take() else {
                return Err(format!(
                    "Unexpected .ENDS without matching .SUBCKT: '{line}'"
                ));
            };
            out.push(finished);
        } else if let Some(sub) = current.as_mut() {
            sub.body_lines.push(line);
        }
    }

    if let Some(unclosed) = current {
        return Err(format!("Unterminated .SUBCKT '{}'", unclosed.name));
    }
    if out.is_empty() {
        return Err("No .SUBCKT definition found in SPICE library".into());
    }
    Ok(out)
}

fn is_switching_or_diode_component(typ: &str) -> bool {
    matches!(typ, "Switch" | "Diode" | "MOSFET" | "Mosfet" | "IGBT")
}

fn is_controlled_switch(typ: &str) -> bool {
    matches!(typ, "Switch" | "MOSFET" | "Mosfet" | "IGBT")
}

fn gate_terminal(comp: &Value) -> &'static str {
    if comp.get("gate").is_some() {
        "gate"
    } else {
        "drive"
    }
}

fn collect_circuit_nets(doc: &Value) -> BTreeSet<String> {
    let mut nets = BTreeSet::new();
    for comp in doc["components"].as_array().into_iter().flatten() {
        for k in ["p", "n", "gate", "drive", "g", "d", "s"] {
            if let Some(v) = comp[k].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                nets.insert(v.to_owned());
            }
        }
    }
    nets
}

fn resolve_pin_mapping(
    comp: &Value,
    comp_id: &str,
    comp_type: &str,
    pointer: &str,
    subckt_pins: &[String],
    cfg: &L2ComponentConfig,
    diags: &mut Vec<ModelDiagnostic>,
) -> BTreeMap<String, String> {
    let is_switch = is_controlled_switch(comp_type);
    let expected_terminals: Vec<(&str, &str)> = if is_switch {
        let mut t = vec![
            ("p", comp["p"].as_str().unwrap_or_default().trim()),
            (
                gate_terminal(comp),
                comp[gate_terminal(comp)]
                    .as_str()
                    .unwrap_or_default()
                    .trim(),
            ),
            ("n", comp["n"].as_str().unwrap_or_default().trim()),
        ];
        if let Some(k) = comp["kelvin"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            t.push(("kelvin", k));
        }
        t
    } else {
        vec![
            ("p", comp["p"].as_str().unwrap_or_default().trim()),
            ("n", comp["n"].as_str().unwrap_or_default().trim()),
        ]
    };

    let mut mapping = BTreeMap::new();
    if cfg.pin_map.is_empty() {
        if subckt_pins.len() != expected_terminals.len() {
            diags.push(ModelDiagnostic::error(
                "model.pin_mismatch",
                comp_id,
                format!("{pointer}/l2Config/pinMap"),
                comp_id,
                format!(
                    "Pin count mismatch for {comp_type} '{comp_id}': schematic has {} terminal(s) but subcircuit declares {} pin(s) ({})",
                    expected_terminals.len(),
                    subckt_pins.len(),
                    subckt_pins.join(", ")
                ),
                "Provide l2Config.pinMap mapping schematic terminals (p, n, drive) to subcircuit pins",
            ));
            return mapping;
        }
        // Standard convention check: for 3-pin switch expect D/G/S or positional match;
        // for 2-pin diode expect A/K or positional match.
        let sub_upper: Vec<String> = subckt_pins.iter().map(|s| s.to_ascii_uppercase()).collect();
        if is_switch {
            let (p_pin, n_pin) = if comp_type == "IGBT" {
                ("C", "E")
            } else {
                ("D", "S")
            };
            if [p_pin, "G", n_pin]
                .iter()
                .all(|pin| sub_upper.iter().any(|p| p == pin))
            {
                let find_pin = |name: &str| {
                    subckt_pins
                        .iter()
                        .find(|p| p.eq_ignore_ascii_case(name))
                        .cloned()
                        .unwrap()
                };
                mapping.insert("p".into(), find_pin(p_pin));
                mapping.insert(gate_terminal(comp).into(), find_pin("G"));
                mapping.insert("n".into(), find_pin(n_pin));
            } else {
                for ((term, _), pin) in expected_terminals.iter().zip(subckt_pins.iter()) {
                    mapping.insert((*term).into(), pin.clone());
                }
            }
        } else {
            let has_ak = sub_upper.iter().any(|p| p == "A") && sub_upper.iter().any(|p| p == "K");
            if has_ak {
                let find_pin = |name: &str| {
                    subckt_pins
                        .iter()
                        .find(|p| p.eq_ignore_ascii_case(name))
                        .cloned()
                        .unwrap()
                };
                mapping.insert("p".into(), find_pin("A"));
                mapping.insert("n".into(), find_pin("K"));
            } else {
                for ((term, _), pin) in expected_terminals.iter().zip(subckt_pins.iter()) {
                    mapping.insert((*term).into(), pin.clone());
                }
            }
        }
        return mapping;
    }

    let valid_terms: BTreeSet<&str> = expected_terminals.iter().map(|(k, _)| *k).collect();
    let valid_sub_pins: BTreeSet<String> =
        subckt_pins.iter().map(|s| s.to_ascii_uppercase()).collect();
    let mut used_sub_pins = BTreeSet::new();

    for (term, target_pin) in &cfg.pin_map {
        let t_norm = term.trim();
        let p_norm = target_pin.trim();
        if !valid_terms.contains(t_norm) {
            diags.push(ModelDiagnostic::error(
                "model.pin_mismatch",
                comp_id,
                format!("{pointer}/l2Config/pinMap/{t_norm}"),
                comp_id,
                format!("Unknown schematic terminal '{t_norm}' in pinMap for '{comp_id}'"),
                format!("Use schematic terminal names: {:?}", valid_terms),
            ));
            continue;
        }
        let p_upper = p_norm.to_ascii_uppercase();
        if !valid_sub_pins.contains(&p_upper) {
            diags.push(ModelDiagnostic::error(
                "model.pin_mismatch",
                comp_id,
                format!("{pointer}/l2Config/pinMap/{t_norm}"),
                comp_id,
                format!(
                    "Subcircuit pin '{p_norm}' does not exist in subcircuit pins [{}]",
                    subckt_pins.join(", ")
                ),
                "Map to a pin declared on the .SUBCKT header",
            ));
            continue;
        }
        if !used_sub_pins.insert(p_upper) {
            diags.push(ModelDiagnostic::error(
                "model.pin_mismatch",
                comp_id,
                format!("{pointer}/l2Config/pinMap/{t_norm}"),
                comp_id,
                format!("Duplicate mapping onto subcircuit pin '{p_norm}'"),
                "Each subcircuit pin must map from a distinct terminal",
            ));
            continue;
        }
        mapping.insert(t_norm.to_owned(), p_norm.to_owned());
    }

    if used_sub_pins.len() != subckt_pins.len() {
        let missing: Vec<&str> = subckt_pins
            .iter()
            .filter(|p| !used_sub_pins.contains(&p.to_ascii_uppercase()))
            .map(String::as_str)
            .collect();
        diags.push(ModelDiagnostic::error(
            "model.pin_mismatch",
            comp_id,
            format!("{pointer}/l2Config/pinMap"),
            comp_id,
            format!("Unmapped subcircuit pin(s): [{}]", missing.join(", ")),
            "Map every subcircuit pin in l2Config.pinMap",
        ));
    }
    for (term, _) in &expected_terminals {
        if !mapping.contains_key(*term) {
            diags.push(ModelDiagnostic::error(
                "model.pin_mismatch",
                comp_id,
                format!("{pointer}/l2Config/pinMap"),
                comp_id,
                format!("Schematic terminal '{term}' is not mapped to any subcircuit pin"),
                "Include all schematic terminals in l2Config.pinMap",
            ));
        }
    }

    mapping
}

fn check_driver_binding(
    comp: &Value,
    pointer: &str,
    drive_ref: &str,
    pin_mapping: &BTreeMap<String, String>,
    circuit_nets: &BTreeSet<String>,
    diags: &mut Vec<ModelDiagnostic>,
) {
    let comp_id = comp["id"].as_str().unwrap_or("<unnamed>");
    let comp_type = comp["type"].as_str().unwrap_or_default();
    if !is_controlled_switch(comp_type) {
        return;
    }
    let terminal = gate_terminal(comp);
    let drive_node = comp[terminal].as_str().unwrap_or_default().trim();
    if drive_node.is_empty() {
        diags.push(ModelDiagnostic::error(
            "model.missing_driver",
            comp_id,
            format!("{pointer}/{terminal}"),
            comp_id,
            format!("器件 {comp_id} 已配置 L2 模型，栅极 G 尚未连接。"),
            "请将栅极 G 接到有效的驱动节点。",
        ));
    }
    let source_net = comp["n"].as_str().unwrap_or_default().trim();
    let dref = drive_ref.trim();
    if dref.is_empty()
        || dref.eq_ignore_ascii_case("none")
        || dref.eq_ignore_ascii_case("missing")
        || dref.eq_ignore_ascii_case("floating")
    {
        diags.push(ModelDiagnostic::error(
            "model.missing_driver",
            comp_id,
            format!("{pointer}/l2Config/driveRef"),
            comp_id,
            format!(
                "Switching device '{comp_id}' lacks a valid gate drive return reference (driveRef)"
            ),
            "Bind driveRef to the source/Kelvin return pin ('S') or the device source net",
        ));
        return;
    }
    let reference = if comp_type == "IGBT" { "E" } else { "S" };
    let mapped_source_pin = pin_mapping
        .get("n")
        .map(String::as_str)
        .unwrap_or(reference);
    let mapped_kelvin_pin = pin_mapping.get("kelvin").map(String::as_str);
    let matches_pin = dref.eq_ignore_ascii_case(reference)
        || dref.eq_ignore_ascii_case("n")
        || dref.eq_ignore_ascii_case(mapped_source_pin)
        || mapped_kelvin_pin.is_some_and(|k| dref.eq_ignore_ascii_case(k));
    let matches_source_net = !source_net.is_empty() && dref == source_net;

    if !matches_pin && !matches_source_net {
        let reason = if circuit_nets.contains(dref) {
            format!("driveRef '{dref}' is disconnected from '{comp_id}' source net '{source_net}'")
        } else {
            format!(
                "driveRef '{dref}' does not match source net '{source_net}' or source pin '{mapped_source_pin}'"
            )
        };
        diags.push(ModelDiagnostic::error(
            "model.missing_driver",
            comp_id,
            format!("{pointer}/l2Config/driveRef"),
            comp_id,
            reason,
            format!("Set driveRef to '{mapped_source_pin}' or '{source_net}'"),
        ));
    }
}

fn check_folded_network(
    comp: &Value,
    comp_id: &str,
    comp_type: &str,
    pointer: &str,
    policy: ParasiticPolicy,
    parasitics: &ParasiticSpec,
    diags: &mut Vec<ModelDiagnostic>,
) -> Vec<String> {
    let p_net = comp["p"].as_str().unwrap_or_default().trim();
    let n_net = comp["n"].as_str().unwrap_or_default().trim();
    let g_net = comp[gate_terminal(comp)]
        .as_str()
        .unwrap_or_default()
        .trim();

    let mut folded_nodes = Vec::new();
    if !p_net.is_empty() && !n_net.is_empty() && p_net == n_net {
        diags.push(ModelDiagnostic::error(
            "model.folded_network_conflict",
            comp_id,
            pointer,
            comp_id,
            format!("Device '{comp_id}' terminals 'p' and 'n' are both connected to net '{p_net}'"),
            "Separate anode/drain and cathode/source nets",
        ));
    }

    match policy {
        ParasiticPolicy::Keep => {
            if parasitics.l_drain_h.is_some_and(|v| v > 0.0) {
                folded_nodes.push(format!("{comp_id}_d_int"));
            }
            if parasitics.l_source_h.is_some_and(|v| v > 0.0) {
                folded_nodes.push(format!("{comp_id}_s_int"));
            }
            if is_controlled_switch(comp_type) && parasitics.l_gate_h.is_some_and(|v| v > 0.0) {
                folded_nodes.push(format!("{comp_id}_g_int"));
            }
        }
        ParasiticPolicy::Open => {
            let mut opened_series = Vec::new();
            if parasitics.l_drain_h.is_some_and(|v| v > 0.0) {
                opened_series.push("lDrainH");
            }
            if parasitics.l_source_h.is_some_and(|v| v > 0.0) {
                opened_series.push("lSourceH");
            }
            if is_controlled_switch(comp_type) && parasitics.l_gate_h.is_some_and(|v| v > 0.0) {
                opened_series.push("lGateH");
            }
            if !opened_series.is_empty() {
                diags.push(ModelDiagnostic::error(
                    "model.folded_network_conflict",
                    comp_id,
                    format!("{pointer}/l2Config/parasiticPolicy"),
                    comp_id,
                    format!(
                        "Parasitic policy 'open' disconnects series terminal element(s) [{}] on '{comp_id}', leaving required terminal floating",
                        opened_series.join(", ")
                    ),
                    "Use parasiticPolicy='keep' or 'short' for series lead inductances",
                ));
            }
        }
        ParasiticPolicy::Short => {
            let mut shorted_shunts = Vec::new();
            if parasitics.c_ds_f.is_some_and(|v| v > 0.0) {
                shorted_shunts.push(format!("cDsF ({p_net} <-> {n_net})"));
            }
            if is_controlled_switch(comp_type) {
                if parasitics.c_gd_f.is_some_and(|v| v > 0.0) {
                    shorted_shunts.push(format!("cGdF ({g_net} <-> {p_net})"));
                }
                if parasitics.c_gs_f.is_some_and(|v| v > 0.0) {
                    shorted_shunts.push(format!("cGsF ({g_net} <-> {n_net})"));
                }
            }
            if !shorted_shunts.is_empty() {
                diags.push(ModelDiagnostic::error(
                    "model.folded_network_conflict",
                    comp_id,
                    format!("{pointer}/l2Config/parasiticPolicy"),
                    comp_id,
                    format!(
                        "Parasitic policy 'short' shorts distinct circuit nets across shunt element(s) [{}] on '{comp_id}'",
                        shorted_shunts.join(", ")
                    ),
                    "Use parasiticPolicy='keep' or 'open' when inter-terminal shunt capacitances are present",
                ));
            }
            folded_nodes.push(format!("{p_net}(folded)"));
            folded_nodes.push(format!("{n_net}(folded)"));
        }
    }

    folded_nodes
}

/// Statically preview L1 vs L2 device model bindings, SPICE `.subckt` pin mappings,
/// gate drive references, and folded parasitic network conflicts without executing any
/// external code or solver.
pub fn preview_model_diff(project_dir: Option<&Path>, doc: &Value) -> ModelDiffReport {
    let mut report = ModelDiffReport {
        ok: true,
        project_root: project_dir.map(Path::to_path_buf),
        items: Vec::new(),
        netlist_preview: String::new(),
        diagnostics: Vec::new(),
    };

    let Some(comps) = doc["components"].as_array() else {
        return report;
    };
    let circuit_nets = collect_circuit_nets(doc);
    let mut netlist_lines = vec![format!(
        "* DDEA L2 Static Netlist Preview ({})",
        doc["projectId"].as_str().unwrap_or("unnamed")
    )];
    let mut included_libs = BTreeSet::new();

    for (idx, comp) in comps.iter().enumerate() {
        let comp_type = comp["type"].as_str().unwrap_or_default();
        if !is_switching_or_diode_component(comp_type) {
            continue;
        }
        let comp_id = comp["id"].as_str().unwrap_or("<unnamed>");
        let pointer = format!("/components/{idx}");
        let l1_model = comp["model"].as_str().map(str::to_owned);
        let l2_model_ref = comp["l2Model"].as_str().map(str::to_owned);
        let l2_cfg_val = comp.get("l2Config");

        if l2_model_ref.is_none() && l2_cfg_val.is_none() {
            continue;
        }

        let cfg: L2ComponentConfig = match l2_cfg_val {
            Some(v) => match serde_json::from_value(v.clone()) {
                Ok(c) => c,
                Err(e) => {
                    let diag = ModelDiagnostic::error(
                        "model.unreadable",
                        comp_id,
                        format!("{pointer}/l2Config"),
                        comp_id,
                        format!("Invalid l2Config on '{comp_id}': {e}"),
                        "Fix l2Config schema fields",
                    );
                    report.diagnostics.push(diag.clone());
                    report.items.push(ModelDiffItem {
                        component_id: comp_id.to_owned(),
                        component_type: comp_type.to_owned(),
                        l1_model,
                        l2_model_id: l2_model_ref,
                        status: "error".into(),
                        diagnostics: vec![diag],
                        ..Default::default()
                    });
                    continue;
                }
            },
            None => L2ComponentConfig::default(),
        };

        let mut item_diags = Vec::new();
        let mut card: Option<L2ModelCard> = None;
        let mut subckt: Option<SpiceSubckt> = None;
        let mut spice_rel: Option<String> = cfg.spice_file.clone();

        if let Some(ref rel) = l2_model_ref {
            let Some(root) = project_dir else {
                item_diags.push(ModelDiagnostic::error(
                    "model.unreadable",
                    comp_id,
                    format!("{pointer}/l2Model"),
                    rel.clone(),
                    format!("Cannot resolve L2 model '{rel}' without a project directory"),
                    "Save or open the project from disk before previewing external L2 model cards",
                ));
                report.diagnostics.extend(item_diags.clone());
                report.items.push(ModelDiffItem {
                    component_id: comp_id.to_owned(),
                    component_type: comp_type.to_owned(),
                    l1_model,
                    l2_model_id: Some(rel.clone()),
                    status: "error".into(),
                    diagnostics: item_diags,
                    ..Default::default()
                });
                continue;
            };
            match read_safe_project_file(root, rel) {
                Ok(text) => {
                    let lower = rel.to_ascii_lowercase();
                    if lower.ends_with(".json") {
                        match ddea_project::parse_json(text.as_bytes())
                            .ok()
                            .and_then(|v| serde_json::from_value::<L2ModelCard>(v).ok())
                        {
                            Some(parsed_card) if parsed_card.kind == "device-model-l2" => {
                                if spice_rel.is_none() {
                                    spice_rel = parsed_card.spice_file.clone();
                                }
                                card = Some(parsed_card);
                            }
                            _ => {
                                item_diags.push(ModelDiagnostic::error(
                                    "model.unreadable",
                                    comp_id,
                                    format!("{pointer}/l2Model"),
                                    rel.clone(),
                                    format!("L2 model card '{rel}' is malformed or missing kind='device-model-l2'"),
                                    "Ensure the JSON model card has schemaVersion='1.0' and kind='device-model-l2'",
                                ));
                            }
                        }
                    } else {
                        // Direct .lib / .subckt reference
                        spice_rel = Some(rel.clone());
                    }
                }
                Err(msg) => {
                    item_diags.push(ModelDiagnostic::error(
                        "model.unreadable",
                        comp_id,
                        format!("{pointer}/l2Model"),
                        rel.clone(),
                        msg,
                        "Ensure the L2 model file exists inside the project directory",
                    ));
                }
            }
        }

        let target_subckt_name = cfg
            .subckt
            .clone()
            .or_else(|| card.as_ref().map(|c| c.subckt_name.clone()))
            .filter(|s| !s.trim().is_empty());

        if let Some(ref srel) = spice_rel {
            if let Some(root) = project_dir {
                match read_safe_project_file(root, srel) {
                    Ok(spice_text) => match parse_spice_subckts(&spice_text) {
                        Ok(subckts) => {
                            if let Some(ref wanted) = target_subckt_name {
                                if let Some(found) = subckts
                                    .into_iter()
                                    .find(|s| s.name.eq_ignore_ascii_case(wanted))
                                {
                                    subckt = Some(found);
                                } else {
                                    item_diags.push(ModelDiagnostic::error(
                                        "model.unreadable",
                                        comp_id,
                                        format!("{pointer}/l2Config/subckt"),
                                        srel.clone(),
                                        format!("SPICE library '{srel}' does not contain .SUBCKT {wanted}"),
                                        "Check subcktName against the .SUBCKT header in the SPICE library",
                                    ));
                                }
                            } else {
                                subckt = subckts.into_iter().next();
                            }
                            if included_libs.insert(srel.clone()) {
                                netlist_lines.push(format!(".INCLUDE \"{srel}\""));
                            }
                        }
                        Err(e) => {
                            item_diags.push(ModelDiagnostic::error(
                                "model.unreadable",
                                comp_id,
                                format!("{pointer}/l2Model"),
                                srel.clone(),
                                format!("Failed parsing SPICE library '{srel}': {e}"),
                                "Provide a valid SPICE .SUBCKT definition",
                            ));
                        }
                    },
                    Err(msg) => {
                        item_diags.push(ModelDiagnostic::error(
                            "model.unreadable",
                            comp_id,
                            format!("{pointer}/l2Model"),
                            srel.clone(),
                            msg,
                            "Verify the referenced SPICE .lib path exists inside the project",
                        ));
                    }
                }
            } else {
                item_diags.push(ModelDiagnostic::error(
                    "model.unreadable",
                    comp_id,
                    format!("{pointer}/l2Model"),
                    srel.clone(),
                    format!("Cannot read SPICE library '{srel}' without a project directory"),
                    "Open the project from disk",
                ));
            }
        }

        let resolved_subckt_name = subckt
            .as_ref()
            .map(|s| s.name.clone())
            .or(target_subckt_name)
            .unwrap_or_else(|| {
                if is_controlled_switch(comp_type) {
                    "IDEAL_SW_L2".into()
                } else {
                    "IDEAL_DIODE_L2".into()
                }
            });

        let subckt_pins: Vec<String> = if let Some(ref s) = subckt {
            s.pins.clone()
        } else if let Some(ref c) = card
            && !c.pins.is_empty()
        {
            c.pins.clone()
        } else if comp_type == "IGBT" {
            vec!["C".into(), "G".into(), "E".into()]
        } else if is_controlled_switch(comp_type) {
            vec!["D".into(), "G".into(), "S".into()]
        } else {
            vec!["A".into(), "K".into()]
        };

        let pin_mapping = resolve_pin_mapping(
            comp,
            comp_id,
            comp_type,
            &pointer,
            &subckt_pins,
            &cfg,
            &mut item_diags,
        );

        let temp_c = cfg
            .temp_c
            .or_else(|| card.as_ref().and_then(|c| c.default_temp_c))
            .unwrap_or(25.0);
        let rg_on_ohm = cfg
            .rg_on_ohm
            .or_else(|| card.as_ref().and_then(|c| c.default_rg_on_ohm))
            .unwrap_or(4.7);
        let rg_off_ohm = cfg
            .rg_off_ohm
            .or_else(|| card.as_ref().and_then(|c| c.default_rg_off_ohm))
            .unwrap_or(2.2);
        let vgs_on_v = cfg
            .vgs_on_v
            .or_else(|| card.as_ref().and_then(|c| c.default_vgs_on_v))
            .unwrap_or(18.0);
        let vgs_off_v = cfg
            .vgs_off_v
            .or_else(|| card.as_ref().and_then(|c| c.default_vgs_off_v))
            .unwrap_or(-4.0);
        let drive_ref = cfg
            .drive_ref
            .clone()
            .or_else(|| card.as_ref().and_then(|c| c.default_drive_ref.clone()))
            .unwrap_or_else(|| {
                if comp_type == "IGBT" {
                    "E".into()
                } else if is_controlled_switch(comp_type) {
                    "S".into()
                } else {
                    String::new()
                }
            });
        let policy = cfg.parasitic_policy.unwrap_or(ParasiticPolicy::Keep);
        let parasitics = cfg
            .parasitics
            .as_ref()
            .unwrap_or(&ParasiticSpec::default())
            .merge_with(card.as_ref().and_then(|c| c.parasitics.as_ref()));

        check_driver_binding(
            comp,
            &pointer,
            &drive_ref,
            &pin_mapping,
            &circuit_nets,
            &mut item_diags,
        );

        let folded_nodes = check_folded_network(
            comp,
            comp_id,
            comp_type,
            &pointer,
            policy,
            &parasitics,
            &mut item_diags,
        );

        if rg_on_ohm < 0.0 || rg_off_ohm < 0.0 || !temp_c.is_finite() {
            item_diags.push(ModelDiagnostic::warning(
                "model.invalid_param",
                comp_id,
                format!("{pointer}/l2Config"),
                comp_id,
                "Negative gate resistance or non-finite temperature",
                "Use non-negative Rg values and finite tempC",
            ));
        }

        let has_error = item_diags.iter().any(|d| d.severity == "error");
        let has_warning = item_diags.iter().any(|d| d.severity == "warning");
        let status = if has_error {
            "error"
        } else if has_warning {
            "warning"
        } else {
            "ok"
        };

        let p_net = comp["p"].as_str().unwrap_or("?");
        let n_net = comp["n"].as_str().unwrap_or("?");
        let g_net = comp[gate_terminal(comp)].as_str().unwrap_or("?");
        let node_list: Vec<String> = subckt_pins
            .iter()
            .map(|sub_pin| {
                pin_mapping
                    .iter()
                    .find(|(_, v)| v.eq_ignore_ascii_case(sub_pin))
                    .map(|(term, _)| match term.as_str() {
                        "p" => p_net.to_owned(),
                        "n" => n_net.to_owned(),
                        "drive" | "gate" => g_net.to_owned(),
                        other => format!("{comp_id}_{other}"),
                    })
                    .unwrap_or_else(|| format!("UNMAPPED_{sub_pin}"))
            })
            .collect();
        netlist_lines.push(format!(
            "X_{comp_id} {} {resolved_subckt_name} PARAMS: TEMP={temp_c} RG_ON={rg_on_ohm} RG_OFF={rg_off_ohm} VGS_ON={vgs_on_v} VGS_OFF={vgs_off_v} POLICY={}",
            node_list.join(" "),
            policy.as_str()
        ));

        report.diagnostics.extend(item_diags.clone());
        report.items.push(ModelDiffItem {
            component_id: comp_id.to_owned(),
            component_type: comp_type.to_owned(),
            l1_model,
            l2_model_id: card.as_ref().map(|c| c.model_id.clone()).or(l2_model_ref),
            subckt_name: Some(resolved_subckt_name),
            temp_c,
            rg_on_ohm,
            rg_off_ohm,
            vgs_on_v,
            vgs_off_v,
            drive_ref,
            parasitic_policy: policy,
            pin_mapping,
            folded_nodes,
            status: status.into(),
            diagnostics: item_diags,
        });
    }

    report.ok = !report.diagnostics.iter().any(|d| d.severity == "error");
    report.netlist_preview = netlist_lines.join("\n");
    report
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoublePulseEvalConfig {
    pub vds_signal_id: String,
    pub id_signal_id: String,
    pub vgs_signal_id: String,
    pub temp_c: f64,
    pub rg_on_ohm: f64,
    pub rg_off_ohm: f64,
    pub vgs_on_v: f64,
    pub vgs_off_v: f64,
    pub parasitic_policy: ParasiticPolicy,
    pub model_source: String,
}

impl Default for DoublePulseEvalConfig {
    fn default() -> Self {
        Self {
            vds_signal_id: "vds".into(),
            id_signal_id: "id".into(),
            vgs_signal_id: "vgs".into(),
            temp_c: 25.0,
            rg_on_ohm: 4.7,
            rg_off_ohm: 2.2,
            vgs_on_v: 18.0,
            vgs_off_v: -4.0,
            parasitic_policy: ParasiticPolicy::Keep,
            model_source: "l2_spicemodel".into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoublePulseMetrics {
    pub vds_peak_v: f64,
    pub dv_dt_v_per_ns: f64,
    pub di_dt_a_per_ns: f64,
    pub e_on_j: f64,
    pub e_off_j: f64,
    pub temp_c: f64,
    pub rg_on_ohm: f64,
    pub rg_off_ohm: f64,
    pub vgs_on_v: f64,
    pub vgs_off_v: f64,
    pub t_on_window: [f64; 2],
    pub t_off_window: [f64; 2],
    pub parasitic_policy: ParasiticPolicy,
    pub model_source: String,
}

fn max_abs_derivative(samples: &[WaveformSample]) -> f64 {
    let mut best = 0.0_f64;
    for pair in samples.windows(2) {
        let dt = pair[1].time - pair[0].time;
        if dt > 1e-13 {
            let slope = (pair[1].value - pair[0].value).abs() / dt;
            if slope.is_finite() {
                best = best.max(slope);
            }
        }
    }
    best
}

fn sample_at(samples: &[WaveformSample], t: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    if t <= samples[0].time {
        return samples[0].value;
    }
    let last = samples.len() - 1;
    if t >= samples[last].time {
        return samples[last].value;
    }
    let idx = samples.partition_point(|s| s.time < t);
    if idx == 0 {
        return samples[0].value;
    }
    let a = samples[idx - 1];
    let b = samples[idx];
    if (b.time - a.time).abs() <= 1e-15 {
        return b.value;
    }
    a.value + (t - a.time) / (b.time - a.time) * (b.value - a.value)
}

fn integrate_switching_energy(
    vds: &[WaveformSample],
    id: &[WaveformSample],
    a: f64,
    b: f64,
) -> f64 {
    if !(a.is_finite() && b.is_finite() && b > a) || vds.len() < 2 || id.len() < 2 {
        return 0.0;
    }
    let mut times = Vec::new();
    times.push(a);
    for s in vds {
        if s.time > a && s.time < b {
            times.push(s.time);
        }
    }
    for s in id {
        if s.time > a && s.time < b {
            times.push(s.time);
        }
    }
    times.push(b);
    times.sort_by(f64::total_cmp);
    times.dedup_by(|x, y| (*x - *y).abs() <= 1e-15);

    let mut energy = 0.0_f64;
    for w in times.windows(2) {
        let (t0, t1) = (w[0], w[1]);
        let dt = t1 - t0;
        if dt <= 0.0 {
            continue;
        }
        let v0 = sample_at(vds, t0);
        let v1 = sample_at(vds, t1);
        let i0 = sample_at(id, t0);
        let i1 = sample_at(id, t1);
        let dv = v1 - v0;
        let di = i1 - i0;
        // Exact integral of piecewise-linear Vds(t) * Id(t), clamped non-negative for loss accounting.
        let p_avg = v0 * i0 + 0.5 * (v0 * di + i0 * dv) + (1.0 / 3.0) * dv * di;
        energy += dt * p_avg.max(0.0);
    }
    energy
}

fn detect_transition_windows(
    vds: &SignalSeries,
    id: &SignalSeries,
    vgs: Option<&SignalSeries>,
) -> ([f64; 2], [f64; 2]) {
    let t_min = vds.samples.first().map_or(0.0, |s| s.time);
    let t_max = vds.samples.last().map_or(0.0, |s| s.time);
    let span = (t_max - t_min).max(1e-9);
    let v_max = vds.samples.iter().map(|s| s.value).fold(0.0_f64, f64::max);
    let i_max = id.samples.iter().map(|s| s.value).fold(0.0_f64, f64::max);

    let mut on_windows: Vec<([f64; 2], f64)> = Vec::new();
    let mut off_windows: Vec<([f64; 2], f64)> = Vec::new();

    if let Some(gate) = vgs
        && gate.samples.len() >= 2
    {
        let g_min = gate
            .samples
            .iter()
            .map(|s| s.value)
            .fold(f64::INFINITY, f64::min);
        let g_max = gate
            .samples
            .iter()
            .map(|s| s.value)
            .fold(f64::NEG_INFINITY, f64::max);
        let mid = 0.5 * (g_min + g_max);
        if g_max > g_min {
            let mut rising_edges = Vec::new();
            let mut falling_edges = Vec::new();
            for pair in gate.samples.windows(2) {
                if pair[0].value <= mid && pair[1].value > mid {
                    rising_edges.push(0.5 * (pair[0].time + pair[1].time));
                } else if pair[0].value >= mid && pair[1].value < mid {
                    falling_edges.push(0.5 * (pair[0].time + pair[1].time));
                }
            }
            let half_win = (span * 0.08).clamp(50e-9, 500e-9);
            for t in rising_edges {
                let a = (t - 0.25 * half_win).max(t_min);
                let b = (t + 1.75 * half_win).min(t_max);
                let e = integrate_switching_energy(&vds.samples, &id.samples, a, b);
                on_windows.push(([a, b], e));
            }
            for t in falling_edges {
                let a = (t - 0.25 * half_win).max(t_min);
                let b = (t + 1.75 * half_win).min(t_max);
                let e = integrate_switching_energy(&vds.samples, &id.samples, a, b);
                off_windows.push(([a, b], e));
            }
        }
    }

    // Fallback or refinement using power pulses p(t) = vds(t)*id(t) when gate edges are absent
    if on_windows.is_empty() || off_windows.is_empty() {
        let p_thresh = (0.05 * v_max * i_max).max(1e-3);
        let mut active_regions: Vec<(f64, f64)> = Vec::new();
        let mut cur_start: Option<f64> = None;
        for s in &vds.samples {
            let i_val = sample_at(&id.samples, s.time);
            let p = s.value * i_val;
            if p > p_thresh {
                cur_start.get_or_insert(s.time);
            } else if let Some(start) = cur_start.take() {
                active_regions.push((start, s.time));
            }
        }
        if let Some(start) = cur_start {
            active_regions.push((start, t_max));
        }

        for (a, b) in active_regions {
            let v_start = sample_at(&vds.samples, a);
            let v_end = sample_at(&vds.samples, b);
            let e = integrate_switching_energy(&vds.samples, &id.samples, a, b);
            if v_end < v_start && on_windows.is_empty() {
                on_windows.push(([a, b], e));
            } else if v_end >= v_start && off_windows.is_empty() {
                off_windows.push(([a, b], e));
            }
        }
    }

    // Pick the dominant load-current turn-on (e.g. pulse 2 in DPT) and turn-off
    let t_on = on_windows
        .into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(w, _)| w)
        .unwrap_or([t_min, t_min + 0.1 * span]);
    let t_off = off_windows
        .into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(w, _)| w)
        .unwrap_or([(t_max - 0.1 * span).max(t_min), t_max]);

    (t_on, t_off)
}

/// Compute Double-Pulse Test (DPT) switching metrics (`Vds` peak, `dv/dt`, `di/dt`,
/// `Eon`, `Eoff`) from a switching waveform dataset.
pub fn compute_double_pulse_metrics(
    ds: &WaveformDataset,
    cfg: &DoublePulseEvalConfig,
) -> Result<DoublePulseMetrics> {
    let vds = ds.find_signal(&cfg.vds_signal_id).ok_or_else(|| {
        Diagnostic::new(
            "dpt.missing_signal",
            format!(
                "Missing drain-source voltage signal '{}'",
                cfg.vds_signal_id
            ),
        )
        .signal(&cfg.vds_signal_id)
    })?;
    let id = ds.find_signal(&cfg.id_signal_id).ok_or_else(|| {
        Diagnostic::new(
            "dpt.missing_signal",
            format!("Missing drain current signal '{}'", cfg.id_signal_id),
        )
        .signal(&cfg.id_signal_id)
    })?;
    if vds.samples.len() < 2 || id.samples.len() < 2 {
        return Err(Diagnostic::new(
            "dpt.insufficient_samples",
            "Expected at least 2 samples for DPT switching analysis",
        ));
    }
    let vgs = ds.find_signal(&cfg.vgs_signal_id);
    let vds_peak_v = vds
        .samples
        .iter()
        .map(|s| s.value)
        .fold(f64::NEG_INFINITY, f64::max);
    let dv_dt_v_per_ns = max_abs_derivative(&vds.samples) * 1e-9;
    let di_dt_a_per_ns = max_abs_derivative(&id.samples) * 1e-9;

    let (t_on_window, t_off_window) = detect_transition_windows(vds, id, vgs);
    let e_on_j =
        integrate_switching_energy(&vds.samples, &id.samples, t_on_window[0], t_on_window[1]);
    let e_off_j =
        integrate_switching_energy(&vds.samples, &id.samples, t_off_window[0], t_off_window[1]);

    Ok(DoublePulseMetrics {
        vds_peak_v,
        dv_dt_v_per_ns,
        di_dt_a_per_ns,
        e_on_j,
        e_off_j,
        temp_c: cfg.temp_c,
        rg_on_ohm: cfg.rg_on_ohm,
        rg_off_ohm: cfg.rg_off_ohm,
        vgs_on_v: cfg.vgs_on_v,
        vgs_off_v: cfg.vgs_off_v,
        t_on_window,
        t_off_window,
        parasitic_policy: cfg.parasitic_policy,
        model_source: cfg.model_source.clone(),
    })
}
