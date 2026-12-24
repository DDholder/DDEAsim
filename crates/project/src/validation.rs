use crate::{Diagnostics, Project, Tree};
use anyhow::Result;
use serde_json::Value;
use std::collections::{HashMap, HashSet, hash_map::Entry};

pub fn validate_project(project: &Project) -> Result<()> {
    let ext = project
        .source
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    validate(&project.document, ext).check()
}

/// Validate an embedded project for which the original filename is unavailable.
pub fn validate_model(model: &Value) -> Result<()> {
    model_errors(model).check()
}

pub(crate) fn model_errors(model: &Value) -> Diagnostics {
    validate(
        model,
        if model["kind"] == "control" {
            "ddea"
        } else {
            "ddec"
        },
    )
}

fn nonblank(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.trim_matches([' ', '\t', '\n', '\r']).is_empty())
}

impl Diagnostics {
    pub(crate) fn object(&mut self, value: &Value, path: &str) -> bool {
        if value.is_object() {
            return true;
        }
        self.push("field.object", path, "Expected an object");
        false
    }

    pub(crate) fn text<'a>(
        &mut self,
        obj: &'a Value,
        key: &str,
        path: &str,
        allowed: &[&str],
    ) -> &'a str {
        let Some(value) = nonblank(&obj[key]) else {
            self.push(
                "field.required",
                format!("{path}/{key}"),
                "Expected a nonempty string",
            );
            return "";
        };
        if !allowed.is_empty() && !allowed.contains(&value) {
            self.push(
                "field.invalid",
                format!("{path}/{key}"),
                "Unsupported value",
            );
            return "";
        }
        value
    }

    fn array<'a>(&mut self, obj: &'a Value, key: &str, path: &str, required: bool) -> &'a [Value] {
        if let Some(array) = obj[key].as_array() {
            return array;
        }
        if required || obj.get(key).is_some() {
            self.push("field.array", format!("{path}/{key}"), "Expected an array");
        }
        &[]
    }

    fn version(&mut self, doc: &Value, key: &str) {
        let version = self.text(doc, key, "", &[]);
        if version.is_empty() {
            return;
        }
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
        if !version
            .split_once('.')
            .is_some_and(|(major, minor)| digits(major) && digits(minor))
        {
            self.push("version.invalid", format!("/{key}"), "Expected major.minor");
        } else if !version.starts_with("1.") {
            self.push(
                "version.unsupported",
                format!("/{key}"),
                "Unknown major version; inspection only",
            );
        }
    }

    fn declarations<'a>(&mut self, doc: &'a Value) -> HashMap<&'a str, f64> {
        // The snapshot stage owns resource schema, path checks and all file access.
        let declared: HashSet<_> = doc["resources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| nonblank(&item["relativePath"]))
            .collect();
        let mut ids = HashSet::new();
        for (i, item) in self.array(doc, "components", "", false).iter().enumerate() {
            let path = format!("/components/{i}");
            if !self.object(item, &path) {
                continue;
            }
            let id = self.text(item, "id", &path, &[]);
            if !id.is_empty() && !ids.insert(id) {
                self.push(
                    "component.duplicate",
                    format!("{path}/id"),
                    "Duplicate component ID",
                );
            }
            self.text(item, "type", &path, &[]);
            if let Some(model) = item.get("model")
                && !nonblank(model).is_some_and(|m| declared.contains(m))
            {
                self.push(
                    "component.resource",
                    format!("{path}/model"),
                    "Expected a declared resource relativePath",
                );
            }
        }
        let mut clocks = HashMap::from([("continuous", 0.0)]);
        for (i, item) in self.array(doc, "clocks", "", false).iter().enumerate() {
            let path = format!("/clocks/{i}");
            if !self.object(item, &path) {
                continue;
            }
            let id = self.text(item, "clockId", &path, &[]);
            let period = item["period"].as_f64().unwrap_or_default();
            if !id.is_empty() && clocks.insert(id, period).is_some() {
                self.push(
                    "clock.duplicate",
                    format!("{path}/clockId"),
                    "Duplicate or reserved clock ID",
                );
            }
            if !period.is_finite() || period <= 0.0 {
                self.push(
                    "clock.period",
                    format!("{path}/period"),
                    "Expected a positive period in seconds",
                );
            }
        }
        clocks
    }
}

struct Port<'a> {
    id: &'a str,
    direction: &'a str,
    kind: &'a str,
    dtype: &'a str,
    width: u64,
    unit: &'a str,
    clock: (&'a str, f64),
}

type Ports<'a> = HashMap<&'a str, Port<'a>>;
// Local instance ID -> (absolute instance path, its template's public interface).
type Scope<'a> = HashMap<&'a str, (&'a str, &'a Ports<'a>)>;

pub(crate) fn normalize_unit(unit: &str) -> &str {
    match unit {
        "Ω" | "Ohm" => "ohm",
        unit => unit,
    }
}

pub(crate) const UNITS: &[&str] = &[
    "1", "m", "kg", "s", "A", "K", "mol", "cd", "rad", "sr", "Hz", "N", "Pa", "J", "W", "C", "V",
    "F", "ohm", "S", "Wb", "T", "H", "°C", "lm", "lx", "Bq", "Gy", "Sv", "kat", "rad/s", "m/s",
    "N*m",
];

impl Diagnostics {
    fn port<'a>(
        &mut self,
        item: &'a Value,
        path: &str,
        clocks: &HashMap<&str, f64>,
        ports: &mut Ports<'a>,
    ) {
        if !self.object(item, path) {
            return;
        }
        let id = self.text(item, "portId", path, &[]);
        self.text(item, "name", path, &[]);
        let direction = self.text(item, "direction", path, &["input", "output", "inout"]);
        let kind = self.text(item, "kind", path, &["signal", "trigger", "physical"]);
        let dtype = self.text(
            item,
            "dtype",
            path,
            &["double", "float", "int32_t", "uint8_t"],
        );
        if !direction.is_empty()
            && !kind.is_empty()
            && (direction == "inout") != (kind == "physical")
        {
            self.push(
                "port.direction",
                format!("{path}/direction"),
                "Only physical terminals use inout",
            );
        }
        let width = item["width"].as_u64().unwrap_or_default();
        if width == 0 {
            self.push(
                "port.width",
                format!("{path}/width"),
                "Expected a positive integer",
            );
        }
        let unit = normalize_unit(self.text(item, "unit", path, &[]));
        if !unit.is_empty() && !UNITS.contains(&unit) {
            self.push(
                "port.unit",
                format!("{path}/unit"),
                "Unsupported SI unit; use 1 for dimensionless",
            );
        }
        let clock = self.text(item, "clockId", path, &[]);
        if !clock.is_empty() && !clocks.contains_key(clock) {
            self.push("port.clock", format!("{path}/clockId"), "Unknown clock ID");
        }
        if !id.is_empty() {
            if let Entry::Vacant(entry) = ports.entry(id) {
                entry.insert(Port {
                    id,
                    direction,
                    kind,
                    dtype,
                    width,
                    unit,
                    clock: (clock, clocks.get(clock).copied().unwrap_or_default()),
                });
            } else {
                self.push(
                    "port.duplicate",
                    format!("{path}/portId"),
                    "Duplicate port ID",
                );
            }
        }
    }

    fn dependencies(&mut self, item: &Value, path: &str, ports: &Ports<'_>) {
        let output = item["direction"] == "output";
        let mut seen = HashSet::new();
        for (i, input) in self
            .array(item, "directInputs", path, output)
            .iter()
            .enumerate()
        {
            let id = input.as_str().unwrap_or_default();
            if !output
                || !matches!(ports.get(id), Some(p) if p.direction == "input")
                || !seen.insert(id)
            {
                self.push(
                    "port.dependency",
                    format!("{path}/directInputs/{i}"),
                    "Expected a distinct input port ID on an output",
                );
            }
        }
    }

    fn endpoint<'a>(
        &mut self,
        item: &Value,
        path: &str,
        scope: &Scope<'a>,
        single: bool,
    ) -> Option<(&'a str, &'a Port<'a>)> {
        if !self.object(item, path) {
            return None;
        }
        let instance = self.text(item, "instanceId", path, &[]);
        let id = self.text(item, "portId", path, &[]);
        if instance.is_empty() {
            return None;
        }
        let Some(&(node, ports)) = scope.get(instance) else {
            let (code, message) = if single {
                ("reference.unsupported", "Only self is supported".to_owned())
            } else {
                (
                    "connection.instance",
                    format!("Unknown instance {instance}"),
                )
            };
            self.push(code, format!("{path}/instanceId"), message);
            return None;
        };
        if id.is_empty() {
            return None;
        }
        let Some(port) = ports.get(id) else {
            self.push(
                "connection.port",
                format!("{path}/portId"),
                if single {
                    "Unknown port ID".to_owned()
                } else {
                    format!("Unknown port ID {id} on {instance}")
                },
            );
            return None;
        };
        if instance != "self" && port.kind == "physical" {
            self.push(
                "connection.physical",
                format!("{path}/portId"),
                format!(
                    "Physical terminal {node}:{id} requires explicit conversion across projects"
                ),
            );
        }
        Some((node, port))
    }

    fn connections<'a>(
        &mut self,
        doc: &Value,
        scope: &Scope<'a>,
        driven: &mut HashSet<(&'a str, &'a str)>,
        single: bool,
    ) {
        for (i, edge) in self.array(doc, "connections", "", false).iter().enumerate() {
            let path = format!("/connections/{i}");
            if !self.object(edge, &path) {
                continue;
            }
            let from = self.endpoint(&edge["from"], &format!("{path}/from"), scope, single);
            let to = self.endpoint(&edge["to"], &format!("{path}/to"), scope, single);
            let (Some((source, from)), Some((sink, to))) = (from, to) else {
                continue;
            };
            let before = self.0.len();
            let target = format!("{path}/to/portId");
            if from.kind != "physical" && from.direction != "output" {
                self.push(
                    "connection.direction",
                    format!("{path}/from/portId"),
                    "Expected an output",
                );
            }
            // Physical terminals form nets; only directed ports require a single driver.
            if to.kind != "physical" {
                if to.direction != "input" {
                    self.push("connection.direction", &target, "Expected an input");
                } else if !driven.insert((sink, to.id)) {
                    self.push("connection.drivers", &target, "Input has multiple drivers");
                }
            }
            for (mismatch, code, message) in [
                (from.kind != to.kind, "connection.kind", "Port kinds differ"),
                (
                    from.dtype != to.dtype,
                    "connection.dtype",
                    "Data types differ",
                ),
                (from.width != to.width, "connection.width", "Widths differ"),
                (from.unit != to.unit, "connection.unit", "Units differ"),
                (
                    from.clock != to.clock,
                    "connection.clock",
                    "Clock domains differ",
                ),
            ] {
                if mismatch {
                    self.push(code, &target, message);
                }
            }
            if !single {
                let source = if source.is_empty() { "self" } else { source };
                let sink = if sink.is_empty() { "self" } else { sink };
                for d in &mut self.0[before..] {
                    d.message = format!("{source}:{} -> {sink}:{}: {}", from.id, to.id, d.message);
                }
            }
        }
    }

    fn ports<'a>(&mut self, doc: &'a Value) -> Ports<'a> {
        let clocks = self.declarations(doc);
        let items = self.array(doc, "ports", "", true);
        let mut ports = Ports::new();
        for (i, item) in items.iter().enumerate() {
            self.port(item, &format!("/ports/{i}"), &clocks, &mut ports);
        }
        // Resolve dependencies only after all port declarations, including forward references.
        for (i, item) in items.iter().enumerate() {
            self.dependencies(item, &format!("/ports/{i}"), &ports);
        }
        ports
    }
}

pub(crate) fn header(doc: &Value, ext: &str, single: bool) -> Diagnostics {
    let mut errors = Diagnostics::default();
    if !errors.object(doc, "") {
        return errors;
    }
    errors.version(doc, "schemaVersion");
    errors.version(doc, "interfaceVersion");
    errors.text(doc, "projectId", "", &[]);
    let kind = errors.text(doc, "kind", "", &[]);
    if !kind.is_empty() && !matches!((ext, kind), ("ddec", "circuit") | ("ddea", "control")) {
        errors.push(
            "project.kind",
            "/kind",
            "Expected circuit for .ddec or control for .ddea",
        );
    }
    if !errors.array(doc, "instances", "", false).is_empty() && single {
        errors.push(
            "reference.unsupported",
            "/instances",
            "Only single projects are supported",
        );
    }
    if let Some(experiment) = doc.get("experiment") {
        errors.object(experiment, "/experiment");
    }
    errors
}

fn validate(doc: &Value, ext: &str) -> Diagnostics {
    let mut errors = header(doc, ext, true);
    if doc.is_object() {
        let ports = errors.ports(doc);
        let scope = Scope::from([("self", ("", &ports))]);
        errors.connections(doc, &scope, &mut HashSet::new(), true);
    }
    errors
}

/// Check declarations once per template, but drivers and edges per expanded instance.
pub(crate) fn validate_tree(tree: &Tree) -> Result<()> {
    let mut errors = Diagnostics::default();
    let mut interfaces = HashMap::new();
    let mut scopes = HashMap::<&str, Scope>::new();
    for (path, source) in &tree.nodes {
        interfaces.entry(source).or_insert_with(|| {
            let mut local = Diagnostics::default();
            let ports = local.ports(&tree.templates[source]);
            errors.0.extend(local.located(path, source).0);
            ports
        });
    }
    for (path, source) in &tree.nodes {
        let endpoint = (path.as_str(), &interfaces[source]);
        scopes.entry(path).or_default().insert("self", endpoint);
        if !path.is_empty() {
            let (parent, id) = path.rsplit_once('/').unwrap_or(("", path));
            scopes.entry(parent).or_default().insert(id, endpoint);
        }
    }
    let mut driven = HashSet::new();
    for (path, source) in &tree.nodes {
        let mut local = Diagnostics::default();
        local.connections(
            &tree.templates[source],
            &scopes[path.as_str()],
            &mut driven,
            false,
        );
        errors.0.extend(local.located(path, source).0);
    }
    errors.check()
}
