use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};

const DLL: &str = "ddea_g1_firmware.dll";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("TARGET").unwrap() != "x86_64-pc-windows-msvc" {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut source_time = fs::metadata("build.rs").unwrap().modified().unwrap();
    // Compile only these vetted sources, never project-supplied code. Stage the
    // verified bytes (allow Git CRLF checkouts) so cl reads that exact input.
    for (name, expected) in [
        (
            "firmware.c",
            "193b0ae895dbdbb446ddb1ed9ce259de1269307fa2ff97a9c8ea4faa9a2ada61",
        ),
        (
            "firmware.h",
            "37eeb4859a9b80cb9b95a62013bfb951cdae9e26fcff3e5cce20ff2cc22c5bbe",
        ),
    ] {
        let source = format!("../../libs/g1/control/{name}");
        println!("cargo:rerun-if-changed={source}");
        source_time = source_time.max(fs::metadata(&source).unwrap().modified().unwrap());
        let text = fs::read_to_string(source).unwrap().replace("\r\n", "\n");
        assert_eq!(
            format!("{:x}", Sha256::digest(text.as_bytes())),
            expected,
            "unapproved G1 source: {name}"
        );
        fs::write(out.join(name), text).unwrap();
    }
    let compiler = cc::Build::new().no_default_flags(true).get_compiler();
    assert!(compiler.is_like_msvc());
    let status = compiler
        .to_command()
        .current_dir(&out)
        .args([
            "/nologo",
            "/TC",
            "/std:c11",
            "/O2",
            "/fp:precise",
            "/MT",
            "/LD",
            "firmware.c",
            "/link",
            "/Brepro",
            "/INCREMENTAL:NO",
            "/OUT:ddea_g1_firmware.dll",
        ])
        .status()
        .expect("cannot invoke MSVC for G1 firmware");
    assert!(status.success(), "G1 DLL build failed");

    // Hash the linker output, not any existing sidecar in the deployment path.
    let image = fs::read(out.join(DLL)).unwrap();
    println!(
        "cargo:rustc-env=G1_FIRMWARE_SHA256={:x}",
        Sha256::digest(&image)
    );
    let profile = out.ancestors().nth(3).expect("Cargo profile directory");
    for directory in [profile.to_owned(), profile.join("deps")] {
        fs::create_dir_all(&directory).unwrap();
        let dest = directory.join(DLL);
        // Cargo normally tracks only Rust outputs. A missing sidecar must
        // trigger a trusted rebuild, but a present identical one keeps its mtime.
        println!("cargo:rerun-if-changed={}", dest.display());
        if fs::read(&dest).ok().as_ref() != Some(&image) {
            // Rename rather than truncating an existing path (possibly a link).
            let staged = out.join("deploy.dll");
            fs::write(&staged, &image).unwrap();
            // Preserve the latest source timestamp on this reproducible copy.
            // Cargo compares tracked files against build *start*, so using the
            // write time here would cause a second build after every deployment.
            fs::File::options()
                .write(true)
                .open(&staged)
                .unwrap()
                .set_modified(source_time)
                .unwrap();
            fs::rename(&staged, &dest).expect("cannot deploy G1 firmware beside executables");
        }
    }
}
