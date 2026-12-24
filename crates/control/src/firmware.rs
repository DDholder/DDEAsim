//! The only loadable G1 image is the fixed, build-pinned sidecar. No path or
//! approval is taken from a model, command line or environment variable.
use crate::{
    CBlock, CBlockDescriptor, CBlockPorts, CCallbacks, CInit, CStep, FieldLayout, FieldType,
    PortSpec, Result, StructLayout,
};
use ddea_project::{Project, lock_project};
use libloading::os::windows::Library;
use serde_json::json;
use std::{
    ffi::{CStr, c_char},
    fs::{File, OpenOptions},
    os::windows::fs::OpenOptionsExt,
};
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ},
    System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32,
};

#[repr(C)]
struct Record {
    size: usize,
    alignment: usize,
    offset: usize,
    scalar_size: usize,
    scalar_alignment: usize,
}
#[repr(C)]
struct Descriptor {
    version: u32,
    platform: *const c_char,
    convention: *const c_char,
    input: Record,
    output: Record,
    state_size: usize,
}
impl Record {
    fn layout(&self, id: &str) -> StructLayout {
        StructLayout {
            size: self.size,
            alignment: self.alignment,
            fields: vec![FieldLayout {
                port: PortSpec::new(id, FieldType::F64, 1),
                offset: self.offset,
                size: self.scalar_size,
                alignment: self.scalar_alignment,
            }],
        }
    }
}

pub(crate) struct Firmware {
    // Fields drop in declaration order. Never unload before CBlock::drop.
    block: CBlock,
    _module: Library,
    _pin: File,
}
impl Firmware {
    pub(crate) fn load() -> Result<Self> {
        const NAME: &str = "ddea_g1_firmware.dll";
        let exe = std::env::current_exe().map_err(|e| format!("Cannot locate G1 worker: {e}"))?;
        let dll = exe.with_file_name(NAME);
        let pin = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&dll)
            .map_err(|e| format!("Cannot pin G1 firmware: {e}"))?;
        // Reuse the platform's single-link, reparse-point and SHA-256 checks.
        let trusted = Project {
            source: exe,
            document: json!({"resources": [{"relativePath": NAME, "sha256": env!("G1_FIRMWARE_SHA256")}]}),
        };
        lock_project(&trusted).map_err(|e| format!("G1 firmware rejected: {e}"))?;
        // SAFETY: checked against the trusted build image and held open with no
        // write/delete sharing. Its only dependencies are Windows system DLLs.
        let module = unsafe { Library::load_with_flags(&dll, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .map_err(|e| format!("Cannot load G1 firmware: {e}"))?;
        let invalid = |e| format!("Invalid G1 firmware exports: {e}");
        // SAFETY: types mirror the fixed C header and the two __cdecl exports.
        // Descriptor strings and callbacks stay valid while `module` is owned.
        let (abi, step, init) = unsafe {
            (
                &**module
                    .get::<*const Descriptor>(b"g1_descriptor\0")
                    .map_err(invalid)?,
                *module.get::<CStep>(b"g1_step\0").map_err(invalid)?,
                *module.get::<CInit>(b"g1_init\0").map_err(invalid)?,
            )
        };
        if abi.state_size != size_of::<f64>() || abi.platform.is_null() || abi.convention.is_null()
        {
            return Err("Invalid G1 firmware exports or state size".into());
        }
        let actual = CBlockDescriptor {
            abi_version: abi.version,
            platform: unsafe { CStr::from_ptr(abi.platform) }
                .to_string_lossy()
                .into_owned(),
            calling_convention: unsafe { CStr::from_ptr(abi.convention) }
                .to_string_lossy()
                .into_owned(),
            inputs: abi.input.layout("vout"),
            outputs: abi.output.layout("duty"),
        };
        let ports = CBlockPorts {
            inputs: vec![PortSpec::new("vout", FieldType::F64, 1)],
            outputs: vec![PortSpec::new("duty", FieldType::F64, 1)],
        };
        let callbacks = CCallbacks {
            step: Some(step),
            init: Some(init),
            state_size: abi.state_size,
            reentrant: true,
            ..Default::default()
        };
        // SAFETY: the known image uses memcpy, no shared globals and per-block state.
        let block = unsafe { CBlock::new(&ports, &actual, callbacks, vec![]) }?;
        Ok(Self {
            block,
            _module: module,
            _pin: pin,
        })
    }
    pub(crate) fn step(&mut self, t: f64, dt: f64, v: f64) -> Result<f64> {
        let values = self.block.step(t, dt, &[("vout".into(), vec![v])].into())?;
        Ok(values["duty"][0])
    }
}
