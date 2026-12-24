use ddea_project::{
    Diagnostic, Diagnostics, Project, canonical_json, lock_project, prepare_project, read_project,
    read_verified_models, sha256, validate_snapshot, verify_snapshot,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn project(root: &Path) -> Project {
    Project {
        source: root.join("输入.ddec"),
        document: json!({
            "schemaVersion":"1.0", "interfaceVersion":"1.0", "projectId":"demo", "kind":"circuit",
            "ports":[], "view":1, "experiment":{"view":2}
        }),
    }
}

fn errors<T: std::fmt::Debug>(result: anyhow::Result<T>) -> Vec<Diagnostic> {
    result.unwrap_err().downcast::<Diagnostics>().unwrap().0
}

#[test]
fn v00_read_only_validation_and_view_normalization() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = project(dir.path());
    assert_eq!(errors(prepare_project(&p.source))[0].code, "input.file");
    let first = lock_project(&p).unwrap();
    assert_eq!(first["resources"], json!([]));
    assert!(first["model"].get("view").is_none());
    assert_eq!(p.document["view"], 1);
    p.document["view"] = json!(3);
    assert_eq!(lock_project(&p).unwrap(), first);
    p.document["experiment"]["view"] = json!(4);
    assert_ne!(lock_project(&p).unwrap()["digest"], first["digest"]);
    p.document["buildCommand"] = json!("echo executed > marker");
    p.document["resources"] = json!([{"relativePath":"external.dll", "restricted":true}]);
    fs::write(dir.path().join("external.dll"), "not a library").unwrap();
    fs::write(&p.source, canonical_json(&p.document)).unwrap();
    prepare_project(&p.source).unwrap();
    assert!(!dir.path().join("marker").exists());
    p.document["schemaVersion"] = json!("2.0");
    fs::write(&p.source, canonical_json(&p.document)).unwrap();
    assert_eq!(read_project(&p.source).unwrap().document, p.document);
    let failures = errors(prepare_project(&p.source));
    assert_eq!(failures[0].code, "version.unsupported");
    assert_eq!(failures[0].pointer, "/schemaVersion");
}

#[test]
fn v00_binary_lock_and_replay_report_all_differences() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("data")).unwrap();
    fs::write(root.join("data/输入.bin"), b"abc").unwrap();
    let mut binary = vec![0; 32768];
    binary.extend_from_slice(b"restricted bytes");
    fs::write(root.join("external.dll"), &binary).unwrap();
    let mut p = project(root);
    p.document["resources"] = json!([{"relativePath":"data/输入.bin"}, {"relativePath":"external.dll", "restricted":true}]);
    let frozen = lock_project(&p).unwrap();
    let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(frozen["resources"][0]["sha256"], hash);
    assert_eq!(frozen["resources"][1]["sha256"], sha256(&binary));
    assert_eq!(frozen["resources"][0]["restricted"], false);
    assert_eq!(frozen["resources"][1]["restricted"], true);
    assert!(!canonical_json(&frozen).contains("restricted bytes"));
    assert_eq!(verify_snapshot(&frozen, root).unwrap(), frozen);
    p.document["resources"][0]["sha256"] = json!(hash.to_uppercase());
    let declared = lock_project(&p).unwrap();
    assert_eq!(declared["resources"][0]["sha256"], hash);
    verify_snapshot(&declared, root).unwrap();
    fs::write(root.join("data/输入.bin"), b"changed").unwrap();
    fs::remove_file(root.join("external.dll")).unwrap();
    validate_snapshot(&frozen).unwrap();
    for failures in [
        errors(verify_snapshot(&frozen, root)),
        errors(lock_project(&p)),
    ] {
        assert_eq!(failures.len(), 2);
        assert_eq!(failures[0].code, "resource.changed");
        assert_eq!(failures[0].pointer, "/resources/0/sha256");
        assert_eq!(failures[1].code, "resource.missing");
        assert_eq!(failures[1].pointer, "/resources/1/relativePath");
    }
}

#[test]
fn malformed_envelopes_fail_before_file_access() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut p = project(root);
    fs::write(root.join("test"), b"x").unwrap();
    p.document["resources"] = json!([{"relativePath":"test"}]);
    let stored = lock_project(&p).unwrap();
    fs::remove_file(root.join("test")).unwrap();
    let reject = |bad: Value, pointer: &str| {
        let failures = errors(verify_snapshot(&bad, root));
        assert_eq!(failures[0].pointer, pointer, "{failures:?}");
        assert!(
            !failures
                .iter()
                .any(|d| matches!(d.code.as_str(), "resource.missing" | "resource.changed"))
        );
    };
    reject(Value::Null, "/model");
    for (pointer, value, expected) in [
        ("/digest", json!(17), "/digest"),
        ("/model/kind", json!([]), "/model/kind"),
        ("/model/projectId", json!("other"), "/digest"),
        ("/model/resources", json!(false), "/model/resources"),
        ("/resources", json!([]), "/resources"),
        ("/resources/0/sha256", json!("0".repeat(64)), "/digest"),
        (
            "/resources/0/relativePath",
            json!("elsewhere"),
            "/resources/0",
        ),
        ("/resources/0/restricted", json!(true), "/resources/0"),
        ("/resources/0/sha256", json!("bad"), "/resources/0/sha256"),
        (
            "/resources/0/sha256",
            json!("A".repeat(64)),
            "/resources/0/sha256",
        ),
        ("/resources/0", Value::Null, "/resources/0"),
    ] {
        let mut bad = stored.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        reject(bad, expected);
    }
    let mut bad = stored.clone();
    bad["extra"] = Value::Null;
    reject(bad, "");
    let mut bad = stored;
    bad["model"]["view"] = json!({});
    reject(bad, "/model/view");
}

#[test]
fn portable_paths_reject_devices_streams_and_links() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("work");
    fs::create_dir(&root).unwrap();
    let mut p = project(&root);
    let mut reject = |name: &str| {
        p.document["resources"] = json!([{"relativePath":name}]);
        let failures = errors(lock_project(&p));
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].code, "resource.path", "{name}");
        assert_eq!(failures[0].pointer, "/resources/0/relativePath");
    };
    for name in [
        "",
        "../outside",
        "data\\..\\outside",
        "C:foo",
        "D:/foo",
        "/etc/file",
        "\\\\host\\file",
        "test:stream",
        "con.txt",
        "X/Aux .bin",
        "NUL",
        "lpt²",
        "COM1",
        "abc\0def",
        "CONOUT$",
        "filename.",
        "trailing ",
        "bad//part",
        "a?b",
    ] {
        reject(name);
    }
    let outside = dir.path().join("outside");
    fs::write(&outside, "outside").unwrap();
    if fs::hard_link(&outside, root.join("alias")).is_ok() {
        reject("alias");
    }
    #[cfg(windows)]
    let link = std::os::windows::fs::symlink_dir(dir.path(), root.join("escape"));
    #[cfg(unix)]
    let link = std::os::unix::fs::symlink(dir.path(), root.join("escape"));
    if link.is_ok() {
        reject("escape/outside");
    }
}

#[test]
fn verified_models_capture_only_hashed_model_bytes_and_require_every_dependency() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut p = project(root);
    let bytes = [0xff, 0x00, 0x01];
    fs::write(root.join("model"), bytes).unwrap();
    fs::write(root.join("other"), b"other").unwrap();
    p.document["components"] = json!([{"id":"q1", "type":"Switch", "model":"model"}, {"id":"q2", "type":"Switch", "model":"model"}]);
    p.document["resources"] = json!([{"relativePath":"model"}, {"relativePath":"other"}]);
    let snapshot = lock_project(&p).unwrap();
    let models = read_verified_models(&snapshot, root).unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models["model"], bytes);
    p.document["resources"][1]["restricted"] = json!(true);
    let restricted = lock_project(&p).unwrap();
    p.document["resources"][1] = json!({"relativePath":"model"});
    let duplicate = lock_project(&p).unwrap();
    fs::write(root.join("other"), b"tampered").unwrap();
    assert_eq!(
        errors(read_verified_models(&snapshot, root))[0].code,
        "resource.changed"
    );
    fs::remove_file(root.join("model")).unwrap();
    assert_eq!(
        errors(read_verified_models(&restricted, root))[0].code,
        "resource.restricted"
    );
    assert_eq!(
        errors(read_verified_models(&duplicate, root))[0].code,
        "resource.duplicate"
    );
}
