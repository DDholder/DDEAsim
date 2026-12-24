//! Pin MSVC for the isolated native integration test. This does not compile
//! any fixture or load native code in the application.
use sha2::{Digest, Sha256};
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
        || env::var("CARGO_CFG_TARGET_POINTER_WIDTH").as_deref() != Ok("64")
    {
        return;
    }
    let target = env::var("TARGET").unwrap();
    let compiler = cc::windows_registry::find_tool(&target, "cl.exe")
        .expect("MSVC required for native fixture");
    let tools = compiler.path().parent().unwrap();
    println!("cargo:rustc-env=DDEA_FIXTURE_TOOLS={}", tools.display());
    for (name, variable) in [("cl.exe", "CL"), ("link.exe", "LINK")] {
        let path = tools.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let digest = Sha256::digest(fs::read(path).expect("read MSVC tool"));
        println!("cargo:rustc-env=DDEA_FIXTURE_{variable}={digest:x}");
    }
}
