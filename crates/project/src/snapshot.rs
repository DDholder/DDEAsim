use crate::{
    Diagnostics, InstancePlan, Project, Snapshot, canonical_json, composition,
    validation::model_errors,
};
use anyhow::Result;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{self, Read},
    path::Path,
};

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn content_digest(model: &Value, resources: &Value) -> String {
    // Object keys are sorted and array order is preserved. Avoid cloning the model.
    #[derive(serde::Serialize)]
    struct Content<'a> {
        model: &'a Value,
        resources: &'a Value,
    }
    sha256(canonical_json(&Content { model, resources }).as_bytes())
}

fn valid_hash(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Use the same path policy on every host, including Windows devices and streams.
pub(crate) fn safe_path(path: &str) -> bool {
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

fn declarations<'a>(model: &'a Value, path: &str, errors: &mut Diagnostics) -> &'a [Value] {
    match model.get("resources") {
        None => &[],
        Some(Value::Array(items)) => items,
        _ => {
            errors.push("resource.schema", path, "Expected an array of resources");
            &[]
        }
    }
}

fn check_entry(item: &Value, path: &str, locked: bool, errors: &mut Diagnostics) -> bool {
    let Some(object) = item.as_object() else {
        errors.push("resource.schema", path, "Expected a resource object");
        return false;
    };
    let before = errors.0.len();
    if !item["relativePath"].as_str().is_some_and(safe_path) {
        errors.push(
            "resource.path",
            format!("{path}/relativePath"),
            "Expected a safe project-relative path",
        );
    }
    if (locked || object.contains_key("restricted")) && !item["restricted"].is_boolean() {
        errors.push(
            "resource.schema",
            format!("{path}/restricted"),
            "Expected a boolean",
        );
    }
    if (locked || object.contains_key("sha256"))
        && (!valid_hash(&item["sha256"])
            || (locked
                && item["sha256"]
                    .as_str()
                    .is_some_and(|s| s.bytes().any(|b| b.is_ascii_uppercase()))))
    {
        errors.push(
            "resource.schema",
            format!("{path}/sha256"),
            "Expected a SHA-256 hex digest",
        );
    }
    for key in object.keys() {
        if !matches!(key.as_str(), "relativePath" | "restricted" | "sha256") {
            errors.push(
                "resource.schema",
                path,
                format!("Unexpected resource field: {key}"),
            );
        }
    }
    before == errors.0.len()
}

#[cfg(windows)]
fn single_link(file: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` keeps its handle alive through the call, and info is writable.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    ok != 0 && info.nNumberOfLinks == 1 && info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

#[cfg(unix)]
fn single_link(file: &File) -> bool {
    use std::os::unix::fs::MetadataExt;
    file.metadata().is_ok_and(|m| m.nlink() == 1)
}

fn hash_file(mut file: File, mut capture: Option<&mut Vec<u8>>) -> io::Result<String> {
    let mut hash = Sha256::new();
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

/// Only called with a checked declaration. Never resolve paths through directory links.
fn read_resource(
    root: &Path,
    entry: &Value,
    path: &str,
    errors: &mut Diagnostics,
    capture: Option<&mut Vec<u8>>,
) -> Option<String> {
    let name = entry["relativePath"].as_str()?.replace('\\', "/");
    let mut fail = |code: &str, message: &str| {
        errors.push(
            code,
            format!("{path}/relativePath"),
            format!("{message}: {name}"),
        );
        None
    };
    let mut file = root.to_path_buf();
    for part in name.split('/') {
        file.push(part);
        let metadata = match fs::symlink_metadata(&file) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return fail("resource.missing", "Missing resource");
            }
            Err(_) => return fail("resource.read", "Cannot inspect resource"),
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return fail("resource.path", "Resource crosses a reparse point");
            }
        }
        #[cfg(unix)]
        if metadata.is_symlink() {
            return fail("resource.path", "Resource crosses a symlink");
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
        return fail("resource.read", "Cannot read or hash resource");
    };
    if !single_link(&handle) {
        return fail("resource.path", "Expected a single-link file");
    }
    let Ok(actual) = hash_file(handle, capture) else {
        return fail("resource.read", "Cannot read or hash resource");
    };
    if let Some(expected) = entry["sha256"].as_str()
        && !expected.eq_ignore_ascii_case(&actual)
    {
        errors.push(
            "resource.changed",
            format!("{path}/sha256"),
            format!("SHA-256 mismatch for {name}: expected {expected}, got {actual}"),
        );
    }
    Some(actual)
}

/// Read exactly the bytes checked by the resource path policy. No second open.
pub(crate) fn read_template(root: &Path, name: &str) -> Result<Value> {
    if !safe_path(name) {
        return Err(
            Diagnostics::one("reference.path", "/relativePath", "Unsafe project path").into(),
        );
    }
    let mut bytes = Vec::new();
    let mut errors = Diagnostics::default();
    read_resource(
        root,
        &json!({"relativePath":name}),
        "",
        &mut errors,
        Some(&mut bytes),
    );
    errors.check()?;
    crate::parse_json(&bytes)
}

// The original declarations stay in each template. The lock list uses paths
// relative to the experiment root and contains a reused template only once.
fn all_resources(model: &Value, prefix: &str, errors: &mut Diagnostics) -> Vec<Value> {
    let mut items = declarations(model, &format!("{prefix}/resources"), errors).to_vec();
    if let Some(templates) = model["templates"].as_object() {
        for (name, doc) in templates {
            let base = name.rsplit_once('/').map(|(base, _)| base);
            let pointer = format!(
                "{prefix}/templates/{}/resources",
                name.replace('~', "~0").replace('/', "~1")
            );
            for (i, entry) in declarations(doc, &pointer, errors).iter().enumerate() {
                if !check_entry(entry, &format!("{pointer}/{i}"), false, errors) {
                    continue;
                }
                let mut item = entry.clone();
                if let Some(base) = base {
                    let rel = entry["relativePath"].as_str().unwrap();
                    item["relativePath"] = format!("{base}/{rel}").into();
                }
                items.push(item);
            }
        }
    }
    items
}

/// Freeze a validated single project or resolve and lock a composition.
pub fn lock_project(project: &Project) -> Result<Snapshot> {
    let model = composition::freeze_model(project)?;
    if !model.is_object() {
        return Err(Diagnostics::one("snapshot.schema", "", "Expected a project object").into());
    }
    let root = project.source.parent().unwrap_or_else(|| Path::new(""));
    let mut errors = Diagnostics::default();
    let mut resources = Vec::new();
    for (i, item) in all_resources(&model, "", &mut errors).iter().enumerate() {
        let path = format!("/resources/{i}");
        if !check_entry(item, &path, false, &mut errors) {
            continue;
        }
        let hash = read_resource(root, item, &path, &mut errors, None);
        resources.push(json!({"relativePath": item["relativePath"], "sha256": hash, "restricted": item["restricted"].as_bool().unwrap_or(false)}));
    }
    errors.check()?;
    let resources = Value::Array(resources);
    let digest = content_digest(&model, &resources);
    Ok(Value::Object(
        [
            ("model".into(), model),
            ("resources".into(), resources),
            ("digest".into(), digest.into()),
        ]
        .into_iter()
        .collect(),
    ))
}

/// Check the entire frozen envelope before accessing any dependency on disk.
fn inspect(stored: &Snapshot) -> Result<(&[Value], Option<InstancePlan>)> {
    let mut errors = Diagnostics::default();
    let model = &stored["model"];
    if !model.is_object() {
        errors.push("snapshot.schema", "/model", "Expected a model object");
    }
    if !stored["resources"].is_array() {
        errors.push(
            "snapshot.schema",
            "/resources",
            "Expected a locked resource array",
        );
    }
    if !valid_hash(&stored["digest"]) {
        errors.push(
            "snapshot.digest",
            "/digest",
            "Expected a SHA-256 hex digest",
        );
    }
    errors.check()?;
    let mut errors = Diagnostics::default();
    let resources = stored["resources"].as_array().expect("checked above");
    if stored.as_object().is_none_or(|map| map.len() != 3) {
        errors.push("snapshot.schema", "", "Unexpected snapshot field");
    }
    if model.get("view").is_some() {
        errors.push("snapshot.schema", "/model/view", "Unexpected view");
    }
    let plan = if model.get("templates").is_some() {
        Some(composition::restore(model)?)
    } else {
        composition::check_standalone(model)?;
        for mut error in model_errors(model).0 {
            error.pointer.insert_str(0, "/model");
            errors.0.push(error);
        }
        None
    };
    let items = all_resources(model, "/model", &mut errors);
    if resources.len() != items.len() {
        errors.push(
            "snapshot.schema",
            "/resources",
            "Resource count differs from model",
        );
    }
    for (i, (item, locked)) in items.iter().zip(resources).enumerate() {
        let path = format!("/resources/{i}");
        if !check_entry(item, &format!("/model{path}"), false, &mut errors)
            || !check_entry(locked, &path, true, &mut errors)
        {
            continue;
        }
        if item["relativePath"] != locked["relativePath"]
            || item["restricted"].as_bool().unwrap_or(false) != locked["restricted"]
            || item["sha256"]
                .as_str()
                .is_some_and(|h| locked["sha256"] != h.to_ascii_lowercase())
        {
            errors.push(
                "snapshot.schema",
                path,
                "Locked resource differs from model declaration",
            );
        }
    }
    errors.check()?;
    if stored["digest"] != content_digest(model, &stored["resources"]) {
        return Err(Diagnostics::one(
            "snapshot.digest",
            "/digest",
            "Snapshot content digest mismatch",
        )
        .into());
    }
    Ok((resources, plan))
}

/// Rebuild stable slots from checked, frozen inputs without consulting disk.
pub fn instance_plan(stored: &Snapshot) -> Result<InstancePlan> {
    inspect(stored)?.1.ok_or_else(|| {
        Diagnostics::one(
            "reference.missing",
            "/model/instances",
            "Expected a composition",
        )
        .into()
    })
}

fn validated_resources(stored: &Snapshot) -> Result<&[Value]> {
    Ok(inspect(stored)?.0)
}

/// Validate the embedded model, declarations, locked metadata and digest only.
/// Use `verify_snapshot` for replay: this inspection does not access resources.
pub fn validate_snapshot(stored: &Snapshot) -> Result<()> {
    validated_resources(stored).map(|_| ())
}

/// Verify every resource relative to the original root, without consulting the live project file.
pub fn verify_snapshot(stored: &Snapshot, root: impl AsRef<Path>) -> Result<Snapshot> {
    let mut errors = Diagnostics::default();
    for (i, entry) in validated_resources(stored)?.iter().enumerate() {
        read_resource(
            root.as_ref(),
            entry,
            &format!("/resources/{i}"),
            &mut errors,
            None,
        );
    }
    errors.check()?;
    Ok(stored.clone())
}

/// Return just the bytes used to hash component models, and only if *all* files match.
pub fn read_verified_models(
    snapshot: &Snapshot,
    root: impl AsRef<Path>,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let resources = validated_resources(snapshot)?;
    let mut seen = HashSet::new();
    let mut errors = Diagnostics::default();
    for (i, item) in resources.iter().enumerate() {
        if item["restricted"] == true {
            errors.push(
                "resource.restricted",
                format!("/resources/{i}"),
                "No resource authorization",
            );
        }
        if !seen.insert(item["relativePath"].as_str()) {
            errors.push(
                "resource.duplicate",
                format!("/resources/{i}"),
                "Duplicate resource path",
            );
        }
    }
    errors.check()?;
    let mut models: BTreeMap<_, _> = snapshot["model"]["components"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            c["model"]
                .as_str()
                .map(|name| (name.to_owned(), Vec::new()))
        })
        .collect();
    let mut errors = Diagnostics::default();
    for (i, item) in resources.iter().enumerate() {
        let name = item["relativePath"]
            .as_str()
            .expect("validated resource path");
        read_resource(
            root.as_ref(),
            item,
            &format!("/resources/{i}"),
            &mut errors,
            models.get_mut(name),
        );
    }
    errors.check()?;
    Ok(models)
}
