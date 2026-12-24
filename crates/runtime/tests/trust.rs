use anyhow::Result;
use ddea_project::{
    Diagnostics, lock_project, prepare_project, read_project, validate_project, verify_snapshot,
};
use ddea_runtime::{
    BuildInputs, NativeAction::*, NativeBoundary::*, TrustGate, authorize_builtin, build_cache_key,
};
use serde_json::json;
use std::{fs, path::Path};
use tempfile::tempdir;

fn check_error(error: anyhow::Error, code: &str, pointer: &str) {
    let diagnostics = &error.downcast_ref::<Diagnostics>().unwrap().0;
    assert_eq!(diagnostics.len(), 1, "{error}");
    assert_eq!(diagnostics[0].code, code, "{error}");
    assert_eq!(diagnostics[0].pointer, pointer, "{error}");
}

#[test]
fn builtin_profile_is_narrower_than_inspectable_snapshots() -> Result<()> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/fixtures");
    let pi = fixtures.join("pi.ddea");
    let buck = fixtures.join("buck.ddec");
    authorize_builtin(&prepare_project(&pi)?)?;
    authorize_builtin(&prepare_project(&buck)?)?;
    for (parent, field, value, pointer) in [
        ("", "buildCommand", json!("ignored"), "/buildCommand"),
        ("", "authorized", json!(true), "/authorized"),
        (
            "/components/0",
            "type",
            json!("C-Block"),
            "/components/0/type",
        ),
        (
            "/components/1",
            "dll",
            json!("unknown.dll"),
            "/components/1/dll",
        ),
        (
            "/experiment/workload",
            "trust",
            json!(true),
            "/experiment/workload/trust",
        ),
        (
            "/experiment/workload",
            "samples",
            json!([{"command":"ignored"}]),
            "/experiment/workload/samples",
        ),
        (
            "/experiment/workload",
            "mode",
            json!("native"),
            "/experiment/workload/mode",
        ),
        (
            "/experiment",
            "workload",
            json!({"kind":"buck-g1"}),
            "/experiment/workload/mode",
        ),
        (
            "/experiment",
            "workload",
            json!({"kind":"buck-g1", "mode":"user.dll"}),
            "/experiment/workload/mode",
        ),
        (
            "/experiment",
            "workload",
            json!({"kind":"buck-g1", "mode":"native", "dll":"user.dll"}),
            "/experiment/workload/dll",
        ),
        (
            "/experiment",
            "workload",
            json!({"kind":"buck-g1", "mode":"pi", "samples":[]}),
            "/experiment/workload/samples",
        ),
        ("/resources/0", "restricted", json!(true), "/resources/0"),
        ("", "a/b~c", json!(true), "/a~1b~0c"),
    ] {
        let mut project = read_project(&buck)?;
        project.document.pointer_mut(parent).unwrap()[field] = value;
        validate_project(&project)?;
        let snapshot = verify_snapshot(&lock_project(&project)?, &fixtures)?;
        check_error(
            authorize_builtin(&snapshot).unwrap_err(),
            "trust.denied",
            pointer,
        );
    }
    let mut circuit = read_project(&buck)?;
    for mode in ["open", "pi", "hardware", "native", "native-hardware"] {
        circuit.document["experiment"]["workload"] = json!({"kind":"buck-g1", "mode":mode});
        authorize_builtin(&lock_project(&circuit)?)?;
    }
    circuit.document["resources"][0]["restricted"] = json!(true);
    check_error(
        authorize_builtin(&lock_project(&circuit)?).unwrap_err(),
        "trust.denied",
        "/resources/0",
    );
    let mut control = read_project(&pi)?;
    control.document["experiment"]["workload"] = json!({"kind":"buck-g1", "mode":"pi"});
    check_error(
        authorize_builtin(&lock_project(&control)?).unwrap_err(),
        "trust.denied",
        "/experiment/workload/kind",
    );
    Ok(())
}

#[test]
fn fixture_grants_are_per_action_per_root_and_rehash_all_inputs() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let inputs = BuildInputs {
        sources: vec!["step.c".into()],
        headers: vec!["outer.h".into(), "inner.h".into()],
        generated_interface: "abi.h".into(),
        toolchain: "MSVC 19.44".into(),
        architecture: "x64".into(),
        options: vec!["/Od".into(), "/Zi".into()],
    };
    let files = [
        (
            "step.c",
            "#include \"outer.h\"\n#include \"abi.h\"\nint step(void){return GAIN;}\n",
        ),
        ("outer.h", "#include \"inner.h\"\n"),
        ("inner.h", "#define GAIN 7\n"),
        ("abi.h", "int step(void);\n"),
    ];
    for (name, bytes) in files {
        fs::write(root.join(name), bytes)?;
    }
    let key = build_cache_key(root, &inputs)?;
    assert_eq!(
        key,
        "1fd1bc14c1b7cac38621dfb390c567256cf7ed11db59476097ddb8e1e45b9020"
    );
    let mut reordered = inputs.clone();
    reordered.headers.reverse();
    assert_eq!(build_cache_key(root, &reordered)?, key);
    let builder = TrustGate::approve_fixture(root, &inputs, Build)?;
    let loader = TrustGate::approve_fixture(root, &inputs, Load)?;
    builder.authorize(root, &inputs, Build, FixtureWorker)?;
    loader.authorize(root, &inputs, Load, FixtureWorker)?;
    let deny = |result: Result<()>| check_error(result.unwrap_err(), "trust.denied", "");
    deny(TrustGate::default().authorize(root, &inputs, Build, FixtureWorker));
    deny(builder.authorize(root, &inputs, Load, FixtureWorker));
    deny(loader.authorize(root, &inputs, Build, FixtureWorker));
    deny(loader.authorize(root, &inputs, Load, Unavailable));
    let other = root.join("other");
    fs::create_dir(&other)?;
    for (name, bytes) in files {
        fs::write(other.join(name), bytes)?;
    }
    assert_eq!(build_cache_key(&other, &inputs)?, key);
    deny(loader.authorize(&other, &inputs, Load, FixtureWorker));

    let invalidated = |changed: &BuildInputs| -> Result<()> {
        assert_ne!(build_cache_key(root, changed)?, key);
        deny(builder.authorize(root, changed, Build, FixtureWorker));
        deny(loader.authorize(root, changed, Load, FixtureWorker));
        Ok(())
    };
    for (name, bytes) in files {
        let path = root.join(name);
        let timestamp = fs::metadata(&path)?.modified()?;
        let mut changed = bytes.as_bytes().to_vec();
        changed[bytes.len() - 2] = b'8';
        fs::write(&path, changed)?;
        fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(timestamp)?;
        invalidated(&inputs)?;
        fs::write(&path, bytes)?;
        assert_eq!(build_cache_key(root, &inputs)?, key);
    }
    invalidated(&BuildInputs {
        toolchain: "MSVC 19.45".into(),
        ..inputs.clone()
    })?;
    invalidated(&BuildInputs {
        architecture: "arm64".into(),
        ..inputs.clone()
    })?;
    invalidated(&BuildInputs {
        options: vec!["/Od /Zi".into()],
        ..inputs.clone()
    })?;
    let mut changed = inputs.clone();
    changed.options.reverse();
    invalidated(&changed)?;
    changed.headers[1] = "../inner.h".into();
    check_error(
        build_cache_key(root, &changed).unwrap_err(),
        "resource.path",
        "/resources/1/relativePath",
    );
    fs::remove_file(root.join("inner.h"))?;
    check_error(
        loader
            .authorize(root, &inputs, Load, FixtureWorker)
            .unwrap_err(),
        "resource.missing",
        "/resources/1/relativePath",
    );
    assert!(TrustGate::approve_fixture(root, &inputs, Build).is_err());
    Ok(())
}
