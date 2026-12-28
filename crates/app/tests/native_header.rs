//! 验收夹具中的严格 C 接口须来自同一份端口定义。
use anyhow::Result;
use ddea_app::cblock_vectors::{header, validate};
use ddea_project::read_json;
use std::{fs, path::Path};

#[test]
fn uc23_fixture_matches_the_compiled_abi() -> Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/joint");
    let doc = read_json(dir.join("native.ddea"))?;
    let spec = &doc["components"][0]["cblock"];
    let text = header(spec)?;
    assert_eq!(
        text.replace("\r\n", "\n"),
        fs::read_to_string(dir.join("native.h"))?.replace("\r\n", "\n")
    );
    for input in ["vectors.json", "native-dual.json"] {
        validate(spec, &read_json(dir.join(input))?)?;
    }
    Ok(())
}
