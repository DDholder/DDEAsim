//! One already-authorized, generated transient deck per process. The parent
//! owns the private working directory, timeout, cancellation and publication.
mod spice;

use anyhow::{Context, Result, ensure};
use libloading::Library;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Write},
    path::Path,
};

// The official Windows 46 DLL crashes when given the pre-Init nospinit
// switch. ivars.c, cpitf.c and sharedspice.c consult these inherited CRT
// variables and cwd. Block the three file names through Init, even against
// a late write in the private job directory. Never fall back for other DLLs.
#[cfg(windows)]
fn isolate_win46() -> Result<Vec<File>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
    for name in [
        "SPICE_SCRIPTS",
        "SPICE_USERINIT_DIR",
        "SPICE_LIB_DIR",
        "HOME",
        "USERPROFILE",
    ] {
        ensure!(
            std::env::var_os(name).is_some_and(|v| v == "."),
            "Unsafe ngspice startup environment: {name}"
        );
    }
    ["spinit", ".spiceinit", "spice.rc"]
        .into_iter()
        .map(|name| {
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .share_mode(0)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
                .open(name)
                .with_context(|| format!("Cannot isolate ngspice startup script: {name}"))
        })
        .collect()
}

fn pin(path: &Path, expected: &str) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = options.open(path)?;
    ensure!(file.metadata()?.is_file(), "Expected regular library file");
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    ensure!(
        format!("{:x}", hash.finalize()) == expected,
        "Library SHA256 mismatch: {}",
        path.display()
    );
    Ok(file)
}

fn load(path: &Path, expected: &str) -> Result<Library> {
    ensure!(path.is_absolute(), "Expected absolute library path");
    let _pin = pin(path, expected)?;
    #[cfg(windows)]
    {
        use libloading::os::windows::Library as WinLibrary;
        use windows_sys::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32;
        // The official 46 build needs one non-system DLL. Preload exactly that
        // pinned image, never add the package directory or cwd to DLL search.
        const NG46: &str = "e5ef5b70cfd08a63cdfdb40fa2b610735921f624c53848363f33b20d05169576";
        const OMP46: &str = "644c49149f8a5d9275a83e9331a0adbd14620f930190e985d30b842107123597";
        ensure!(
            expected == NG46,
            "Unsupported Windows solver; expected the pinned ngspice 46 Win64 DLL"
        );
        // LoadLibraryExW would append .dll to an extensionless path, opening
        // a different file from the one hashed above.
        ensure!(
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dll")),
            "Expected a .dll file"
        );
        let omp = path.with_file_name("libomp140.x86_64.dll");
        let _omp_pin = pin(&omp, OMP46).context("Invalid ngspice OpenMP dependency")?;
        // SAFETY: absolute path to the pinned runtime, no cwd/PATH search.
        let _omp = unsafe { WinLibrary::load_with_flags(omp, LOAD_LIBRARY_SEARCH_SYSTEM32)? };
        // SAFETY: the caller authorized this image, held without write/delete
        // sharing through LoadLibraryEx. The loader retains its dependencies.
        Ok(unsafe { WinLibrary::load_with_flags(path, LOAD_LIBRARY_SEARCH_SYSTEM32)? }.into())
    }
    #[cfg(not(windows))]
    {
        // SAFETY: the supervisor supplies a trusted, immutable library install.
        Ok(unsafe { Library::new(path)? })
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    ensure!(
        args.len() == 5,
        "Usage: ddea_spice LIB NETLIST OUTPUT LIB_SHA256 NETLIST_SHA256"
    );
    let text = fs::read_to_string(&args[1]).context("Cannot read netlist")?;
    ensure!(
        format!("{:x}", Sha256::digest(text.as_bytes())).as_str() == args[4],
        "Netlist SHA256 mismatch"
    );
    let mut deck = spice::Deck::parse(&text)?;
    let hash = args[3].to_str().context("Invalid library SHA256")?;
    let library = load(Path::new(&args[0]), hash).context("Cannot load libngspice")?;
    #[cfg(windows)]
    let _guards = isolate_win46()?;
    let result = deck.run(&library)?;
    let mut output =
        BufWriter::new(File::create_new(&args[2]).context("Cannot create solver output")?);
    serde_json::to_writer(&mut output, &result)?;
    output.flush()?;
    Ok(())
}
