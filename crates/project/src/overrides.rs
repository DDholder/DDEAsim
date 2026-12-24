//! Resolve only the already expanded tree. No source document is ever patched.
use crate::{
    Diagnostics, Effective, Tree,
    validation::{UNITS, normalize_unit},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

struct Parameter {
    default: f64,
    min: f64,
    max: f64,
    visible: bool,
}

type Parameters<'a> = BTreeMap<&'a str, Parameter>;
type Checked<T> = Result<T, Diagnostics>;

fn array<'a>(doc: &'a Value, key: &str) -> Checked<&'a [Value]> {
    match doc.get(key) {
        None => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(Diagnostics::one(
            "field.array",
            format!("/{key}"),
            "Expected an array",
        )),
    }
}

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty()
        && !matches!(id, "." | "..")
        && !id.contains(['/', '\\'])
        && !id.contains(char::is_control)
}

fn number(value: &Value, pointer: &str) -> Checked<f64> {
    value
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| Diagnostics::one("parameter.number", pointer, "Expected a finite number"))
}

fn parameters(doc: &Value) -> Checked<Parameters<'_>> {
    let mut params = Parameters::new();
    for (i, item) in array(doc, "parameters")?.iter().enumerate() {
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
        let bound = |key: &str, fallback| {
            item.get(key)
                .map_or(Ok(fallback), |v| number(v, &format!("{at}/{key}")))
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
        let default = number(&item["default"], &format!("{at}/default"))?;
        if !(min..=max).contains(&default) {
            return Err(Diagnostics::one(
                "parameter.range",
                format!("{at}/default"),
                format!("Default for {id} is out of range"),
            ));
        }
        let param = Parameter {
            default,
            min,
            max,
            visible: item["visible"] != false,
        };
        if params.insert(id, param).is_some() {
            return Err(Diagnostics::one(
                "parameter.duplicate",
                format!("{at}/parameterId"),
                format!("Duplicate parameter {id}"),
            ));
        }
    }
    Ok(params)
}

fn fidelity<'a>(item: &'a Value, at: &str) -> Checked<Option<&'a str>> {
    let Some(value) = item.get("fidelity") else {
        return Ok(None);
    };
    match value.as_str() {
        Some(level @ ("L0" | "L1")) => Ok(Some(level)),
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

fn apply(
    item: &Value,
    at: &str,
    target: &str,
    params: &Parameters<'_>,
    result: &mut Effective,
) -> Checked<()> {
    if let Some(level) = fidelity(item, at)? {
        result.fidelity = level.to_owned();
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
        let value = number(value, &pointer)?;
        if !(param.min..=param.max).contains(&value) {
            return Err(Diagnostics::one(
                "override.range",
                pointer,
                format!("Parameter {id} on {target} is out of range"),
            ));
        }
        result.parameters.insert(id.clone(), value);
    }
    Ok(())
}

fn resolve<'a>(
    tree: &'a Tree,
    path: &str,
    source: &'a str,
    schemas: &mut BTreeMap<&'a str, Parameters<'a>>,
    results: &mut BTreeMap<String, Effective>,
) -> Checked<()> {
    let doc = &tree.templates[source];
    if let Entry::Vacant(entry) = schemas.entry(source) {
        entry.insert(parameters(doc)?);
    }
    results.insert(
        path.to_owned(),
        Effective {
            parameters: schemas[source]
                .iter()
                .map(|(&id, p)| (id.to_owned(), p.default))
                .collect(),
            fidelity: fidelity(doc, "")?.unwrap_or("L1").to_owned(),
        },
    );

    // Direct overrides come before explicit paths within the same document.
    for (collection, key) in [("instances", "instanceId"), ("pathOverrides", "path")] {
        let mut seen = BTreeSet::new();
        for (i, item) in array(doc, collection)?.iter().enumerate() {
            let at = format!("/{collection}/{i}");
            let relative = item[key].as_str().unwrap_or_default();
            if (key == "instanceId" && relative.contains('/'))
                || !relative.split('/').all(|id| valid_id(id) && id != "self")
            {
                return Err(Diagnostics::one(
                    "override.path",
                    format!("{at}/{key}"),
                    "Invalid relative instance path",
                ));
            }
            if !seen.insert(relative) {
                return Err(Diagnostics::one(
                    "override.duplicate",
                    format!("{at}/{key}"),
                    format!("Duplicate target {relative}"),
                ));
            }
            let target = if path.is_empty() {
                relative.to_owned()
            } else {
                format!("{path}/{relative}")
            };
            let Some(result) = results.get_mut(&target) else {
                return Err(Diagnostics::one(
                    "override.path",
                    format!("{at}/{key}"),
                    format!("Unknown instance {target}"),
                ));
            };
            if key == "path" && item.get("overrides").is_none() && item.get("fidelity").is_none() {
                return Err(Diagnostics::one(
                    "override.empty",
                    at,
                    "Expected overrides or fidelity",
                ));
            }
            let params = &schemas[tree.nodes[&target].as_str()];
            apply(item, &at, &target, params, result)?;
        }
    }
    Ok(())
}

pub(crate) fn effective(tree: &Tree) -> anyhow::Result<BTreeMap<String, Effective>> {
    let mut results = BTreeMap::new();
    let mut schemas = BTreeMap::new();
    // Every path precedes all its descendants in BTreeMap order. Reverse order
    // therefore validates each inner layer before an outer layer can replace it.
    for (path, source) in tree.nodes.iter().rev() {
        resolve(tree, path, source, &mut schemas, &mut results)
            .map_err(|errors| errors.located(path, source))?;
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tree() -> Tree {
        let root = json!({
            "instances":[
                {"instanceId":"right", "overrides":{"gain":2}},
                {"instanceId":"left", "overrides":{"gain":1}, "fidelity":"L0"}
            ],
            "pathOverrides":[
                {"path":"left", "overrides":{"gain":3}},
                {"path":"left/inner", "overrides":{"gain":4}, "fidelity":"L1"}
            ]
        });
        let controller = json!({
            "parameters":[{"parameterId":"gain", "default":0, "min":0, "max":3, "unit":"1"}],
            "instances":[{"instanceId":"inner", "overrides":{"gain":1, "offset":-2}}],
            "pathOverrides":[{"path":"inner", "overrides":{"gain":2}, "fidelity":"L0"}]
        });
        let inner = json!({"parameters":[
            {"parameterId":"gain", "unit":"1", "default":0, "max":4, "structural":true},
            {"parameterId":"offset", "unit":"V", "default":0},
            {"parameterId":"private", "unit":"Ohm", "default":5, "visible":false}
        ]});
        Tree {
            templates: BTreeMap::from([
                ("".into(), root),
                ("ctrl".into(), controller),
                ("leaf".into(), inner),
            ]),
            nodes: BTreeMap::from([
                ("".into(), "".into()),
                ("left".into(), "ctrl".into()),
                ("right".into(), "ctrl".into()),
                ("left/inner".into(), "leaf".into()),
                ("right/inner".into(), "leaf".into()),
            ]),
        }
    }

    #[test]
    fn paths_override_per_field_without_mutating_shared_templates() {
        let tree = tree();
        let before = tree.templates.clone();
        let mut values = effective(&tree).unwrap();
        assert!(values.keys().eq(tree.nodes.keys()));
        assert_eq!(values[""].fidelity, "L1");
        for (path, gain, level) in [
            ("left", 3., "L0"),
            ("right", 2., "L1"),
            ("left/inner", 4., "L1"),
            ("right/inner", 2., "L0"),
        ] {
            assert_eq!(values[path].parameters["gain"], gain);
            assert_eq!(values[path].fidelity, level);
        }
        assert_eq!(values["left/inner"].parameters["offset"], -2.);
        assert_eq!(values["left/inner"].parameters["private"], 5.);
        values.get_mut("left").unwrap().parameters.clear();
        assert_eq!(values["right"].parameters["gain"], 2.);
        assert_eq!(effective(&tree).unwrap()["left"].parameters["gain"], 3.);
        assert_eq!(tree.templates, before);
    }

    fn reject(tree: &Tree, code: &str, pointer: &str) {
        let error = effective(tree)
            .unwrap_err()
            .downcast::<Diagnostics>()
            .unwrap();
        assert_eq!(error.0[0].code, code, "{error}");
        assert_eq!(error.0[0].pointer, pointer, "{error}");
    }

    #[test]
    fn a_standalone_root_uses_its_own_defaults_and_fidelity() {
        let root = json!({
            "fidelity":"L0",
            "parameters":[{"parameterId":"r", "default":5, "min":5, "max":5, "unit":"Ω"}]
        });
        let mut tree = Tree {
            templates: BTreeMap::from([("".into(), root)]),
            nodes: BTreeMap::from([("".into(), "".into())]),
        };
        let values = effective(&tree).unwrap();
        assert_eq!(values[""].fidelity, "L0");
        assert_eq!(values[""].parameters["r"], 5.);
        tree.templates.get_mut("").unwrap()["parameters"][0]
            .as_object_mut()
            .unwrap()
            .remove("unit");
        reject(&tree, "parameter.unit", "/parameters/0/unit");
    }

    #[test]
    fn validates_declarations_even_when_overridden_everywhere() {
        for (key, bad, code) in [
            ("parameterId", json!(" "), "parameter.id"),
            ("parameterId", json!("a/b"), "parameter.id"),
            ("unit", json!("volts?"), "parameter.unit"),
            ("unit", json!(1), "parameter.unit"),
            ("default", json!(true), "parameter.number"),
            ("default", json!(-1), "parameter.range"),
            ("min", json!(4), "parameter.range"),
            ("min", json!(null), "parameter.number"),
            ("max", json!("2"), "parameter.number"),
            ("visible", json!(1), "parameter.flag"),
            ("structural", json!(null), "parameter.flag"),
        ] {
            let mut tree = tree();
            tree.templates.get_mut("ctrl").unwrap()["parameters"][0][key] = bad;
            reject(&tree, code, &format!("/parameters/0/{key}"));
        }
        let mut tree = tree();
        let params = tree.templates.get_mut("ctrl").unwrap()["parameters"]
            .as_array_mut()
            .unwrap();
        params.push(params[0].clone());
        reject(&tree, "parameter.duplicate", "/parameters/1/parameterId");
    }

    #[test]
    fn rejects_invalid_or_shadowed_overrides_including_unavailable_fidelity() {
        for (pointer, bad, code) in [
            ("/parameters", json!({}), "field.array"),
            ("/pathOverrides", json!(null), "field.array"),
            ("/instances/1/overrides", json!([]), "override.object"),
            ("/instances/1/overrides/gain", json!(4), "override.range"),
            (
                "/instances/1/overrides/gain",
                json!("2"),
                "parameter.number",
            ),
            ("/instances/1/fidelity", json!("L2"), "fidelity.unavailable"),
            ("/pathOverrides/1/fidelity", json!(null), "fidelity.invalid"),
            ("/pathOverrides/1/fidelity", json!("l1"), "fidelity.invalid"),
            ("/pathOverrides/1/path", json!("left"), "override.duplicate"),
            (
                "/instances/1/instanceId",
                json!("right"),
                "override.duplicate",
            ),
        ] {
            let mut tree = tree();
            let root = tree.templates.get_mut("").unwrap();
            root["parameters"] = json!([]);
            *root.pointer_mut(pointer).unwrap() = bad;
            reject(&tree, code, pointer);
        }
        for (id, code) in [
            ("private", "override.hidden"),
            ("missing", "override.unknown"),
        ] {
            let mut tree = tree();
            tree.templates.get_mut("").unwrap()["pathOverrides"][1]["overrides"][id] = json!(5);
            reject(&tree, code, &format!("/pathOverrides/1/overrides/{id}"));
        }
        let mut tree = tree();
        tree.templates.get_mut("leaf").unwrap()["fidelity"] = json!("L2");
        reject(&tree, "fidelity.unavailable", "/fidelity");
    }

    #[test]
    fn paths_are_exact_nonempty_descendants_not_filesystem_paths() {
        for path in [
            "",
            "self",
            "left/",
            "/left",
            "left//inner",
            "left\\inner",
            "left/../right",
            "./left",
            "LEFT",
            "missing",
        ] {
            let mut tree = tree();
            tree.templates.get_mut("").unwrap()["pathOverrides"][0]["path"] = json!(path);
            reject(&tree, "override.path", "/pathOverrides/0/path");
        }
    }
}
