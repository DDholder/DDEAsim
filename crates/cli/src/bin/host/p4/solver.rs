//! One explicitly authorized shared library in one disposable process per job.
use super::{digest, save};
use anyhow::{Context, Result, bail, ensure};
use ddea_project::{local_root, read_json};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf, absolute};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub(super) struct Solver {
    library: PathBuf,
    sha256: String,
}

impl Solver {
    pub(super) fn authorize(library: &Path, sha256: &str) -> Result<Self> {
        let library = absolute(library)?;
        ensure!(
            local_root(&library) && library.is_file(),
            "Expected local solver library"
        );
        let sha256 = sha256.to_ascii_lowercase();
        let mut hash = Sha256::new();
        io::copy(&mut File::open(&library)?, &mut hash)?;
        ensure!(
            format!("{:x}", hash.finalize()) == sha256,
            "Solver SHA256 differs from grant"
        );
        Ok(Self { library, sha256 })
    }

    pub(super) fn run(
        &self,
        dir: &Path,
        netlist: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let dir = absolute(dir)?;
        let deck = dir.join("input.cir");
        let raw = dir.join("raw.json");
        let deck_sha = digest(netlist.as_bytes());
        File::create_new(&deck)?.write_all(netlist.as_bytes())?;
        ensure!(!cancelled(), "Cancelled before solver launch");
        let worker = std::env::current_exe()?
            .with_file_name(format!("ddea_spice{}", std::env::consts::EXE_SUFFIX));
        let start = Instant::now();
        // Do not inherit user startup scripts, library search paths or thread
        // settings. Set these before launch, including for DLLs with a private CRT.
        let mut command = Command::new(worker);
        command.env_clear();
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        for key in [
            "SPICE_SCRIPTS",
            "SPICE_USERINIT_DIR",
            "HOME",
            "USERPROFILE",
            "SPICE_LIB_DIR",
        ] {
            command.env(key, ".");
        }
        let mut child = command
            .arg(&self.library)
            .arg(deck)
            .arg(&raw)
            .arg(&self.sha256)
            .arg(&deck_sha)
            .current_dir(&dir)
            .env("OMP_NUM_THREADS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create_new(dir.join("solver.log"))?)
            .spawn()
            .context("Start ddea_spice")?;
        let (status, interrupted) = loop {
            let poll = child.try_wait();
            if let Ok(Some(status)) = poll {
                break (status, None);
            }
            let cancel = cancelled();
            if poll.is_err() || cancel || start.elapsed() > Duration::from_secs(60) {
                let _ = child.kill();
                let status = child.wait()?;
                poll?;
                break (status, Some(if cancel { "cancelled" } else { "timed out" }));
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let resource = json!({"pid":child.id(),"solverMs":start.elapsed().as_secs_f64()*1000.,
            "peakWorkerBytes":peak_bytes(&child),"threads":1,"librarySha256":self.sha256,
            "netlistSha256":deck_sha,"exitCode":status.code(),"interrupted":interrupted});
        save(&dir, "process.json", &resource)?;
        if let Some(reason) = interrupted {
            bail!("Solver {reason}");
        }
        ensure!(
            status.success(),
            "Solver exited with {status}; see solver.log"
        );
        let mut wave = read_json(raw)?;
        ensure!(wave["solver"].is_string(), "Missing solver identity");
        wave["process"] = resource;
        Ok(wave)
    }
}

#[cfg(windows)]
fn peak_bytes(child: &Child) -> Option<usize> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    let mut mem = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: the child handle stays open through this query, even after wait.
    let ok = unsafe {
        GetProcessMemoryInfo(
            child.as_raw_handle(),
            &mut mem,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    };
    (ok != 0).then_some(mem.PeakWorkingSetSize)
}

#[cfg(not(windows))]
fn peak_bytes(_: &Child) -> Option<usize> {
    None
}
