//! Hierarchical composite project tree resolution, overrides, diffing,
//! probe trees, power-interface checks, and dual-entry normalization (P3-aligned).
use crate::{Diagnostic, Diagnostics, Project, Snapshot, canonical_json, parse_json, sha256};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, hash_map::Entry},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

pub const MAX_DEPTH: usize = 64;
pub const MAX_INSTANCES: usize = 10_000;
pub const MAX_CONNECTIONS: usize = 100_000;

const UNITS: &[&str] = &[
    "1", "m", "kg", "s", "A", "K", "mol", "cd", "rad", "sr", "Hz", "N", "Pa", "J", "W", "C", "V",
    "F", "ohm", "S", "Wb", "T", "H", "°C", "lm", "lx", "Bq", "Gy", "Sv", "kat", "rad/s", "m/s",
    "N*m",
];

pub fn normalize_unit(unit: &str) -> &str {
    match unit {
        "Ω" | "Ohm" => "ohm",
        unit => unit,
    }
}

pub use crate::Effective;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    pub slot: usize,
    #[serde(rename = "probeId")]
    pub id: String,
    pub key: String,
    pub name: String,
    pub unit: String,
    pub dtype: String,
    pub policy: String,
    pub side: String,
    pub instance_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeTreeNode {
    pub node_id: String,
    pub instance_path: String,
    pub project_id: String,
    pub kind: String,
    pub probes: Vec<Probe>,
    pub children: Vec<ProbeTreeNode>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Endpoint {
    pub instance: usize,
    pub port: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Connection {
    pub owner: usize,
    pub from: Endpoint,
    pub to: Endpoint,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClockPlan {
    pub clock_id: String,
    pub period: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Instance {
    pub slot: usize,
    pub path: String,
    pub source: String,
    pub project_id: String,
    pub kind: String,
    pub effective: Effective,
    pub ports: Vec<String>,
    pub probes: Vec<Probe>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstancePlan {
    pub instances: Vec<Instance>,
    pub connections: Vec<Connection>,
    pub clocks: Vec<ClockPlan>,
    pub probe_tree: ProbeTreeNode,
    pub content_digest: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceState<S = Vec<f64>> {
    pub parameters: BTreeMap<String, f64>,
    pub probes: Vec<Option<f64>>,
    pub state: S,
}

impl InstancePlan {
    pub fn new_run(&self) -> Vec<InstanceState> {
        self.new_run_with(|_| Vec::new())
    }

    pub fn new_run_with<S>(&self, mut init: impl FnMut(&Instance) -> S) -> Vec<InstanceState<S>> {
        self.instances
            .iter()
            .map(|instance| InstanceState {
                parameters: instance.effective.parameters.clone(),
                probes: vec![None; instance.probes.len()],
                state: init(instance),
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedTree {
    pub root_path: PathBuf,
    pub entry_path: PathBuf,
    pub redirected_from_entry: bool,
    pub inspect_only: bool,
    pub templates: BTreeMap<String, Value>,
    pub nodes: BTreeMap<String, String>,
    pub plan: InstancePlan,
    pub known_digests: BTreeMap<String, String>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AffectedConnection {
    pub owner_path: String,
    pub index: usize,
    pub from_instance: String,
    pub from_port: String,
    pub to_instance: String,
    pub to_port: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalDiffItem {
    pub source: String,
    pub project_id: String,
    pub kind: String,
    pub change_type: String,
    pub breaking: bool,
    pub code: String,
    pub message: String,
    pub migratable: bool,
    pub affected_connections: Vec<AffectedConnection>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalDiffReport {
    pub has_changes: bool,
    pub breaking: bool,
    pub items: Vec<ExternalDiffItem>,
    pub affected_connections: Vec<AffectedConnection>,
}

struct Tree {
    templates: BTreeMap<String, Value>,
    nodes: BTreeMap<String, String>,
}

fn nonblank(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.trim_matches([' ', '\t', '\n', '\r']).is_empty())
}

fn is_tree(doc: &Value) -> bool {
    doc["instances"].as_array().is_some_and(|a| !a.is_empty())
}

fn without_view(mut doc: Value) -> Value {
    if let Some(fields) = doc.as_object_mut() {
        fields.remove("view");
    }
    doc
}

fn safe_path(path: &str) -> bool {
    if path.bytes().any(|b| b < 32 || b":<>\"|?*".contains(&b)) {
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

fn extension(name: &str) -> &str {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
}

#[cfg(windows)]
fn single_link(file: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    ok != 0 && info.nNumberOfLinks == 1 && info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

#[cfg(unix)]
fn single_link(file: &File) -> bool {
    use std::os::unix::fs::MetadataExt;
    file.metadata().is_ok_and(|m| m.nlink() == 1)
}

fn hash_file(mut file: File, mut capture: Option<&mut Vec<u8>>) -> io::Result<String> {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    let mut buffer = [0; 16384];
    loop {
        let size = match file.read(&mut buffer) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if size == 0 {
            break;
        }
        hash.update(&buffer[..size]);
        if let Some(bytes) = capture.as_mut() {
            bytes.extend_from_slice(&buffer[..size]);
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn read_checked_file(
    root: &Path,
    name: &str,
    pointer: &str,
    expected_sha: Option<&str>,
    path_code: &str,
    errors: &mut Diagnostics,
    capture: Option<&mut Vec<u8>>,
) -> Option<String> {
    let norm = name.replace('\\', "/");
    let mut fail = |code: &str, message: &str| {
        errors.push(code, pointer, format!("{message}: {norm}"));
        None
    };
    if !safe_path(&norm) {
        return fail(path_code, "Expected a safe project-relative path");
    }
    let mut file = root.to_path_buf();
    for part in norm.split('/') {
        file.push(part);
        let metadata = match fs::symlink_metadata(&file) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return fail("resource.missing", "Missing file");
            }
            Err(_) => return fail("resource.read", "Cannot inspect file"),
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return fail(path_code, "Path crosses a reparse point");
            }
        }
        #[cfg(unix)]
        if metadata.is_symlink() {
            return fail(path_code, "Path crosses a symlink");
        }
    }
    if !file.is_file() {
        return fail("resource.read", "Expected a regular file");
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let Ok(handle) = options.open(file) else {
        return fail("resource.read", "Cannot read file");
    };
    if !single_link(&handle) {
        return fail(path_code, "Expected a single-link file");
    }
    let Ok(actual) = hash_file(handle, capture) else {
        return fail("resource.read", "Cannot hash file");
    };
    if let Some(expected) = expected_sha
        && !expected.eq_ignore_ascii_case(&actual)
    {
        errors.push(
            "resource.changed",
            pointer,
            format!("SHA-256 mismatch for {norm}: expected {expected}, got {actual}"),
        );
    }
    Some(actual)
}

fn read_template(root: &Path, name: &str) -> Result<Value> {
    if !safe_path(name) {
        return Err(
            Diagnostics::one("reference.path", "/relativePath", "Unsafe project path").into(),
        );
    }
    let mut bytes = Vec::new();
    let mut errors = Diagnostics::default();
    read_checked_file(
        root,
        name,
        "/relativePath",
        None,
        "reference.path",
        &mut errors,
        Some(&mut bytes),
    );
    errors.check()?;
    parse_json(&bytes)
}

fn locate_diagnostics(mut errors: Diagnostics, path: &str, source: &str) -> Diagnostics {
    if !path.is_empty() {
        for d in &mut errors.0 {
            d.message = format!("Instance {path} ({source}): {}", d.message);
        }
    }
    errors
}

fn check_reserved(doc: &Value) -> Result<()> {
    for key in ["templates", "experimentRoot"] {
        if doc.get(key).is_some() {
            return Err(Diagnostics::one(
                "reference.invalid",
                format!("/{key}"),
                "Reserved field in project model",
            )
            .into());
        }
    }
    if !is_tree(doc)
        && doc
            .get("pathOverrides")
            .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
    {
        return Err(Diagnostics::one(
            "reference.invalid",
            "/pathOverrides",
            "No child instances to override",
        )
        .into());
    }
    Ok(())
}

fn check_header(doc: &Value, ext: &str, single: bool, errors: &mut Diagnostics) {
    if !doc.is_object() {
        errors.push("field.object", "", "Expected an object");
        return;
    }
    for key in ["schemaVersion", "interfaceVersion"] {
        let Some(version) = nonblank(&doc[key]) else {
            errors.push(
                "field.required",
                format!("/{key}"),
                "Expected a nonempty string",
            );
            continue;
        };
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
        if !version
            .split_once('.')
            .is_some_and(|(major, minor)| digits(major) && digits(minor))
        {
            errors.push("version.invalid", format!("/{key}"), "Expected major.minor");
        } else if !version.starts_with("1.") {
            errors.push(
                "version.unsupported",
                format!("/{key}"),
                "Unknown major version; inspection only",
            );
        }
    }
    if nonblank(&doc["projectId"]).is_none() {
        errors.push("field.required", "/projectId", "Expected a nonempty string");
    }
    let kind = nonblank(&doc["kind"]).unwrap_or_default();
    if kind.is_empty() {
        errors.push("field.required", "/kind", "Expected a nonempty string");
    } else if !matches!((ext, kind), ("ddec", "circuit") | ("ddea", "control")) {
        errors.push(
            "project.kind",
            "/kind",
            "Expected circuit for .ddec or control for .ddea",
        );
    }
    if let Some(instances) = doc.get("instances") {
        if !instances.is_array() {
            errors.push("field.array", "/instances", "Expected an array");
        } else if single && !instances.as_array().unwrap().is_empty() {
            errors.push(
                "reference.unsupported",
                "/instances",
                "Only single projects are supported",
            );
        }
    }
    if let Some(experiment) = doc.get("experiment")
        && !experiment.is_object()
    {
        errors.push("field.object", "/experiment", "Expected an object");
    }
}

fn check_template_header_and_refs(
    doc: &Value,
    path: &str,
    source: &str,
) -> Result<Vec<Diagnostic>> {
    let ext = if source.is_empty() {
        if doc["kind"] == "control" {
            "ddea"
        } else {
            "ddec"
        }
    } else {
        extension(source)
    };
    let mut errors = Diagnostics::default();
    check_header(doc, ext, false, &mut errors);

    // Split version.unsupported so inspect_project_tree can report inspect_only without aborting.
    let mut version_warnings = Vec::new();
    errors.0.retain(|d| {
        if d.code == "version.unsupported" {
            let mut w = d.clone();
            if !path.is_empty() {
                w.message = format!("Instance {path} ({source}): {}", w.message);
            }
            version_warnings.push(w);
            false
        } else {
            true
        }
    });

    let mut ids = HashSet::new();
    if let Some(instances) = doc.get("instances")
        && let Some(arr) = instances.as_array()
    {
        for (i, item) in arr.iter().enumerate() {
            let pointer = format!("/instances/{i}");
            if !item.is_object() {
                errors.push("field.object", &pointer, "Expected an object");
                continue;
            }
            let id = nonblank(&item["instanceId"]).unwrap_or_default();
            if id.is_empty() {
                errors.push(
                    "field.required",
                    format!("{pointer}/instanceId"),
                    "Expected a nonempty string",
                );
            } else if id.trim().is_empty()
                || matches!(id, "self" | "." | "..")
                || id.contains(['/', '\\'])
                || id.contains(char::is_control)
            {
                errors.push(
                    "instance.id",
                    format!("{pointer}/instanceId"),
                    "Invalid or reserved instance ID",
                );
            } else if !ids.insert(id) {
                errors.push(
                    "instance.duplicate",
                    format!("{pointer}/instanceId"),
                    format!("Duplicate instance ID {id}"),
                );
            }
            for req in ["targetProjectId", "interfaceVersion"] {
                if nonblank(&item[req]).is_none() {
                    errors.push(
                        "field.required",
                        format!("{pointer}/{req}"),
                        "Expected a nonempty string",
                    );
                }
            }
            let name = nonblank(&item["relativePath"]).unwrap_or_default();
            if name.is_empty() {
                errors.push(
                    "field.required",
                    format!("{pointer}/relativePath"),
                    "Expected a nonempty string",
                );
            } else if !safe_path(name)
                || !matches!(extension(&name.replace('\\', "/")), "ddec" | "ddea")
            {
                errors.push(
                    "reference.path",
                    format!("{pointer}/relativePath"),
                    format!("Expected a safe relative project path for {id}"),
                );
            }
        }
    }
    locate_diagnostics(errors, path, source).check()?;
    Ok(version_warnings)
}

#[derive(Clone, Debug)]
struct PortInfo {
    id: String,
    direction: String,
    kind: String,
    dtype: String,
    width: u64,
    unit: String,
    clock_id: String,
    clock_period: f64,
}

fn validate_declarations_and_ports(
    doc: &Value,
    errors: &mut Diagnostics,
) -> (HashMap<String, f64>, HashMap<String, PortInfo>) {
    let declared: HashSet<_> = doc["resources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| nonblank(&item["relativePath"]))
        .collect();
    let mut comp_ids = HashSet::new();
    if let Some(comps) = doc.get("components") {
        if let Some(arr) = comps.as_array() {
            for (i, item) in arr.iter().enumerate() {
                let path = format!("/components/{i}");
                if !item.is_object() {
                    errors.push("field.object", &path, "Expected an object");
                    continue;
                }
                let id = nonblank(&item["id"]).unwrap_or_default();
                if id.is_empty() {
                    errors.push(
                        "field.required",
                        format!("{path}/id"),
                        "Expected a nonempty string",
                    );
                } else if !comp_ids.insert(id) {
                    errors.push(
                        "component.duplicate",
                        format!("{path}/id"),
                        "Duplicate component ID",
                    );
                }
                if nonblank(&item["type"]).is_none() {
                    errors.push(
                        "field.required",
                        format!("{path}/type"),
                        "Expected a nonempty string",
                    );
                }
                if let Some(model) = item.get("model")
                    && !nonblank(model).is_some_and(|m| declared.contains(m))
                {
                    errors.push(
                        "component.resource",
                        format!("{path}/model"),
                        "Expected a declared resource relativePath",
                    );
                }
            }
        } else {
            errors.push("field.array", "/components", "Expected an array");
        }
    }

    let mut clocks = HashMap::from([("continuous".to_owned(), 0.0)]);
    if let Some(clock_val) = doc.get("clocks") {
        if let Some(arr) = clock_val.as_array() {
            for (i, item) in arr.iter().enumerate() {
                let path = format!("/clocks/{i}");
                if !item.is_object() {
                    errors.push("field.object", &path, "Expected an object");
                    continue;
                }
                let id = nonblank(&item["clockId"]).unwrap_or_default();
                let period = item["period"].as_f64().unwrap_or_default();
                if id.is_empty() {
                    errors.push(
                        "field.required",
                        format!("{path}/clockId"),
                        "Expected a nonempty string",
                    );
                } else if clocks.insert(id.to_owned(), period).is_some() {
                    errors.push(
                        "clock.duplicate",
                        format!("{path}/clockId"),
                        "Duplicate or reserved clock ID",
                    );
                }
                if !period.is_finite() || period <= 0.0 {
                    errors.push(
                        "clock.period",
                        format!("{path}/period"),
                        "Expected a positive period in seconds",
                    );
                }
            }
        } else {
            errors.push("field.array", "/clocks", "Expected an array");
        }
    }

    let mut ports = HashMap::new();
    let Some(port_items) = doc["ports"].as_array() else {
        errors.push("field.array", "/ports", "Expected an array");
        return (clocks, ports);
    };
    for (i, item) in port_items.iter().enumerate() {
        let path = format!("/ports/{i}");
        if !item.is_object() {
            errors.push("field.object", &path, "Expected an object");
            continue;
        }
        let id = nonblank(&item["portId"]).unwrap_or_default();
        if id.is_empty() {
            errors.push(
                "field.required",
                format!("{path}/portId"),
                "Expected a nonempty string",
            );
        }
        if nonblank(&item["name"]).is_none() {
            errors.push(
                "field.required",
                format!("{path}/name"),
                "Expected a nonempty string",
            );
        }
        let direction = nonblank(&item["direction"]).unwrap_or_default();
        if direction.is_empty() {
            errors.push(
                "field.required",
                format!("{path}/direction"),
                "Expected a nonempty string",
            );
        } else if !["input", "output", "inout"].contains(&direction) {
            errors.push(
                "field.invalid",
                format!("{path}/direction"),
                "Unsupported value",
            );
        }
        let kind = nonblank(&item["kind"]).unwrap_or_default();
        if kind.is_empty() {
            errors.push(
                "field.required",
                format!("{path}/kind"),
                "Expected a nonempty string",
            );
        } else if !["signal", "trigger", "physical"].contains(&kind) {
            errors.push("field.invalid", format!("{path}/kind"), "Unsupported value");
        }
        let dtype = nonblank(&item["dtype"]).unwrap_or_default();
        if dtype.is_empty() {
            errors.push(
                "field.required",
                format!("{path}/dtype"),
                "Expected a nonempty string",
            );
        } else if !["double", "float", "int32_t", "uint8_t"].contains(&dtype) {
            errors.push(
                "field.invalid",
                format!("{path}/dtype"),
                "Unsupported value",
            );
        }
        if !direction.is_empty()
            && !kind.is_empty()
            && (direction == "inout") != (kind == "physical")
        {
            errors.push(
                "port.direction",
                format!("{path}/direction"),
                "Only physical terminals use inout",
            );
        }
        let width = item["width"].as_u64().unwrap_or_default();
        if width == 0 {
            errors.push(
                "port.width",
                format!("{path}/width"),
                "Expected a positive integer",
            );
        }
        let unit_raw = nonblank(&item["unit"]).unwrap_or_default();
        let unit = normalize_unit(unit_raw);
        if unit_raw.is_empty() {
            errors.push(
                "field.required",
                format!("{path}/unit"),
                "Expected a nonempty string",
            );
        } else if !UNITS.contains(&unit) {
            errors.push(
                "port.unit",
                format!("{path}/unit"),
                "Unsupported SI unit; use 1 for dimensionless",
            );
        }
        let clock_id = nonblank(&item["clockId"]).unwrap_or_default();
        if clock_id.is_empty() {
            errors.push(
                "field.required",
                format!("{path}/clockId"),
                "Expected a nonempty string",
            );
        } else if !clocks.contains_key(clock_id) {
            errors.push("port.clock", format!("{path}/clockId"), "Unknown clock ID");
        }
        if !id.is_empty() {
            let period = clocks.get(clock_id).copied().unwrap_or_default();
            if let Entry::Vacant(entry) = ports.entry(id.to_owned()) {
                entry.insert(PortInfo {
                    id: id.to_owned(),
                    direction: direction.to_owned(),
                    kind: kind.to_owned(),
                    dtype: dtype.to_owned(),
                    width,
                    unit: unit.to_owned(),
                    clock_id: clock_id.to_owned(),
                    clock_period: period,
                });
            } else {
                errors.push(
                    "port.duplicate",
                    format!("{path}/portId"),
                    "Duplicate port ID",
                );
            }
        }
    }

    // Forward-compatible directInputs checks on output ports.
    for (i, item) in port_items.iter().enumerate() {
        let path = format!("/ports/{i}");
        let output = item["direction"] == "output";
        let inputs = match item.get("directInputs") {
            Some(Value::Array(arr)) => arr.as_slice(),
            Some(_) => {
                errors.push(
                    "field.array",
                    format!("{path}/directInputs"),
                    "Expected an array",
                );
                &[]
            }
            None => {
                if output {
                    errors.push(
                        "field.array",
                        format!("{path}/directInputs"),
                        "Expected an array",
                    );
                }
                &[]
            }
        };
        let mut seen = HashSet::new();
        for (j, dep) in inputs.iter().enumerate() {
            let id = dep.as_str().unwrap_or_default();
            if !output
                || !matches!(ports.get(id), Some(p) if p.direction == "input")
                || !seen.insert(id)
            {
                errors.push(
                    "port.dependency",
                    format!("{path}/directInputs/{j}"),
                    "Expected a distinct input port ID on an output",
                );
            }
        }
    }

    (clocks, ports)
}

#[derive(Clone, Debug)]
struct ParameterDef {
    default: f64,
    min: f64,
    max: f64,
    visible: bool,
}

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty()
        && !matches!(id, "." | "..")
        && !id.contains(['/', '\\'])
        && !id.contains(char::is_control)
}

fn parse_finite_number(value: &Value, pointer: &str) -> std::result::Result<f64, Diagnostics> {
    value
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| Diagnostics::one("parameter.number", pointer, "Expected a finite number"))
}

fn parse_parameters(
    doc: &Value,
) -> std::result::Result<BTreeMap<String, ParameterDef>, Diagnostics> {
    let mut params = BTreeMap::new();
    let arr = match doc.get("parameters") {
        None => &[][..],
        Some(Value::Array(items)) => items.as_slice(),
        Some(_) => {
            return Err(Diagnostics::one(
                "field.array",
                "/parameters",
                "Expected an array",
            ));
        }
    };
    for (i, item) in arr.iter().enumerate() {
        let at = format!("/parameters/{i}");
        let Some(id) = item["parameterId"].as_str().filter(|id| valid_id(id)) else {
            return Err(Diagnostics::one(
                "parameter.id",
                format!("{at}/parameterId"),
                "Invalid parameter ID",
            ));
        };
        if !item["unit"]
            .as_str()
            .is_some_and(|u| UNITS.contains(&normalize_unit(u)))
        {
            return Err(Diagnostics::one(
                "parameter.unit",
                format!("{at}/unit"),
                "Expected an SI unit; use 1 for dimensionless",
            ));
        }
        for key in ["visible", "structural"] {
            if item.get(key).is_some_and(|v| !v.is_boolean()) {
                return Err(Diagnostics::one(
                    "parameter.flag",
                    format!("{at}/{key}"),
                    "Expected a boolean",
                ));
            }
        }
        let bound = |key: &str, fallback| match item.get(key) {
            None => Ok(fallback),
            Some(v) => parse_finite_number(v, &format!("{at}/{key}")),
        };
        let min = bound("min", f64::NEG_INFINITY)?;
        let max = bound("max", f64::INFINITY)?;
        if min > max {
            return Err(Diagnostics::one(
                "parameter.range",
                format!("{at}/min"),
                "Minimum exceeds maximum",
            ));
        }
        let default = parse_finite_number(&item["default"], &format!("{at}/default"))?;
        if !(min..=max).contains(&default) {
            return Err(Diagnostics::one(
                "parameter.range",
                format!("{at}/default"),
                format!("Default for {id} is out of range"),
            ));
        }
        let param = ParameterDef {
            default,
            min,
            max,
            visible: item["visible"] != false,
        };
        if params.insert(id.to_owned(), param).is_some() {
            return Err(Diagnostics::one(
                "parameter.duplicate",
                format!("{at}/parameterId"),
                format!("Duplicate parameter {id}"),
            ));
        }
    }
    Ok(params)
}

fn parse_fidelity(item: &Value, at: &str) -> std::result::Result<Option<String>, Diagnostics> {
    let Some(value) = item.get("fidelity") else {
        return Ok(None);
    };
    match value.as_str() {
        Some(level @ ("L0" | "L1")) => Ok(Some(level.to_owned())),
        Some("L2") => Err(Diagnostics::one(
            "fidelity.unavailable",
            format!("{at}/fidelity"),
            "L2 is unavailable; no implicit fallback",
        )),
        _ => Err(Diagnostics::one(
            "fidelity.invalid",
            format!("{at}/fidelity"),
            "Expected L0 or L1",
        )),
    }
}

fn apply_override(
    item: &Value,
    at: &str,
    target: &str,
    params: &BTreeMap<String, ParameterDef>,
    result: &mut Effective,
) -> std::result::Result<(), Diagnostics> {
    if let Some(level) = parse_fidelity(item, at)? {
        result.fidelity = level;
    }
    let Some(values) = item.get("overrides") else {
        return Ok(());
    };
    let Some(values) = values.as_object() else {
        return Err(Diagnostics::one(
            "override.object",
            format!("{at}/overrides"),
            "Expected an object keyed by parameter ID",
        ));
    };
    for (id, value) in values {
        let key = id.replace('~', "~0").replace('/', "~1");
        let pointer = format!("{at}/overrides/{key}");
        let Some(param) = params.get(id.as_str()) else {
            return Err(Diagnostics::one(
                "override.unknown",
                pointer,
                format!("Unknown parameter {id} on {target}"),
            ));
        };
        if !param.visible {
            return Err(Diagnostics::one(
                "override.hidden",
                pointer,
                format!("Parameter {id} on {target} is not visible"),
            ));
        }
        let num = parse_finite_number(value, &pointer)?;
        if !(param.min..=param.max).contains(&num) {
            return Err(Diagnostics::one(
                "override.range",
                pointer,
                format!("Parameter {id} on {target} is out of range"),
            ));
        }
        result.parameters.insert(id.clone(), num);
    }
    Ok(())
}

fn compute_effective(tree: &Tree) -> Result<BTreeMap<String, Effective>> {
    let mut results = BTreeMap::new();
    let mut schemas: BTreeMap<String, BTreeMap<String, ParameterDef>> = BTreeMap::new();
    for (path, source) in tree.nodes.iter().rev() {
        let doc = &tree.templates[source];
        if !schemas.contains_key(source) {
            let p = parse_parameters(doc).map_err(|e| locate_diagnostics(e, path, source))?;
            schemas.insert(source.clone(), p);
        }
        let eff = Effective {
            parameters: schemas[source]
                .iter()
                .map(|(id, p)| (id.clone(), p.default))
                .collect(),
            fidelity: parse_fidelity(doc, "")
                .map_err(|e| locate_diagnostics(e, path, source))?
                .unwrap_or_else(|| "L1".to_owned()),
        };
        results.insert(path.clone(), eff);

        for (collection, key) in [("instances", "instanceId"), ("pathOverrides", "path")] {
            let arr = match doc.get(collection) {
                None => &[][..],
                Some(Value::Array(items)) => items.as_slice(),
                Some(_) => {
                    return Err(locate_diagnostics(
                        Diagnostics::one(
                            "field.array",
                            format!("/{collection}"),
                            "Expected an array",
                        ),
                        path,
                        source,
                    )
                    .into());
                }
            };
            let mut seen = BTreeSet::new();
            for (i, item) in arr.iter().enumerate() {
                let at = format!("/{collection}/{i}");
                let relative = item[key].as_str().unwrap_or_default();
                if (key == "instanceId" && relative.contains('/'))
                    || !relative.split('/').all(|id| valid_id(id) && id != "self")
                {
                    return Err(locate_diagnostics(
                        Diagnostics::one(
                            "override.path",
                            format!("{at}/{key}"),
                            "Invalid relative instance path",
                        ),
                        path,
                        source,
                    )
                    .into());
                }
                if !seen.insert(relative) {
                    return Err(locate_diagnostics(
                        Diagnostics::one(
                            "override.duplicate",
                            format!("{at}/{key}"),
                            format!("Duplicate target {relative}"),
                        ),
                        path,
                        source,
                    )
                    .into());
                }
                let target = if path.is_empty() {
                    relative.to_owned()
                } else {
                    format!("{path}/{relative}")
                };
                let Some(result) = results.get_mut(&target) else {
                    return Err(locate_diagnostics(
                        Diagnostics::one(
                            "override.path",
                            format!("{at}/{key}"),
                            format!("Unknown instance {target}"),
                        ),
                        path,
                        source,
                    )
                    .into());
                };
                if key == "path"
                    && item.get("overrides").is_none()
                    && item.get("fidelity").is_none()
                {
                    return Err(locate_diagnostics(
                        Diagnostics::one("override.empty", at, "Expected overrides or fidelity"),
                        path,
                        source,
                    )
                    .into());
                }
                let target_source = &tree.nodes[&target];
                let params = &schemas[target_source];
                apply_override(item, &at, &target, params, result)
                    .map_err(|e| locate_diagnostics(e, path, source))?;
            }
        }
    }
    Ok(results)
}

fn parse_probes(doc: &Value, instance_path: &str, errors: &mut Diagnostics) -> Vec<Probe> {
    let Some(items) = doc.get("probes") else {
        return Vec::new();
    };
    let Some(items) = items.as_array() else {
        errors.push("field.array", "/probes", "Expected an array");
        return Vec::new();
    };
    let mut by_id = BTreeMap::new();
    for (i, item) in items.iter().enumerate() {
        let at = format!("/probes/{i}");
        if !item.is_object() {
            errors.push("field.object", &at, "Expected an object");
            continue;
        }
        let id = nonblank(&item["probeId"]).unwrap_or_default();
        if id.is_empty() {
            errors.push(
                "field.required",
                format!("{at}/probeId"),
                "Expected a nonempty string",
            );
            continue;
        }
        if id.trim().is_empty()
            || matches!(id, "." | "..")
            || id.contains(['/', '\\'])
            || id.contains(char::is_control)
        {
            errors.push(
                "probe.id",
                format!("{at}/probeId"),
                "Expected a single probe ID, not a path",
            );
            continue;
        }
        let name = nonblank(&item["name"]).unwrap_or_default();
        if name.is_empty() {
            errors.push(
                "field.required",
                format!("{at}/name"),
                "Expected a nonempty string",
            );
        }
        let unit_raw = nonblank(&item["unit"]).unwrap_or_default();
        let unit = normalize_unit(unit_raw);
        if unit_raw.is_empty() {
            errors.push(
                "field.required",
                format!("{at}/unit"),
                "Expected a nonempty string",
            );
        } else if !UNITS.contains(&unit) {
            errors.push(
                "probe.unit",
                format!("{at}/unit"),
                "Expected an SI unit; use 1 for dimensionless",
            );
        }
        let dtype = nonblank(&item["dtype"]).unwrap_or_default();
        if dtype.is_empty() {
            errors.push(
                "field.required",
                format!("{at}/dtype"),
                "Expected a nonempty string",
            );
        } else if !["double", "float", "int32_t", "uint8_t"].contains(&dtype) {
            errors.push("field.invalid", format!("{at}/dtype"), "Unsupported value");
        }
        let policy = nonblank(&item["policy"]).unwrap_or_default();
        if policy.is_empty() {
            errors.push(
                "field.required",
                format!("{at}/policy"),
                "Expected a nonempty string",
            );
        }
        let side = nonblank(&item["side"]).unwrap_or_default();
        if side.is_empty() {
            errors.push(
                "field.required",
                format!("{at}/side"),
                "Expected a nonempty string",
            );
        } else if !["left", "right"].contains(&side) {
            errors.push("field.invalid", format!("{at}/side"), "Unsupported value");
        }
        let key = if instance_path.is_empty() {
            id.to_owned()
        } else {
            format!("{instance_path}/{id}")
        };
        let probe = Probe {
            slot: 0,
            id: id.to_owned(),
            key,
            name: name.to_owned(),
            unit: unit.to_owned(),
            dtype: dtype.to_owned(),
            policy: policy.to_owned(),
            side: side.to_owned(),
            instance_path: instance_path.to_owned(),
            target: item.get("target").cloned(),
        };
        if by_id.insert(id.to_owned(), probe).is_some() {
            errors.push(
                "probe.duplicate",
                format!("{at}/probeId"),
                format!("Duplicate probe ID {id}"),
            );
        }
    }
    by_id
        .into_values()
        .enumerate()
        .map(|(slot, probe)| Probe { slot, ..probe })
        .collect()
}

/// Validate electrical netlist rules on a circuit document:
/// - Electrical net merge via `physical` connections
/// - Missing ground `"0"` when electrical components exist (`circuit.missing_ground`)
/// - Floating terminals / disconnected islands without `"0"` (`circuit.floating_terminal`)
/// - Shorted or parallel ideal voltage-source loops (`circuit.voltage_loop`)
pub fn validate_circuit_netlist(doc: &Value) -> Vec<Diagnostic> {
    validate_netlist(doc, doc["experiment"]["workload"]["kind"] == "circuit-l1")
}

// 通用 L1 用显式断口识别未完成的编辑。一个已命名节点即使只连接一个器件，
// 也可能有确定的储能初值。跨层连通性在展平后再由编译器检查。
fn validate_netlist(doc: &Value, generic: bool) -> Vec<Diagnostic> {
    if doc["kind"] != "circuit" {
        return Vec::new();
    }
    if generic && let Err(errors) = crate::composition::check_open_nets(doc) {
        return errors.0;
    }
    let Some(components) = doc["components"].as_array() else {
        return Vec::new();
    };
    if components.is_empty() {
        return Vec::new();
    }

    let mut diagnostics = Vec::new();
    let mut node_degree: HashMap<String, usize> = HashMap::new();
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    let mut voltage_edges: Vec<(String, String, String)> = Vec::new();

    // Union-Find for physical port ties if present in single-doc connections.
    let mut phys_ports = HashSet::new();
    for port in doc["ports"].as_array().into_iter().flatten() {
        if port["kind"] == "physical"
            && let Some(pid) = port["portId"].as_str()
        {
            phys_ports.insert(pid.to_owned());
        }
    }

    let mut electrical_count = 0usize;
    for (i, comp) in components.iter().enumerate() {
        let typ = comp["type"].as_str().unwrap_or_default();
        let extra = generic && matches!(typ, "Mosfet" | "MOSFET" | "CCCS" | "CCVS" | "Ammeter");
        if !extra
            && !matches!(
                typ,
                "Voltage"
                    | "Current"
                    | "R"
                    | "VariableResistor"
                    | "L"
                    | "C"
                    | "Switch"
                    | "IGBT"
                    | "Diode"
                    | "ControlledSource"
                    | "VCVS"
                    | "VCCS"
            )
        {
            continue;
        }
        electrical_count += 1;
        let id = comp["id"].as_str().unwrap_or_default();
        let p = nonblank(&comp["p"]).map(str::to_owned);
        let n = nonblank(&comp["n"]).map(str::to_owned);
        match (p, n) {
            (Some(p), Some(n)) => {
                *node_degree.entry(p.clone()).or_default() += 1;
                *node_degree.entry(n.clone()).or_default() += 1;
                adj.entry(p.clone()).or_default().push(n.clone());
                adj.entry(n.clone()).or_default().push(p.clone());
                let series_source = generic
                    && typ == "Voltage"
                    && comp["modelLevel"] == "engineering"
                    && comp["internalResistance"].as_f64().is_some_and(|r| r > 0.);
                if !series_source
                    && (matches!(typ, "Voltage" | "Ammeter") || (!generic && typ == "VCVS"))
                {
                    if p == n {
                        diagnostics.push(Diagnostic {
                            origin: None,
                            code: "circuit.voltage_loop".into(),
                            pointer: format!("/components/{i}"),
                            message: if typ == "Ammeter" {
                                format!("电流表 {id} 两端均接入节点 {p}，请断开支路后串联接入。")
                            } else {
                                format!("理想电压源 {id} 的两端均接入节点 {p}，请检查接线。")
                            },
                        });
                    } else {
                        voltage_edges.push((id.to_owned(), p, n));
                    }
                }
            }
            _ if generic => {
                for pin in ["p", "n"] {
                    if nonblank(&comp[pin]).is_none() {
                        diagnostics.push(Diagnostic {
                            origin: None,
                            code: "circuit.open_terminal".into(),
                            pointer: format!("/components/{i}/{pin}"),
                            message: format!("请补全元件 {id} 的端子 {pin}。"),
                        });
                    }
                }
            }
            _ => {
                diagnostics.push(Diagnostic {
                    origin: None,
                    code: "circuit.floating_terminal".into(),
                    pointer: format!("/components/{i}"),
                    message: format!("元件 {id} 存在尚未连接的电气端子。"),
                });
            }
        }
    }

    if electrical_count == 0 {
        return diagnostics;
    }

    // Merge physical port nodes connected at self if physical ports map to node names.
    for conn in doc["connections"].as_array().into_iter().flatten() {
        if conn["from"]["instanceId"] == "self"
            && conn["to"]["instanceId"] == "self"
            && let (Some(fp), Some(tp)) = (
                conn["from"]["portId"].as_str(),
                conn["to"]["portId"].as_str(),
            )
            && phys_ports.contains(fp)
            && phys_ports.contains(tp)
        {
            *node_degree.entry(fp.to_owned()).or_default() += 1;
            *node_degree.entry(tp.to_owned()).or_default() += 1;
            adj.entry(fp.to_owned()).or_default().push(tp.to_owned());
            adj.entry(tp.to_owned()).or_default().push(fp.to_owned());
        }
    }

    let mut anchors = HashSet::from(["0".to_owned()]);
    if generic {
        for binding in doc["netBindings"].as_array().into_iter().flatten() {
            if let Some(node) = nonblank(&binding["node"]) {
                anchors.insert(node.to_owned());
            }
        }
    }
    if !anchors.iter().any(|node| node_degree.contains_key(node)) {
        diagnostics.push(Diagnostic {
            origin: None,
            code: "circuit.missing_ground".into(),
            pointer: "/components".into(),
            message: "电路缺少参考节点 0，请检查接地或物理端口绑定。".into(),
        });
    } else {
        let mut queue = anchors
            .iter()
            .cloned()
            .collect::<std::collections::VecDeque<_>>();
        let mut visited = anchors;
        while let Some(node) = queue.pop_front() {
            if let Some(neighbors) = adj.get(&node) {
                for next in neighbors {
                    if visited.insert(next.clone()) {
                        queue.push_back(next.clone());
                    }
                }
            }
        }
        let mut floating: Vec<_> = node_degree
            .iter()
            .filter(|(node, deg)| {
                !visited.contains(*node) || (!generic && **deg == 1 && !phys_ports.contains(*node))
            })
            .map(|(node, _)| node.clone())
            .collect();
        floating.sort();
        for node in floating {
            diagnostics.push(Diagnostic {
                origin: None,
                code: "circuit.floating_terminal".into(),
                pointer: "/components".into(),
                message: format!("请检查悬空节点「{node}」的连接和参考端。"),
            });
        }
    }

    // Cycle check in ideal voltage-source subgraph (Union-Find).
    if !voltage_edges.is_empty() {
        let mut parent: HashMap<String, String> = HashMap::new();
        fn find(parent: &mut HashMap<String, String>, x: &str) -> String {
            let p = parent.get(x).cloned().unwrap_or_else(|| x.to_owned());
            if p == x {
                x.to_owned()
            } else {
                let root = find(parent, &p);
                parent.insert(x.to_owned(), root.clone());
                root
            }
        }
        for (id, u, v) in voltage_edges {
            let ru = find(&mut parent, &u);
            let rv = find(&mut parent, &v);
            if ru == rv {
                diagnostics.push(Diagnostic {
                    origin: None,
                    code: "circuit.voltage_loop".into(),
                    pointer: "/components".into(),
                    message: format!(
                        "理想电压源 {id}（{u} 到 {v}）形成回路，请检查冗余或冲突约束。"
                    ),
                });
            } else {
                parent.insert(ru, rv);
            }
        }
    }

    diagnostics
}

fn validate_tree_connections(
    tree: &Tree,
    errors: &mut Diagnostics,
) -> HashMap<String, HashMap<String, PortInfo>> {
    let generic = tree.templates[""]["experiment"]["workload"]["kind"] == "circuit-l1";
    let mut interfaces = HashMap::new();
    let mut clocks_by_source = HashMap::new();
    for (path, source) in &tree.nodes {
        if !interfaces.contains_key(source) {
            let mut local = Diagnostics::default();
            let (clocks, ports) =
                validate_declarations_and_ports(&tree.templates[source], &mut local);
            for d in validate_netlist(&tree.templates[source], generic) {
                local.0.push(d);
            }
            errors.0.extend(locate_diagnostics(local, path, source).0);
            interfaces.insert(source.clone(), ports);
            clocks_by_source.insert(source.clone(), clocks);
        }
    }

    // Build scope maps per parent node: "self" and direct children.
    let mut scopes: HashMap<String, HashMap<String, (String, String)>> = HashMap::new();
    for (path, source) in &tree.nodes {
        scopes
            .entry(path.clone())
            .or_default()
            .insert("self".to_owned(), (path.clone(), source.clone()));
        if !path.is_empty() {
            let (parent, id) = path.rsplit_once('/').unwrap_or(("", path));
            scopes
                .entry(parent.to_owned())
                .or_default()
                .insert(id.to_owned(), (path.clone(), source.clone()));
        }
    }

    let mut driven: HashSet<(String, String)> = HashSet::new();
    for (path, source) in &tree.nodes {
        let doc = &tree.templates[source];
        let scope = &scopes[path];
        let mut local = Diagnostics::default();
        for (i, edge) in doc["connections"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let ep = format!("/connections/{i}");
            if !edge.is_object() {
                local.push("field.object", &ep, "Expected an object");
                continue;
            }
            let check_end = |end: &Value,
                             side: &str,
                             local: &mut Diagnostics|
             -> Option<(String, PortInfo)> {
                let p = format!("{ep}/{side}");
                if !end.is_object() {
                    local.push("field.object", &p, "Expected an object");
                    return None;
                }
                let inst = nonblank(&end["instanceId"]).unwrap_or_default();
                let pid = nonblank(&end["portId"]).unwrap_or_default();
                if inst.is_empty() {
                    local.push(
                        "field.required",
                        format!("{p}/instanceId"),
                        "Expected a nonempty string",
                    );
                }
                if pid.is_empty() {
                    local.push(
                        "field.required",
                        format!("{p}/portId"),
                        "Expected a nonempty string",
                    );
                }
                if inst.is_empty() {
                    return None;
                }
                let Some((node_path, target_source)) = scope.get(inst) else {
                    local.push(
                        "connection.instance",
                        format!("{p}/instanceId"),
                        format!("Unknown instance {inst}"),
                    );
                    return None;
                };
                if pid.is_empty() {
                    return None;
                }
                let Some(port) = interfaces[target_source].get(pid) else {
                    local.push(
                        "connection.port",
                        format!("{p}/portId"),
                        format!("Unknown port ID {pid} on {inst}"),
                    );
                    return None;
                };
                if inst != "self" && port.kind == "physical" {
                    local.push(
                        "connection.physical",
                        format!("{p}/portId"),
                        format!("Physical terminal {node_path}:{pid} requires explicit conversion across projects"),
                    );
                }
                Some((node_path.clone(), port.clone()))
            };
            let from = check_end(&edge["from"], "from", &mut local);
            let to = check_end(&edge["to"], "to", &mut local);
            let (Some((src_path, from)), Some((sink_path, to))) = (from, to) else {
                continue;
            };
            let before = local.0.len();
            let target = format!("{ep}/to/portId");
            if from.kind != "physical" && from.direction != "output" {
                local.push(
                    "connection.direction",
                    format!("{ep}/from/portId"),
                    "Expected an output",
                );
            }
            if to.kind != "physical" {
                if to.direction != "input" {
                    local.push("connection.direction", &target, "Expected an input");
                } else if !driven.insert((sink_path.clone(), to.id.clone())) {
                    local.push("connection.drivers", &target, "Input has multiple drivers");
                }
            }
            if from.kind != to.kind {
                local.push("connection.kind", &target, "Port kinds differ");
            }
            if from.dtype != to.dtype {
                local.push("connection.dtype", &target, "Data types differ");
            }
            if from.width != to.width {
                local.push("connection.width", &target, "Widths differ");
            }
            if from.unit != to.unit {
                local.push("connection.unit", &target, "Units differ");
            }
            if from.clock_id != to.clock_id
                || (from.clock_period - to.clock_period).abs() > 1e-15 * from.clock_period.max(1.0)
            {
                local.push("connection.clock", &target, "Clock domains differ");
            }
            let src_label = if src_path.is_empty() {
                "self"
            } else {
                &src_path
            };
            let sink_label = if sink_path.is_empty() {
                "self"
            } else {
                &sink_path
            };
            for d in &mut local.0[before..] {
                d.message = format!(
                    "{src_label}:{} -> {sink_label}:{}: {}",
                    from.id, to.id, d.message
                );
            }
        }
        errors.0.extend(locate_diagnostics(local, path, source).0);
    }

    interfaces
}

fn expand_tree(
    root: &Value,
    mut load: impl FnMut(&str) -> Result<Value>,
) -> Result<(Tree, Vec<Diagnostic>)> {
    let mut warnings = check_template_header_and_refs(root, "", "")?;
    let mut tree = Tree {
        templates: BTreeMap::from([(String::new(), root.clone())]),
        nodes: BTreeMap::from([(String::new(), String::new())]),
    };
    struct Frame {
        path: String,
        source: String,
        project_id: String,
        next: usize,
    }
    let mut stack = vec![Frame {
        path: String::new(),
        source: String::new(),
        project_id: root["projectId"].as_str().unwrap().to_owned(),
        next: 0,
    }];
    let mut connections = root["connections"].as_array().map_or(0, Vec::len);

    while let Some(parent) = stack.last_mut() {
        let i = parent.next;
        let Some(item) = tree.templates[&parent.source]["instances"].get(i) else {
            stack.pop();
            continue;
        };
        parent.next += 1;
        let id = item["instanceId"].as_str().unwrap();
        let path = if parent.path.is_empty() {
            id.to_owned()
        } else {
            format!("{}/{id}", parent.path)
        };
        let name = item["relativePath"].as_str().unwrap().replace('\\', "/");
        let source = match parent.source.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{name}"),
            None => name,
        };
        let make_err = |code: &str, field: &str, message: String| {
            locate_diagnostics(
                Diagnostics::one(code, format!("/instances/{i}/{field}"), message),
                &path,
                &source,
            )
        };
        if stack.len() > MAX_DEPTH || tree.nodes.len() >= MAX_INSTANCES {
            return Err(make_err(
                "reference.limit",
                "relativePath",
                format!("Exceeded depth {MAX_DEPTH} or {MAX_INSTANCES} expanded instances"),
            )
            .into());
        }
        let target = item["targetProjectId"].as_str().unwrap().to_owned();
        let version = item["interfaceVersion"].as_str().unwrap().to_owned();
        if !tree.templates.contains_key(&source) {
            let doc = load(&source).map_err(|err| {
                let mut errors = err
                    .downcast::<Diagnostics>()
                    .unwrap_or_else(|err| Diagnostics::one("reference.read", "", err.to_string()));
                for d in &mut errors.0 {
                    d.pointer = format!("/instances/{i}/relativePath");
                }
                locate_diagnostics(errors, &path, &source)
            })?;
            check_reserved(&doc).map_err(|err| {
                let errors = err
                    .downcast::<Diagnostics>()
                    .unwrap_or_else(|e| Diagnostics::one("reference.invalid", "", e.to_string()));
                locate_diagnostics(errors, &path, &source)
            })?;
            let child_warnings = check_template_header_and_refs(&doc, &path, &source)?;
            warnings.extend(child_warnings);
            tree.templates.insert(source.clone(), doc);
        }
        let doc = &tree.templates[&source];
        let project_id = doc["projectId"].as_str().unwrap();
        if stack
            .iter()
            .any(|frame| frame.source == source || frame.project_id == project_id)
        {
            let mut chain: Vec<_> = stack
                .iter()
                .map(|frame| frame.project_id.as_str())
                .collect();
            chain.push(project_id);
            return Err(make_err("reference.cycle", "relativePath", chain.join(" -> ")).into());
        }
        if project_id != target {
            return Err(make_err(
                "reference.target",
                "targetProjectId",
                format!("Expected {target}, found {project_id}"),
            )
            .into());
        }
        if doc["interfaceVersion"] != version {
            return Err(make_err(
                "reference.version",
                "interfaceVersion",
                format!("Expected {version}, found {}", doc["interfaceVersion"]),
            )
            .into());
        }
        connections += doc["connections"].as_array().map_or(0, Vec::len);
        if connections > MAX_CONNECTIONS {
            return Err(make_err(
                "reference.limit",
                "relativePath",
                format!("Exceeded {MAX_CONNECTIONS} expanded connections"),
            )
            .into());
        }
        tree.nodes.insert(path.clone(), source.clone());
        stack.push(Frame {
            path,
            source,
            project_id: project_id.to_owned(),
            next: 0,
        });
    }

    let mut errors = Diagnostics::default();
    validate_tree_connections(&tree, &mut errors);
    errors.check()?;
    Ok((tree, warnings))
}

fn build_probe_tree(tree: &Tree, instances: &[Instance]) -> ProbeTreeNode {
    let by_path: HashMap<&str, &Instance> =
        instances.iter().map(|i| (i.path.as_str(), i)).collect();
    let mut children_map: HashMap<&str, Vec<&str>> = HashMap::new();
    for path in tree.nodes.keys() {
        if !path.is_empty() {
            let parent = path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            children_map.entry(parent).or_default().push(path.as_str());
        }
    }
    fn build_node(
        path: &str,
        by_path: &HashMap<&str, &Instance>,
        children_map: &HashMap<&str, Vec<&str>>,
    ) -> ProbeTreeNode {
        let inst = by_path[path];
        let children = children_map
            .get(path)
            .map(|paths| {
                paths
                    .iter()
                    .map(|p| build_node(p, by_path, children_map))
                    .collect()
            })
            .unwrap_or_default();
        ProbeTreeNode {
            node_id: path.to_owned(),
            instance_path: path.to_owned(),
            project_id: inst.project_id.clone(),
            kind: inst.kind.clone(),
            probes: inst.probes.clone(),
            children,
        }
    }
    build_node("", &by_path, &children_map)
}

fn compile_plan(tree: &Tree) -> Result<InstancePlan> {
    let effective = compute_effective(tree)?;
    let mut instances = Vec::with_capacity(tree.nodes.len());
    let mut modules = BTreeMap::new();
    let mut clock_map: BTreeMap<String, f64> = BTreeMap::new();

    for (slot, ((path, source), eff)) in tree.nodes.iter().zip(effective.into_values()).enumerate()
    {
        let doc = &tree.templates[source];
        let mut errors = Diagnostics::default();
        if let Some(module) = doc.get("module") {
            if !module.is_object() {
                errors.push("field.object", "/module", "Expected an object");
            } else {
                let id = nonblank(&module["moduleId"]).unwrap_or_default();
                if id.is_empty() {
                    errors.push(
                        "field.required",
                        "/module/moduleId",
                        "Expected a nonempty string",
                    );
                }
                if let Some(reentrant) = module["reentrant"].as_bool() {
                    if let Some((first, allowed)) =
                        modules.insert(id.to_owned(), (path.as_str(), reentrant))
                        && !(allowed && reentrant)
                    {
                        errors.push(
                            "module.nonReentrant",
                            "/module/moduleId",
                            format!(
                                "Non-reentrant module {id:?} already used by instance {first:?}"
                            ),
                        );
                    }
                } else {
                    errors.push(
                        "module.reentrant",
                        "/module/reentrant",
                        "Expected a boolean",
                    );
                }
            }
        }
        let probes = parse_probes(doc, path, &mut errors);
        locate_diagnostics(errors, path, source).check()?;

        for clock in doc["clocks"].as_array().into_iter().flatten() {
            if let (Some(cid), Some(period)) = (clock["clockId"].as_str(), clock["period"].as_f64())
                && period.is_finite()
                && period > 0.0
            {
                clock_map.entry(cid.to_owned()).or_insert(period);
            }
        }

        let mut ports: Vec<String> = doc["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["portId"].as_str().map(str::to_owned))
            .collect();
        ports.sort_unstable();

        instances.push(Instance {
            slot,
            path: path.clone(),
            source: source.clone(),
            project_id: doc["projectId"].as_str().unwrap_or_default().to_owned(),
            kind: doc["kind"].as_str().unwrap_or_default().to_owned(),
            effective: eff,
            ports,
            probes,
        });
    }

    let mut connections = Vec::new();
    for owner in &instances {
        let resolve_end = |end: &Value| -> Result<Endpoint> {
            let id = end["instanceId"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Missing instanceId"))?;
            let instance = if id == "self" {
                owner.slot
            } else {
                let target_path = if owner.path.is_empty() {
                    id.to_owned()
                } else {
                    format!("{}/{id}", owner.path)
                };
                instances
                    .binary_search_by(|inst| inst.path.cmp(&target_path))
                    .map_err(|_| anyhow::anyhow!("Missing instance slot {target_path}"))?
            };
            let port_id = end["portId"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Missing portId"))?;
            let port = instances[instance]
                .ports
                .binary_search_by(|p| p.as_str().cmp(port_id))
                .map_err(|_| anyhow::anyhow!("Missing port slot {port_id}"))?;
            Ok(Endpoint { instance, port })
        };
        for edge in tree.templates[&owner.source]["connections"]
            .as_array()
            .into_iter()
            .flatten()
        {
            connections.push(Connection {
                owner: owner.slot,
                from: resolve_end(&edge["from"])?,
                to: resolve_end(&edge["to"])?,
            });
        }
    }
    connections.sort_unstable();

    let clocks = clock_map
        .into_iter()
        .map(|(clock_id, period)| ClockPlan { clock_id, period })
        .collect();
    let probe_tree = build_probe_tree(tree, &instances);

    // Build view-stripped canonical model for digest (identical to frozen model).
    let content_digest = model_digest_from_tree(tree);

    Ok(InstancePlan {
        instances,
        connections,
        clocks,
        probe_tree,
        content_digest,
    })
}

fn model_digest_from_tree(tree: &Tree) -> String {
    let mut model = without_view(tree.templates[""].clone());
    if is_tree(&model) {
        let templates: serde_json::Map<String, Value> = tree
            .templates
            .iter()
            .filter(|(k, _)| !k.is_empty())
            .map(|(k, v)| (k.clone(), without_view(v.clone())))
            .collect();
        model["templates"] = Value::Object(templates);
    }
    let resources = collect_declared_resources(&model);
    sha256(canonical_json(&json!({ "model": model, "resources": resources })).as_bytes())
}

fn collect_declared_resources(model: &Value) -> Vec<Value> {
    let mut items = model["resources"].as_array().cloned().unwrap_or_default();
    if let Some(templates) = model["templates"].as_object() {
        for (name, doc) in templates {
            let base = name.rsplit_once('/').map(|(b, _)| b);
            for entry in doc["resources"].as_array().into_iter().flatten() {
                let mut item = entry.clone();
                if let Some(base) = base
                    && let Some(rel) = entry["relativePath"].as_str()
                {
                    item["relativePath"] = json!(format!("{base}/{rel}"));
                }
                items.push(item);
            }
        }
    }
    items
}

fn resolve_entry_redirect(input: &Project) -> Result<(PathBuf, Project, bool)> {
    let abs_entry = std::path::absolute(&input.source)?;
    let base = abs_entry
        .parent()
        .ok_or_else(|| Diagnostics::one("reference.invalid", "", "Missing project directory"))?;
    let Some(link) = input.document.get("experimentRoot") else {
        return Ok((abs_entry, input.clone(), false));
    };

    let mut errors = Diagnostics::default();
    let ext = input
        .source
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    check_header(&input.document, ext, true, &mut errors);
    errors.check()?;

    let keys = [
        "schemaVersion",
        "interfaceVersion",
        "projectId",
        "kind",
        "ports",
        "view",
        "experimentRoot",
    ];
    if !input.document["ports"]
        .as_array()
        .is_some_and(Vec::is_empty)
        || !input
            .document
            .as_object()
            .is_some_and(|m| m.keys().all(|k| keys.contains(&k.as_str())))
        || link.as_object().is_none_or(|m| m.len() != 3)
    {
        return Err(Diagnostics::one(
            "reference.invalid",
            "/experimentRoot",
            "Entry must only select a project, not declare solver inputs",
        )
        .into());
    }
    let relative = link["relativePath"]
        .as_str()
        .ok_or_else(|| {
            Diagnostics::one(
                "reference.invalid",
                "/experimentRoot/relativePath",
                "Expected a project path",
            )
        })?
        .replace('\\', "/");
    if !relative.ends_with(".ddec") && !relative.ends_with(".ddea") {
        return Err(Diagnostics::one(
            "reference.invalid",
            "/experimentRoot/relativePath",
            "Expected a project file",
        )
        .into());
    }
    let doc = read_template(base, &relative)?;
    for (key, expected) in [
        ("projectId", "targetProjectId"),
        ("interfaceVersion", "interfaceVersion"),
    ] {
        if !link[expected].is_string() || link[expected] != doc[key] {
            return Err(Diagnostics::one(
                "reference.invalid",
                format!("/experimentRoot/{expected}"),
                "Experiment identity or interface mismatch",
            )
            .into());
        }
    }
    let target_source = std::path::absolute(base.join(&relative))?;
    Ok((
        abs_entry,
        Project {
            source: target_source,
            document: doc,
        },
        true,
    ))
}

fn template_digest(doc: &Value) -> String {
    sha256(canonical_json(&without_view(doc.clone())).as_bytes())
}

fn resolve_internal(project: &Project, allow_unsupported_version: bool) -> Result<ResolvedTree> {
    let (entry_path, effective_proj, redirected) = resolve_entry_redirect(project)?;
    let root_path = std::path::absolute(&effective_proj.source)?;
    let base = root_path.parent().unwrap_or_else(|| Path::new(""));
    let doc = &effective_proj.document;

    check_reserved(doc)?;
    let (tree, warnings) = expand_tree(doc, |name| read_template(base, name))?;
    if !allow_unsupported_version && !warnings.is_empty() {
        return Err(Diagnostics(warnings).into());
    }
    let plan = compile_plan(&tree)?;
    let known_digests = tree
        .templates
        .iter()
        .map(|(k, v)| (k.clone(), template_digest(v)))
        .collect();

    Ok(ResolvedTree {
        root_path,
        entry_path,
        redirected_from_entry: redirected,
        inspect_only: !warnings.is_empty(),
        templates: tree.templates,
        nodes: tree.nodes,
        plan,
        known_digests,
        diagnostics: warnings,
    })
}

/// Strictly validate and resolve a project tree (fails on `version.unsupported`).
pub fn resolve_project_tree(project: &Project) -> Result<ResolvedTree> {
    resolve_internal(project, false)
}

/// Resolve a project tree for inspection (allows `version.unsupported` and marks `inspect_only = true`).
pub fn inspect_project_tree(project: &Project) -> Result<ResolvedTree> {
    resolve_internal(project, true)
}

pub fn normalize_run_plan(project: &Project) -> Result<InstancePlan> {
    Ok(resolve_project_tree(project)?.plan)
}

pub fn compute_known_digests(root_path: &Path, doc: &Value) -> Result<BTreeMap<String, String>> {
    let proj = Project {
        source: root_path.to_path_buf(),
        document: doc.clone(),
    };
    Ok(inspect_project_tree(&proj)?.known_digests)
}

/// Freeze a validated single project or composite tree, stripping `view` from root and all templates.
pub fn lock_tree_snapshot(project: &Project) -> Result<Snapshot> {
    let resolved = resolve_project_tree(project)?;
    let root = resolved.root_path.parent().unwrap_or_else(|| Path::new(""));
    let mut model = without_view(resolved.templates[""].clone());
    if is_tree(&model) {
        let templates: serde_json::Map<String, Value> = resolved
            .templates
            .iter()
            .filter(|(k, _)| !k.is_empty())
            .map(|(k, v)| (k.clone(), without_view(v.clone())))
            .collect();
        model["templates"] = Value::Object(templates);
    }

    let mut errors = Diagnostics::default();
    let mut resources = Vec::new();
    let items = collect_declared_resources(&model);
    for (i, item) in items.iter().enumerate() {
        let path = format!("/resources/{i}");
        let Some(rel) = item["relativePath"].as_str() else {
            errors.push(
                "resource.path",
                format!("{path}/relativePath"),
                "Expected a relativePath",
            );
            continue;
        };
        let expected = item.get("sha256").and_then(|v| v.as_str());
        let hash = read_checked_file(
            root,
            rel,
            &format!("{path}/relativePath"),
            expected,
            "resource.path",
            &mut errors,
            None,
        );
        resources.push(json!({
            "relativePath": rel,
            "sha256": hash,
            "restricted": item["restricted"].as_bool().unwrap_or(false)
        }));
    }
    errors.check()?;
    let resources = Value::Array(resources);
    let digest =
        sha256(canonical_json(&json!({ "model": model, "resources": resources })).as_bytes());
    Ok(json!({
        "model": model,
        "resources": resources,
        "digest": digest
    }))
}

pub use lock_tree_snapshot as freeze_tree_snapshot;

pub fn prepare_tree_entry(source: impl AsRef<Path>) -> Result<(PathBuf, Snapshot)> {
    let project = crate::read_project(std::path::absolute(source)?)?;
    prepare_tree_input(&project)
}

pub fn prepare_tree_input(input: &Project) -> Result<(PathBuf, Snapshot)> {
    let (_, effective_proj, _) = resolve_entry_redirect(input)?;
    let abs = std::path::absolute(&effective_proj.source)?;
    let base = abs
        .parent()
        .ok_or_else(|| Diagnostics::one("reference.invalid", "", "Missing project directory"))?
        .to_path_buf();
    let snap = lock_tree_snapshot(&effective_proj)?;
    Ok((base, snap))
}

pub fn verify_tree_snapshot(stored: &Snapshot, root: impl AsRef<Path>) -> Result<Snapshot> {
    let model = &stored["model"];
    if !model.is_object() || !stored["resources"].is_array() || !stored["digest"].is_string() {
        return Err(Diagnostics::one("snapshot.schema", "", "Malformed snapshot").into());
    }
    if model.get("view").is_some() {
        return Err(Diagnostics::one("snapshot.schema", "/model/view", "Unexpected view").into());
    }
    let expected = sha256(
        canonical_json(&json!({
            "model": model,
            "resources": stored["resources"]
        }))
        .as_bytes(),
    );
    if stored["digest"].as_str() != Some(expected.as_str()) {
        return Err(Diagnostics::one(
            "snapshot.digest",
            "/digest",
            "Snapshot content digest mismatch",
        )
        .into());
    }
    let mut errors = Diagnostics::default();
    for (i, item) in stored["resources"].as_array().unwrap().iter().enumerate() {
        let path = format!("/resources/{i}");
        let Some(rel) = item["relativePath"].as_str() else {
            errors.push(
                "resource.path",
                format!("{path}/relativePath"),
                "Missing relativePath",
            );
            continue;
        };
        let sha = item["sha256"].as_str();
        read_checked_file(
            root.as_ref(),
            rel,
            &format!("{path}/relativePath"),
            sha,
            "resource.path",
            &mut errors,
            None,
        );
    }
    errors.check()?;
    Ok(stored.clone())
}

/// Compare referenced templates on disk against `known_digests` and `current_doc`,
/// flagging non-breaking migrations vs breaking port/override contract failures.
pub fn diff_project_tree(
    known_digests: &BTreeMap<String, String>,
    root_path: &Path,
    current_doc: &Value,
) -> ExternalDiffReport {
    let base = if root_path.is_file() || root_path.extension().is_some() {
        root_path.parent().unwrap_or_else(|| Path::new(""))
    } else {
        root_path
    };

    let mut report = ExternalDiffReport::default();

    // Recursively expand reachable templates from `current_doc` with cycle & bound protection.
    struct DiffFrame {
        path: String,
        source: String,
        project_id: String,
        next: usize,
    }

    let mut templates: BTreeMap<String, Value> =
        BTreeMap::from([(String::new(), current_doc.clone())]);
    let mut nodes: BTreeMap<String, String> = BTreeMap::from([(String::new(), String::new())]);
    let mut node_children: HashMap<String, HashMap<String, (String, String)>> = HashMap::new();
    let mut failed_sources: BTreeSet<String> = BTreeSet::new();
    let mut cycle_sources: BTreeSet<String> = BTreeSet::new();
    let mut inst_overrides: Vec<(String, String, String, Value)> = Vec::new();
    let mut path_override_checks: Vec<(String, String, Value)> = Vec::new();

    let root_pid = current_doc["projectId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let mut stack = vec![DiffFrame {
        path: String::new(),
        source: String::new(),
        project_id: root_pid,
        next: 0,
    }];

    while let Some(parent) = stack.last_mut() {
        let i = parent.next;
        let parent_path = parent.path.clone();
        let parent_source = parent.source.clone();
        let inst_opt = templates[&parent_source]["instances"].get(i).cloned();
        let Some(inst) = inst_opt else {
            // Collect pathOverrides declared on this parent node for later parameter checks.
            if let Some(po_arr) = templates[&parent_source]["pathOverrides"].as_array() {
                for (po_idx, po) in po_arr.iter().enumerate() {
                    if let Some(rel_p) = po["path"].as_str() {
                        let full_target = if parent_path.is_empty() {
                            rel_p.to_owned()
                        } else {
                            format!("{parent_path}/{rel_p}")
                        };
                        path_override_checks.push((
                            format!("{parent_path}/pathOverrides/{po_idx}"),
                            full_target,
                            po.clone(),
                        ));
                    }
                }
            }
            stack.pop();
            continue;
        };
        parent.next += 1;

        let id = inst["instanceId"].as_str().unwrap_or_default().to_owned();
        let name = inst["relativePath"]
            .as_str()
            .unwrap_or_default()
            .replace('\\', "/");
        if id.is_empty() || name.is_empty() {
            continue;
        }
        let child_path = if parent_path.is_empty() {
            id.clone()
        } else {
            format!("{parent_path}/{id}")
        };
        let source = match parent_source.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{name}"),
            None => name,
        };

        if stack.len() > MAX_DEPTH || nodes.len() >= MAX_INSTANCES {
            continue;
        }

        if failed_sources.contains(&source) {
            continue;
        }
        if !templates.contains_key(&source) {
            match read_template(base, &source) {
                Ok(doc) => {
                    let disk_digest = template_digest(&doc);
                    if known_digests
                        .get(&source)
                        .is_some_and(|known| known != &disk_digest)
                    {
                        report.has_changes = true;
                    }
                    templates.insert(source.clone(), doc);
                }
                Err(e) => {
                    failed_sources.insert(source.clone());
                    report.has_changes = true;
                    report.breaking = true;
                    report.items.push(ExternalDiffItem {
                        source: source.clone(),
                        project_id: inst["targetProjectId"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        kind: String::new(),
                        change_type: "missing_or_invalid".into(),
                        breaking: true,
                        code: "reference.read".into(),
                        message: format!("Failed to read referenced template {source}: {e}"),
                        migratable: false,
                        affected_connections: Vec::new(),
                    });
                    continue;
                }
            }
        }

        let doc = &templates[&source];
        let project_id = doc["projectId"].as_str().unwrap_or_default().to_owned();
        if stack.iter().any(|frame| {
            frame.source == source || (!project_id.is_empty() && frame.project_id == project_id)
        }) {
            if cycle_sources.insert(source.clone()) {
                let mut chain: Vec<_> = stack.iter().map(|f| f.project_id.as_str()).collect();
                chain.push(&project_id);
                report.has_changes = true;
                report.breaking = true;
                report.items.push(ExternalDiffItem {
                    source: source.clone(),
                    project_id: project_id.clone(),
                    kind: doc["kind"].as_str().unwrap_or_default().to_owned(),
                    change_type: "cycle".into(),
                    breaking: true,
                    code: "reference.cycle".into(),
                    message: chain.join(" -> "),
                    migratable: false,
                    affected_connections: Vec::new(),
                });
            }
            continue;
        }

        nodes.insert(child_path.clone(), source.clone());
        node_children
            .entry(parent_path.clone())
            .or_default()
            .insert(id.clone(), (child_path.clone(), source.clone()));
        inst_overrides.push((parent_path, id, source.clone(), inst));

        stack.push(DiffFrame {
            path: child_path,
            source,
            project_id,
            next: 0,
        });
    }

    // Build port maps for all loaded templates (including root "").
    let mut ports_by_source: BTreeMap<String, HashMap<String, PortInfo>> = BTreeMap::new();
    for (src, doc) in &templates {
        let mut local = Diagnostics::default();
        let (_, ports) = validate_declarations_and_ports(doc, &mut local);
        ports_by_source.insert(src.clone(), ports);
    }

    let mut per_source_breaking: BTreeMap<String, Vec<AffectedConnection>> = BTreeMap::new();

    // Check connections at every parent level in the expanded tree.
    for (owner_path, owner_source) in &nodes {
        let owner_doc = &templates[owner_source];
        let children_map = node_children.get(owner_path);
        for (idx, edge) in owner_doc["connections"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let from_inst = edge["from"]["instanceId"].as_str().unwrap_or_default();
            let from_port = edge["from"]["portId"].as_str().unwrap_or_default();
            let to_inst = edge["to"]["instanceId"].as_str().unwrap_or_default();
            let to_port = edge["to"]["portId"].as_str().unwrap_or_default();

            let lookup_port =
                |inst: &str, pid: &str| -> Option<(Option<String>, Option<PortInfo>)> {
                    if inst == "self" {
                        let src_opt = if owner_source.is_empty() {
                            None
                        } else {
                            Some(owner_source.clone())
                        };
                        Some((src_opt, ports_by_source[owner_source].get(pid).cloned()))
                    } else if let Some((_, child_src)) = children_map.and_then(|m| m.get(inst)) {
                        ports_by_source
                            .get(child_src)
                            .map(|pm| (Some(child_src.clone()), pm.get(pid).cloned()))
                    } else {
                        None
                    }
                };

            let Some((from_src, from_p)) = lookup_port(from_inst, from_port) else {
                continue;
            };
            let Some((to_src, to_p)) = lookup_port(to_inst, to_port) else {
                continue;
            };

            let mut reasons = Vec::new();
            let mut offending_sources = Vec::new();
            if from_p.is_none() {
                reasons.push(format!("Missing source port {from_inst}:{from_port}"));
                if let Some(s) = &from_src {
                    offending_sources.push(s.clone());
                }
            }
            if to_p.is_none() {
                reasons.push(format!("Missing target port {to_inst}:{to_port}"));
                if let Some(s) = &to_src {
                    offending_sources.push(s.clone());
                }
            }
            if let (Some(fp), Some(tp)) = (&from_p, &to_p) {
                if fp.kind != "physical" && fp.direction != "output" {
                    reasons.push(format!(
                        "Port {from_inst}:{from_port} direction is {}, expected output",
                        fp.direction
                    ));
                    if let Some(s) = &from_src {
                        offending_sources.push(s.clone());
                    }
                }
                if tp.kind != "physical" && tp.direction != "input" {
                    reasons.push(format!(
                        "Port {to_inst}:{to_port} direction is {}, expected input",
                        tp.direction
                    ));
                    if let Some(s) = &to_src {
                        offending_sources.push(s.clone());
                    }
                }
                if fp.kind != tp.kind {
                    reasons.push(format!("Kind mismatch: {} vs {}", fp.kind, tp.kind));
                }
                if fp.dtype != tp.dtype {
                    reasons.push(format!("Dtype mismatch: {} vs {}", fp.dtype, tp.dtype));
                }
                if fp.width != tp.width {
                    reasons.push(format!("Width mismatch: {} vs {}", fp.width, tp.width));
                }
                if fp.unit != tp.unit {
                    reasons.push(format!("Unit mismatch: {} vs {}", fp.unit, tp.unit));
                }
                if fp.clock_id != tp.clock_id
                    || (fp.clock_period - tp.clock_period).abs() > 1e-15 * fp.clock_period.max(1.0)
                {
                    reasons.push(format!(
                        "Clock mismatch: {} ({}) vs {} ({})",
                        fp.clock_id, fp.clock_period, tp.clock_id, tp.clock_period
                    ));
                }
                if !reasons.is_empty() && offending_sources.is_empty() {
                    if let Some(s) = &from_src
                        && known_digests
                            .get(s)
                            .is_some_and(|k| k != &template_digest(&templates[s]))
                    {
                        offending_sources.push(s.clone());
                    }
                    if let Some(s) = &to_src
                        && known_digests
                            .get(s)
                            .is_some_and(|k| k != &template_digest(&templates[s]))
                    {
                        offending_sources.push(s.clone());
                    }
                    if offending_sources.is_empty()
                        && let Some(s) = to_src.or(from_src)
                    {
                        offending_sources.push(s);
                    }
                }
            }

            if !reasons.is_empty() {
                let affected = AffectedConnection {
                    owner_path: owner_path.clone(),
                    index: idx,
                    from_instance: from_inst.to_owned(),
                    from_port: from_port.to_owned(),
                    to_instance: to_inst.to_owned(),
                    to_port: to_port.to_owned(),
                    reason: reasons.join("; "),
                };
                report.has_changes = true;
                report.breaking = true;
                report.affected_connections.push(affected.clone());
                for src in offending_sources {
                    per_source_breaking
                        .entry(src)
                        .or_default()
                        .push(affected.clone());
                }
            }
        }
    }

    // Check parameter overrides (both instances[] and pathOverrides[]) against updated templates.
    let mut param_breaking_sources: BTreeMap<String, String> = BTreeMap::new();
    for (owner_path, id, src, inst) in &inst_overrides {
        let Some(doc) = templates.get(src) else {
            continue;
        };
        let mut eff = Effective {
            parameters: BTreeMap::new(),
            fidelity: "L1".into(),
        };
        let target_label = if owner_path.is_empty() {
            id.clone()
        } else {
            format!("{owner_path}/{id}")
        };
        match parse_parameters(doc) {
            Ok(params) => {
                if let Err(e) = apply_override(
                    inst,
                    &format!("/instances/{id}"),
                    &target_label,
                    &params,
                    &mut eff,
                ) {
                    param_breaking_sources.insert(src.clone(), e.to_string());
                }
            }
            Err(e) => {
                param_breaking_sources.insert(src.clone(), e.to_string());
            }
        }
    }
    for (at, target_path, po) in &path_override_checks {
        let Some(src) = nodes.get(target_path) else {
            continue;
        };
        if src.is_empty() {
            continue;
        }
        let doc = &templates[src];
        let mut eff = Effective {
            parameters: BTreeMap::new(),
            fidelity: "L1".into(),
        };
        if let Ok(params) = parse_parameters(doc)
            && let Err(e) = apply_override(po, at, target_path, &params, &mut eff)
        {
            param_breaking_sources.insert(src.clone(), e.to_string());
        }
    }

    for (rel, doc) in templates.iter().filter(|(k, _)| !k.is_empty()) {
        if cycle_sources.contains(rel) {
            continue;
        }
        let disk_digest = template_digest(doc);
        let digest_changed = known_digests.get(rel).is_some_and(|k| k != &disk_digest);
        let project_id = doc["projectId"].as_str().unwrap_or_default().to_owned();
        let kind = doc["kind"].as_str().unwrap_or_default().to_owned();

        if let Some(affected) = per_source_breaking.remove(rel) {
            report.items.push(ExternalDiffItem {
                source: rel.clone(),
                project_id,
                kind,
                change_type: "port_breaking".into(),
                breaking: true,
                code: "reference.port_breaking".into(),
                message: format!(
                    "Breaking port contract change in {rel} affects {} connection(s)",
                    affected.len()
                ),
                migratable: false,
                affected_connections: affected,
            });
        } else if let Some(msg) = param_breaking_sources.get(rel) {
            report.has_changes = true;
            report.breaking = true;
            report.items.push(ExternalDiffItem {
                source: rel.clone(),
                project_id,
                kind,
                change_type: "parameter_breaking".into(),
                breaking: true,
                code: "reference.parameter_breaking".into(),
                message: msg.clone(),
                migratable: false,
                affected_connections: Vec::new(),
            });
        } else if digest_changed {
            report.items.push(ExternalDiffItem {
                source: rel.clone(),
                project_id,
                kind,
                change_type: "advisory".into(),
                breaking: false,
                code: "reference.changed".into(),
                message: format!(
                    "Referenced template {rel} changed on disk (non-breaking / migratable)"
                ),
                migratable: true,
                affected_connections: Vec::new(),
            });
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_json(path: &Path, val: &Value) {
        fs::write(path, serde_json::to_string_pretty(val).unwrap()).unwrap();
    }

    fn base_control(id: &str) -> Value {
        json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": id,
            "kind": "control",
            "clocks": [{"clockId": "pwm", "period": 1e-5}],
            "parameters": [
                {"parameterId": "kp", "default": 0.01, "min": 0.0, "max": 1.0, "unit": "1", "visible": true, "structural": false},
                {"parameterId": "ki", "default": 10.0, "min": 0.0, "max": 100.0, "unit": "1", "visible": true, "structural": false},
                {"parameterId": "secret", "default": 1.0, "unit": "1", "visible": false}
            ],
            "ports": [
                {"portId": "vout", "name": "Vout", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm"},
                {"portId": "duty", "name": "Duty", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": ["vout"]}
            ],
            "probes": [
                {"probeId": "p_duty", "name": "Duty Command", "unit": "1", "dtype": "double", "policy": "commit", "side": "right"}
            ],
            "components": [
                {"id": "PI1", "type": "PI", "kp": 0.01, "ki": 10.0}
            ]
        })
    }

    fn base_buck_root(
        instances: Value,
        connections: Value,
        path_overrides: Option<Value>,
    ) -> Value {
        let mut doc = json!({
            "schemaVersion": "1.0",
            "interfaceVersion": "1.0",
            "projectId": "buck-coupled",
            "kind": "circuit",
            "clocks": [{"clockId": "pwm", "period": 1e-5}],
            "ports": [
                {"portId": "duty", "name": "Duty", "direction": "input", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm"},
                {"portId": "vout", "name": "Vout", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "V", "clockId": "pwm", "directInputs": []}
            ],
            "instances": instances,
            "connections": connections,
            "components": [
                {"id": "Vin", "type": "Voltage", "p": "in", "n": "0", "value": 24},
                {"id": "Q1", "type": "Switch", "p": "in", "n": "sw", "drive": "duty"},
                {"id": "D1", "type": "Diode", "p": "0", "n": "sw"},
                {"id": "L1", "type": "L", "p": "sw", "n": "out", "value": 1e-4, "initialCurrent": 1},
                {"id": "C1", "type": "C", "p": "out", "n": "0", "value": 220e-6, "initialVoltage": 12},
                {"id": "load", "type": "R", "p": "out", "n": "0", "value": 12}
            ],
            "probes": [
                {"probeId": "p_vout", "name": "Output Voltage", "unit": "V", "dtype": "double", "policy": "commit", "side": "left"}
            ],
            "experiment": {
                "endTime": 0.02,
                "switchFrequency": 100000,
                "workload": {"kind": "buck-g1", "mode": "pi"}
            }
        });
        if let Some(po) = path_overrides {
            doc["pathOverrides"] = po;
        }
        doc
    }

    #[test]
    fn sibling_reuse_overrides_view_isolation_and_probe_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let ctrl = base_control("buck-pi");
        write_json(&dir.join("buck_pi.ddea"), &ctrl);

        let root_doc = base_buck_root(
            json!([
                {"instanceId": "left", "targetProjectId": "buck-pi", "relativePath": "buck_pi.ddea", "interfaceVersion": "1.0", "fidelity": "L0", "overrides": {"kp": 0.02}},
                {"instanceId": "right", "targetProjectId": "buck-pi", "relativePath": "buck_pi.ddea", "interfaceVersion": "1.0", "fidelity": "L1", "overrides": {"kp": 0.05}}
            ]),
            json!([
                {"from": {"instanceId": "self", "portId": "vout"}, "to": {"instanceId": "left", "portId": "vout"}},
                {"from": {"instanceId": "left", "portId": "duty"}, "to": {"instanceId": "self", "portId": "duty"}}
            ]),
            Some(json!([{"path": "left", "overrides": {"kp": 0.03}}])),
        );
        let root_path = dir.join("buck_coupled.ddec");
        write_json(&root_path, &root_doc);

        let mut proj = Project {
            source: root_path.clone(),
            document: root_doc.clone(),
        };
        let resolved1 = resolve_project_tree(&proj).unwrap();
        assert_eq!(resolved1.plan.instances.len(), 3);
        assert_eq!(resolved1.plan.instances[1].path, "left");
        assert_eq!(resolved1.plan.instances[1].effective.parameters["kp"], 0.03);
        assert_eq!(resolved1.plan.instances[1].effective.fidelity, "L0");
        assert_eq!(resolved1.plan.instances[2].path, "right");
        assert_eq!(resolved1.plan.instances[2].effective.parameters["kp"], 0.05);
        assert_eq!(resolved1.plan.instances[1].probes[0].key, "left/p_duty");
        assert_eq!(resolved1.plan.instances[2].probes[0].key, "right/p_duty");

        // View isolation: changing view does not change digest.
        let snap1 = lock_tree_snapshot(&proj).unwrap();
        proj.document["view"] = json!({"pan": [100, 200], "zoom": 2.5});
        let snap2 = lock_tree_snapshot(&proj).unwrap();
        assert_eq!(snap1["digest"], snap2["digest"]);
        assert_eq!(
            resolve_project_tree(&proj).unwrap().plan.content_digest,
            resolved1.plan.content_digest
        );

        // Probe rename in template preserves persistent key.
        let mut renamed_ctrl = ctrl.clone();
        renamed_ctrl["probes"][0]["name"] = json!("Renamed Duty");
        write_json(&dir.join("buck_pi.ddea"), &renamed_ctrl);
        let resolved2 = resolve_project_tree(&proj).unwrap();
        assert_eq!(resolved2.plan.instances[1].probes[0].key, "left/p_duty");
        assert_eq!(resolved2.plan.instances[1].probes[0].name, "Renamed Duty");
    }

    #[test]
    fn cycle_detection_reports_project_id_chain() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let a = json!({
            "schemaVersion": "1.0", "interfaceVersion": "1.0", "projectId": "proj-a", "kind": "circuit", "ports": [],
            "instances": [{"instanceId": "b", "targetProjectId": "proj-b", "relativePath": "b.ddea", "interfaceVersion": "1.0"}]
        });
        let b = json!({
            "schemaVersion": "1.0", "interfaceVersion": "1.0", "projectId": "proj-b", "kind": "control", "ports": [],
            "instances": [{"instanceId": "a", "targetProjectId": "proj-a", "relativePath": "a.ddec", "interfaceVersion": "1.0"}]
        });
        write_json(&dir.join("a.ddec"), &a);
        write_json(&dir.join("b.ddea"), &b);
        let err = resolve_project_tree(&Project {
            source: dir.join("a.ddec"),
            document: a,
        })
        .unwrap_err()
        .downcast::<Diagnostics>()
        .unwrap();
        assert_eq!(err.0[0].code, "reference.cycle");
        assert!(err.0[0].message.contains("proj-a -> proj-b -> proj-a"));
    }

    #[test]
    fn l2_rejected_and_dual_entry_equivalence() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_json(&dir.join("buck_pi.ddea"), &base_control("buck-pi"));
        let mut root_doc = base_buck_root(
            json!([{"instanceId": "ctrl_pi", "targetProjectId": "buck-pi", "relativePath": "buck_pi.ddea", "interfaceVersion": "1.0", "fidelity": "L2"}]),
            json!([]),
            None,
        );
        write_json(&dir.join("buck_coupled.ddec"), &root_doc);
        let err = resolve_project_tree(&Project {
            source: dir.join("buck_coupled.ddec"),
            document: root_doc.clone(),
        })
        .unwrap_err()
        .downcast::<Diagnostics>()
        .unwrap();
        assert_eq!(err.0[0].code, "fidelity.unavailable");

        root_doc["instances"][0]["fidelity"] = json!("L1");
        write_json(&dir.join("buck_coupled.ddec"), &root_doc);
        let entry_doc = json!({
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
        write_json(&dir.join("buck_control_entry.ddea"), &entry_doc);

        let plan_circuit = normalize_run_plan(&Project {
            source: dir.join("buck_coupled.ddec"),
            document: root_doc,
        })
        .unwrap();
        let plan_control = normalize_run_plan(&Project {
            source: dir.join("buck_control_entry.ddea"),
            document: entry_doc,
        })
        .unwrap();
        assert_eq!(plan_circuit, plan_control);
    }

    #[test]
    fn external_diff_detects_breaking_port_and_non_breaking_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut ctrl = base_control("buck-pi");
        write_json(&dir.join("buck_pi.ddea"), &ctrl);
        let root_doc = base_buck_root(
            json!([{"instanceId": "ctrl_pi", "targetProjectId": "buck-pi", "relativePath": "buck_pi.ddea", "interfaceVersion": "1.0"}]),
            json!([
                {"from": {"instanceId": "self", "portId": "vout"}, "to": {"instanceId": "ctrl_pi", "portId": "vout"}},
                {"from": {"instanceId": "ctrl_pi", "portId": "duty"}, "to": {"instanceId": "self", "portId": "duty"}}
            ]),
            None,
        );
        let root_path = dir.join("buck_coupled.ddec");
        write_json(&root_path, &root_doc);
        let known = compute_known_digests(&root_path, &root_doc).unwrap();
        let clean = diff_project_tree(&known, &root_path, &root_doc);
        assert!(!clean.has_changes && !clean.breaking);

        // Non-breaking: rename probe display name.
        ctrl["probes"][0]["name"] = json!("New Display");
        write_json(&dir.join("buck_pi.ddea"), &ctrl);
        let advisory = diff_project_tree(&known, &root_path, &root_doc);
        assert!(advisory.has_changes && !advisory.breaking);
        assert!(advisory.items[0].migratable);

        // Breaking: delete port `vout`.
        ctrl["ports"] = json!([
            {"portId": "duty", "name": "Duty", "direction": "output", "kind": "signal", "dtype": "double", "width": 1, "unit": "1", "clockId": "pwm", "directInputs": []}
        ]);
        write_json(&dir.join("buck_pi.ddea"), &ctrl);
        let broken = diff_project_tree(&known, &root_path, &root_doc);
        assert!(broken.has_changes && broken.breaking);
        assert_eq!(broken.items[0].code, "reference.port_breaking");
        assert_eq!(broken.affected_connections.len(), 1);
        assert_eq!(broken.affected_connections[0].to_port, "vout");
    }

    #[test]
    fn circuit_netlist_detects_missing_ground_floating_and_voltage_loop() {
        let missing_gnd = json!({
            "kind": "circuit",
            "components": [{"id": "R1", "type": "R", "p": "a", "n": "b", "value": 10}]
        });
        assert!(
            validate_circuit_netlist(&missing_gnd)
                .iter()
                .any(|d| d.code == "circuit.missing_ground")
        );

        let loop_doc = json!({
            "kind": "circuit",
            "components": [
                {"id": "V1", "type": "Voltage", "p": "a", "n": "0", "value": 10},
                {"id": "V2", "type": "Voltage", "p": "a", "n": "0", "value": 12}
            ]
        });
        assert!(
            validate_circuit_netlist(&loop_doc)
                .iter()
                .any(|d| d.code == "circuit.voltage_loop")
        );
    }

    #[test]
    fn validates_override_and_parameter_errors_and_physical_cross_domain() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut ctrl = base_control("buck-pi");
        write_json(&dir.join("buck_pi.ddea"), &ctrl);

        let check_err = |root_doc: Value, expected_code: &str| {
            let err = resolve_project_tree(&Project {
                source: dir.join("root.ddec"),
                document: root_doc,
            })
            .unwrap_err()
            .downcast::<Diagnostics>()
            .unwrap();
            assert_eq!(err.0[0].code, expected_code, "{err}");
        };

        // override.hidden
        check_err(
            base_buck_root(
                json!([{"instanceId": "c", "targetProjectId": "buck-pi", "relativePath": "buck_pi.ddea", "interfaceVersion": "1.0", "overrides": {"secret": 2.0}}]),
                json!([]),
                None,
            ),
            "override.hidden",
        );

        // override.unknown
        check_err(
            base_buck_root(
                json!([{"instanceId": "c", "targetProjectId": "buck-pi", "relativePath": "buck_pi.ddea", "interfaceVersion": "1.0", "overrides": {"nope": 1.0}}]),
                json!([]),
                None,
            ),
            "override.unknown",
        );

        // override.range
        check_err(
            base_buck_root(
                json!([{"instanceId": "c", "targetProjectId": "buck-pi", "relativePath": "buck_pi.ddea", "interfaceVersion": "1.0", "overrides": {"kp": 5.0}}]),
                json!([]),
                None,
            ),
            "override.range",
        );

        // override.empty
        check_err(
            base_buck_root(
                json!([{"instanceId": "c", "targetProjectId": "buck-pi", "relativePath": "buck_pi.ddea", "interfaceVersion": "1.0"}]),
                json!([]),
                Some(json!([{"path": "c"}])),
            ),
            "override.empty",
        );

        // Physical port across child boundary rejected
        ctrl["ports"].as_array_mut().unwrap().push(json!({
            "portId": "sw_term", "name": "SW", "direction": "inout", "kind": "physical", "dtype": "double", "width": 1, "unit": "V", "clockId": "continuous"
        }));
        write_json(&dir.join("buck_pi.ddea"), &ctrl);
        let mut root_phys = base_buck_root(
            json!([{"instanceId": "c", "targetProjectId": "buck-pi", "relativePath": "buck_pi.ddea", "interfaceVersion": "1.0"}]),
            json!([{"from": {"instanceId": "self", "portId": "vout"}, "to": {"instanceId": "c", "portId": "sw_term"}}]),
            None,
        );
        check_err(root_phys.clone(), "connection.physical");

        // inspect_project_tree puts version.unsupported in inspect_only mode
        root_phys["connections"] = json!([]);
        root_phys["schemaVersion"] = json!("2.0");
        let inspected = inspect_project_tree(&Project {
            source: dir.join("root.ddec"),
            document: root_phys,
        })
        .unwrap();
        assert!(inspected.inspect_only);
        assert_eq!(inspected.diagnostics[0].code, "version.unsupported");
    }

    #[test]
    fn enforces_max_depth_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        // Build a chain of depth MAX_DEPTH + 2 (> 64)
        let leaf = json!({
            "schemaVersion": "1.0", "interfaceVersion": "1.0", "projectId": "p_leaf", "kind": "control", "ports": []
        });
        write_json(&dir.join("p_leaf.ddea"), &leaf);
        let mut prev_id = "p_leaf".to_owned();
        let mut prev_file = "p_leaf.ddea".to_owned();
        for idx in (0..=MAX_DEPTH + 1).rev() {
            let pid = format!("p_{idx}");
            let fname = format!("p_{idx}.ddea");
            let doc = json!({
                "schemaVersion": "1.0", "interfaceVersion": "1.0", "projectId": pid, "kind": "control", "ports": [],
                "instances": [{"instanceId": "sub", "targetProjectId": prev_id, "relativePath": prev_file, "interfaceVersion": "1.0"}]
            });
            write_json(&dir.join(&fname), &doc);
            prev_id = pid;
            prev_file = fname;
        }
        let root_path = dir.join(&prev_file);
        let root_doc = crate::read_json(&root_path).unwrap();
        let err = resolve_project_tree(&Project {
            source: root_path,
            document: root_doc,
        })
        .unwrap_err()
        .downcast::<Diagnostics>()
        .unwrap();
        assert_eq!(err.0[0].code, "reference.limit");
    }
}
