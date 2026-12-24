//! Only this MSVC test worker can build and load the fixed C fixture. There
//! is intentionally no general project-controlled DLL loader in the product.
use super::{Witness, WorkerProcess};
use anyhow::{Context, Result, bail, ensure};
use ddea_project::{Project, lock_project};
use ddea_runtime::{BuildInputs, NativeAction, NativeBoundary, TrustGate, build_cache_key};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    mem::{align_of, offset_of, size_of},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{Diagnostics::Debug::*, LibraryLoader::*, Threading::CREATE_NO_WINDOW},
};

const SOURCE: &str = include_str!("../../../../tests/platform/native/fixture.c");
const INTERFACE: &str = include_str!("../../../../tests/platform/native/abi.h.in");
const CL: &str = env!("DDEA_FIXTURE_CL");
const LINK: &str = env!("DDEA_FIXTURE_LINK");
const TOOLS: &str = env!("DDEA_FIXTURE_TOOLS");

fn inputs() -> BuildInputs {
    let version = Path::new(TOOLS)
        .ancestors()
        .nth(3)
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy();
    BuildInputs {
        sources: vec!["fixture.c".into()],
        headers: vec!["block.h".into(), "gain.h".into()],
        generated_interface: "abi.h".into(),
        toolchain: format!("MSVC {version}:{CL}:{LINK}"),
        architecture: env::consts::ARCH.into(),
        options: [
            "/nologo",
            "/TC",
            "/X",
            "/LD",
            "/Od",
            "/Z7",
            "/Zl",
            "fixture.c",
            "/link",
            "/NOENTRY",
            "/NODEFAULTLIB",
            "/DEBUG:FULL",
            "/INCREMENTAL:NO",
            "/PDB:fixture.pdb",
            "/OUT:fixture.dll",
        ]
        .map(String::from)
        .into(),
    }
}

fn scratch(pid: u32) -> PathBuf {
    env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("fixture-{pid}"))
}

fn pin(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    ensure!(file.metadata()?.is_file(), "Invalid fixture file");
    Ok(file)
}

fn stage_file(path: &Path, bytes: &[u8]) -> Result<File> {
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(path)?;
    out.write_all(bytes)?;
    drop(out);
    let mut pinned = pin(path)?;
    let mut actual = Vec::new();
    pinned.read_to_end(&mut actual)?;
    ensure!(actual == bytes, "Staged fixture differs from template");
    Ok(pinned)
}

fn verify_tools() -> Result<()> {
    lock_project(&Project { source: Path::new(TOOLS).join("tools.ddea"),
        document: json!({"resources":[{"relativePath":"cl.exe","sha256":CL}, {"relativePath":"link.exe","sha256":LINK}]})
    }).context("Configured MSVC binaries changed")?;
    Ok(())
}

fn compile(root: &Path, inputs: &BuildInputs) -> Result<()> {
    let mut compiler = Command::new(Path::new(TOOLS).join("cl.exe"))
        .args(&inputs.options)
        .env_clear()
        .env("PATH", TOOLS)
        .env("SystemRoot", env::var_os("SystemRoot").unwrap())
        .env("TMP", root)
        .env("TEMP", root)
        .current_dir(root)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(File::create(root.join("compiler.log"))?)
        .stderr(File::create(root.join("compiler.err"))?)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = compiler.try_wait()? {
            ensure!(
                status.success(),
                "Fixture compilation failed: {} {}",
                String::from_utf8_lossy(&fs::read(root.join("compiler.log"))?),
                String::from_utf8_lossy(&fs::read(root.join("compiler.err"))?)
            );
            return Ok(());
        }
        if Instant::now() >= deadline {
            let _ = compiler.kill();
            compiler.wait()?;
            bail!("Compiler timeout");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[repr(C)]
#[derive(Default)]
struct State {
    sum: i32,
    count: i32,
}

// Input, Output and Params each contain just one int32, passed by pointer.
type Step = unsafe extern "C" fn(f64, f64, *const i32, *mut i32, *mut State, *const i32);

struct Module(HMODULE);
impl Drop for Module {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0);
        }
    }
}

impl Module {
    fn load(path: &Path) -> Result<Self> {
        let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let dll =
            unsafe { LoadLibraryExW(path.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        ensure!(
            !dll.is_null(),
            "Cannot load fixture.dll: {}",
            io::Error::last_os_error()
        );
        Ok(Self(dll))
    }

    fn bind(&self) -> Result<Step> {
        let machine = if cfg!(target_arch = "x86_64") {
            0x8664
        } else {
            0xaa64
        };
        let expected = [
            ("version", 1),
            ("machine", machine),
            ("convention", 1),
            ("type", 1),
            ("width", size_of::<i32>()),
            ("input_size", size_of::<i32>()),
            ("output_size", size_of::<i32>()),
            ("params_size", size_of::<i32>()),
            ("state_size", size_of::<State>()),
            ("state_alignment", align_of::<State>()),
            ("count_offset", offset_of!(State, count)),
        ];
        // The pinned template exports a contiguous C struct of 11 unsigned
        // fields. No function is called until all descriptor fields agree.
        unsafe {
            let descriptor = GetProcAddress(self.0, c"ddea_descriptor".as_ptr().cast())
                .context("PI1/fixture.dll: missing descriptor")?;
            let actual = &*(descriptor as *const [u32; 11]);
            for (value, (name, expected)) in actual.iter().zip(expected) {
                ensure!(*value as usize == expected, "PI1/fixture.dll: ABI {name}");
            }
            let step = GetProcAddress(self.0, c"ddea_step".as_ptr().cast())
                .context("PI1/fixture.dll: missing ddea_step")?;
            Ok(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                Step,
            >(step))
        }
    }
}

struct Fixture {
    root: PathBuf,
    inputs: BuildInputs,
    builder: TrustGate,
    loader: TrustGate,
    pins: Vec<File>,
    key: String,
    artifact: String,
    builds: usize,
}

impl Fixture {
    fn stage(&mut self, gain: i32, defect: &str) -> Result<()> {
        let block = format!(
            "#include \"gain.h\"\n#define BAD_VERSION {}\n#define BAD_LAYOUT {}\n#define MISSING_STEP {}\n",
            u8::from(defect == "version"),
            u8::from(defect == "count_offset"),
            u8::from(defect == "missing")
        );
        let files = [
            ("fixture.c", SOURCE.to_owned()),
            ("abi.h", INTERFACE.replace("@abi_version@", "1")),
            ("block.h", block),
            ("gain.h", format!("#define GAIN {gain}\n")),
        ];
        self.pins.clear();
        for (name, data) in files {
            let path = self.root.join(name);
            if path.exists() {
                fs::remove_file(&path)?;
            }
            self.pins.push(stage_file(&path, data.as_bytes())?);
        }
        Ok(())
    }

    fn approve(&mut self) -> Result<()> {
        self.builder = TrustGate::approve_fixture(&self.root, &self.inputs, NativeAction::Build)?;
        self.loader = TrustGate::approve_fixture(&self.root, &self.inputs, NativeAction::Load)?;
        Ok(())
    }

    fn authorize(&self, action: NativeAction) -> Result<()> {
        verify_tools()?;
        let gate = match action {
            NativeAction::Build => &self.builder,
            NativeAction::Load => &self.loader,
        };
        gate.authorize(
            &self.root,
            &self.inputs,
            action,
            NativeBoundary::FixtureWorker,
        )
        .context("Approval expired")
    }

    fn artifact(&self) -> Result<String> {
        let snapshot = lock_project(&Project {
            source: self.root.join("output.ddea"),
            document: json!({"resources":[{"relativePath":"fixture.dll"},{"relativePath":"fixture.pdb"}]}),
        })?;
        Ok(snapshot["digest"].as_str().unwrap().into())
    }

    fn build(&mut self) -> Result<()> {
        self.authorize(NativeAction::Build)?;
        let key = build_cache_key(&self.root, &self.inputs)?;
        if key == self.key {
            ensure!(self.artifact()? == self.artifact, "Stale cached artifact");
            return Ok(());
        }
        for name in ["fixture.dll", "fixture.pdb"] {
            let path = self.root.join(name);
            if path.exists() {
                fs::remove_file(path)?;
            }
        }
        compile(&self.root, &self.inputs)?;
        let mut signature = [0; 24];
        File::open(self.root.join("fixture.pdb"))?.read_exact(&mut signature)?;
        ensure!(
            &signature == b"Microsoft C/C++ MSF 7.00",
            "Missing debug symbols"
        );
        self.artifact = self.artifact()?;
        self.key = key;
        self.builds += 1;
        Ok(())
    }

    fn run(&self, gain: i32, crash: bool) -> Result<()> {
        self.authorize(NativeAction::Load)?;
        let path = self.root.join("fixture.dll");
        let _pin = pin(&path)?;
        ensure!(
            !self.key.is_empty()
                && build_cache_key(&self.root, &self.inputs)? == self.key
                && self.artifact()? == self.artifact,
            "Stale cached artifact"
        );
        let module = Module::load(&path)?;
        let step = module.bind()?;
        let (mut a, mut b) = (State::default(), State::default());
        let (input, params, mut output) = (2, 3, 0);
        // The null case is the fixture's explicit fault-injection contract.
        unsafe {
            step(
                0.0,
                1.0,
                if crash { null() } else { &input },
                &mut output,
                &mut a,
                &params,
            );
            step(1.0, 1.0, &input, &mut output, &mut a, &params);
            ensure!(
                output == 12 * gain && a.count == 2,
                "Wrong instance A result"
            );
            step(0.0, 1.0, &input, &mut output, &mut b, &params);
            ensure!(
                output == 6 * gain && b.count == 1 && a.sum == 12 * gain,
                "Instance state leaked"
            );
        }
        Ok(())
    }
}

fn rejected(result: Result<()>, expected: &str) -> Result<()> {
    let error = result.expect_err("Expected native operation to be rejected");
    ensure!(error.to_string().contains(expected), "{error:#}");
    Ok(())
}

pub fn exercise(crash: bool) -> Result<()> {
    // The compiler must not inherit the worker protocol pipes.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        for handle in [
            io::stdin().as_raw_handle(),
            io::stdout().as_raw_handle(),
            io::stderr().as_raw_handle(),
        ] {
            ensure!(
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) != 0,
                "Cannot restrict worker handles"
            );
        }
    }
    let mut fixture = Fixture {
        root: scratch(process::id()),
        inputs: inputs(),
        builder: TrustGate::default(),
        loader: TrustGate::default(),
        pins: Vec::new(),
        key: String::new(),
        artifact: String::new(),
        builds: 0,
    };
    fixture.stage(1, "")?;
    fixture.approve()?;
    fixture.build()?;
    fixture.run(1, crash)?;
    fixture.build()?;
    fixture.run(1, false)?;
    ensure!(fixture.builds == 1, "Cache miss for identical build");
    OpenOptions::new()
        .append(true)
        .open(fixture.root.join("fixture.dll"))?
        .write_all(b"X")?;
    rejected(fixture.run(1, false), "Stale cached artifact")?;
    rejected(fixture.build(), "Stale cached artifact")?;
    fixture.stage(2, "")?;
    rejected(fixture.build(), "Approval expired")?;
    rejected(fixture.run(1, false), "Approval expired")?;
    fixture.approve()?;
    fixture.build()?;
    fixture.run(2, false)?;
    ensure!(
        fixture.builds == 2,
        "Indirect header change did not rebuild"
    );
    for (defect, expected) in [
        ("version", "ABI version"),
        ("count_offset", "ABI count_offset"),
        ("missing", "missing ddea_step"),
    ] {
        fixture.stage(2, defect)?;
        fixture.approve()?;
        fixture.build()?;
        rejected(fixture.run(2, false), expected)?;
    }
    Ok(())
}

pub fn test(exe: &Path) -> Result<()> {
    for crash in [false, true] {
        let child = WorkerProcess::new(exe, "native", Duration::from_secs(60))?;
        let start = child.request(1, "start", &Value::Null)?;
        let witness = Witness::new(&start);
        let root = scratch(start["pid"].as_u64().unwrap() as u32);
        let _dir = tempfile::Builder::new()
            .prefix(root.file_name().unwrap())
            .rand_bytes(0)
            .tempdir_in(root.parent().unwrap())?;
        if crash {
            rejected(
                child.request(2, "step", &json!("native-crash")).map(|_| ()),
                "Worker",
            )?;
            ensure!(
                witness.exited() == EXCEPTION_ACCESS_VIOLATION as u32,
                "Expected worker access violation"
            );
        } else {
            assert_eq!(child.request(2, "step", &json!("suite"))?, true);
            child.request(3, "finish", &Value::Null)?;
        }
    }
    println!("Native MSVC DLL, PDB, ABI, pinned cache and access-violation isolation passed");
    Ok(())
}
