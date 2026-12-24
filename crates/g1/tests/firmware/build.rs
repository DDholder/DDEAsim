fn main() {
    // A separate C11 fixture with extra integral/frozen outputs. Neither this
    // code nor its symbols belong to the production firmware or worker.
    let source = "../../../../tests/control/g1/firmware.c";
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-changed=../../../../tests/control/g1/firmware.h");
    cc::Build::new()
        .file(source)
        .std("c11")
        .compile("g1_fixture");
}
