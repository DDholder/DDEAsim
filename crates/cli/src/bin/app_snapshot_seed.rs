//! Frozen input used by the original A2 binary-record fixtures.
use std::path::Path;

fn main() -> anyhow::Result<()> {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/platform/fixtures/buck.ddec");
    println!("{}", ddea_project::prepare_project(fixture)?);
    Ok(())
}
