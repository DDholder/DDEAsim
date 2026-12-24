use ddea_project::{
    Diagnostics, Project, canonical_json, lock_project, parse_json, prepare_project,
    verify_snapshot,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

#[test]
fn v00_legacy_snapshot_digests() {
    // Frozen using the legacy Windows CLI. Reproduce its resource bytes even on
    // checkouts with LF endings: resources, unlike source documents, are binary.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    for (file, resource, digest) in [
        (
            "platform/fixtures/pi.ddea",
            "",
            "feb41d987f8c3359a5a8133f72bbbf6149072770d78799aa957f8a1a8c5e5b1b",
        ),
        (
            "platform/fixtures/buck.ddec",
            "buck-model.json",
            "8d3364753239a4648c42d56aca219d8e6921ce0b6f9f7f59a19006f25bf88efc",
        ),
        (
            "g1/acceptance/buck.ddec",
            "model.json",
            "5a3c3676ec12e8d6dada1eb155b8b8128fc7f558f9a0b147afafb311895ab819",
        ),
        (
            "kernel/fixtures/v02.ddec",
            "ideal.json",
            "a32d771642e4073e9d31853f4aaa13a43f6f97647f4be609e461ce277b3baa01",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let original = root.join(file);
        let source = dir.path().join(original.file_name().unwrap());
        fs::copy(&original, &source).unwrap();
        if !resource.is_empty() {
            let data = fs::read_to_string(original.with_file_name(resource)).unwrap();
            fs::write(
                dir.path().join(resource),
                data.replace("\r\n", "\n").replace('\n', "\r\n"),
            )
            .unwrap();
        }
        let snapshot = prepare_project(&source).unwrap();
        assert_eq!(snapshot["digest"], digest, "{file}");
        let stored = parse_json(canonical_json(&snapshot).as_bytes()).unwrap();
        fs::write(&source, "invalid after locking").unwrap();
        assert_eq!(verify_snapshot(&stored, dir.path()).unwrap(), snapshot);
    }
}

#[test]
fn legacy_grisu2_digest_and_roundtrip() {
    // Golden digest from nlohmann/json 3.11.3 over 19,996 finite binary64 values.
    let mut numbers = vec![f64::from_bits(1), -0.0, 1e-5, 1e-4, 1e15, 1e20, f64::MAX];
    let mut bits = 1_u64;
    for _ in 0..20000 {
        bits = bits
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let x = f64::from_bits(bits);
        if x.is_finite() {
            numbers.push(x);
        }
    }
    assert_eq!(numbers.len(), 19996);
    let project = Project {
        source: "float-vectors.ddec".into(),
        document: json!({
            "schemaVersion":"1.0", "interfaceVersion":"1.0", "projectId":"floats", "kind":"circuit", "ports":[], "xs":numbers
        }),
    };
    let snapshot = lock_project(&project).unwrap();
    assert_eq!(
        snapshot["digest"],
        "c121a6dfc489894de1175db653a2967ff84e11d86233fb8a465079d7ae68bcd3"
    );
    assert_eq!(
        parse_json(canonical_json(&snapshot).as_bytes()).unwrap(),
        snapshot
    );
}

#[test]
fn json_wire_contract() {
    assert_eq!(
        canonical_json(
            &json!({"数":"\u{0}\nΩ", "a":[1, 1.0, -0.0, 1e-5, 1e-4, 1e14, 1e15, 1e123]})
        ),
        r#"{"a":[1,1.0,-0.0,1e-05,0.0001,100000000000000.0,1e+15,1e+123],"数":"\u0000\nΩ"}"#
    );
    assert_eq!(parse_json(b"\xef\xbb\xbf[1]").unwrap(), json!([1]));
    let zeros = parse_json(br#"[-0, -0.0, -0e0, 1e-0, "\" -0 ", {"x":-0}]"#).unwrap();
    assert_eq!(
        canonical_json(&zeros),
        r#"[0,-0.0,-0.0,1.0,"\" -0 ",{"x":0}]"#
    );
    for input in [
        br#"{"kind":1,"kind":2}"#.as_slice(),
        br#"{"a":[{"x":1,"\u0078":2}]}"#,
        b"1e999",
        b"{}[]",
        &[0xff],
    ] {
        let err = parse_json(input)
            .unwrap_err()
            .downcast::<Diagnostics>()
            .unwrap();
        assert_eq!(err.0[0].code, "input.json");
        assert_eq!(err.0[0].pointer, "");
    }
    let nested = |depth| format!("{}null{}", "[".repeat(depth), "]".repeat(depth));
    assert!(parse_json(nested(128).as_bytes()).is_ok());
    assert!(parse_json(nested(129).as_bytes()).is_err());
    assert_eq!(parse_json(b"null").unwrap(), Value::Null);
}
