//! Static C ABI fixture for the ideal synchronous control tests only.
use ddea_control::{
    CBlock, CBlockDescriptor, CBlockPorts, CCallbacks, FieldLayout, FieldType, PortSpec,
    StructLayout,
};
use std::ffi::{CStr, c_char, c_void};

#[repr(C)]
struct Field {
    id: *const c_char,
    kind: i32,
    offset: usize,
    size: usize,
    alignment: usize,
}
#[repr(C)]
struct Layout {
    fields: *const Field,
    count: usize,
    size: usize,
    alignment: usize,
}
#[repr(C)]
struct Abi {
    version: u32,
    platform: *const c_char,
    convention: *const c_char,
    inputs: Layout,
    outputs: Layout,
    state_size: usize,
}

unsafe extern "C" {
    static g1_firmware_abi: Abi;
    fn g1_init(state: *mut c_void, params: *const c_void, output: *mut c_void);
    fn g1_step(
        t: f64,
        dt: f64,
        input: *const c_void,
        output: *mut c_void,
        state: *mut c_void,
        params: *const c_void,
    );
}

pub fn ports() -> CBlockPorts {
    CBlockPorts {
        inputs: vec![PortSpec::new("vout", FieldType::F64, 1)],
        outputs: vec![
            PortSpec::new("duty", FieldType::F64, 1),
            PortSpec::new("integral", FieldType::F64, 1),
            PortSpec::new("frozen", FieldType::U8, 1),
        ],
    }
}

pub fn descriptor() -> CBlockDescriptor {
    // SAFETY: the linked fixture's descriptor, arrays and NUL-terminated
    // strings are immutable static objects defined together in firmware.c.
    let abi = unsafe { &g1_firmware_abi };
    let text = |ptr| unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
    let layout = |record: &Layout| {
        let fields = unsafe { std::slice::from_raw_parts(record.fields, record.count) };
        StructLayout {
            fields: fields
                .iter()
                .map(|f| {
                    let kind = match f.kind {
                        0 => FieldType::F64,
                        1 => FieldType::U8,
                        _ => panic!("unknown fixture scalar"),
                    };
                    FieldLayout {
                        port: PortSpec::new(text(f.id), kind, 1),
                        offset: f.offset,
                        size: f.size,
                        alignment: f.alignment,
                    }
                })
                .collect(),
            size: record.size,
            alignment: record.alignment,
        }
    };
    CBlockDescriptor {
        abi_version: abi.version,
        platform: text(abi.platform),
        calling_convention: text(abi.convention),
        inputs: layout(&abi.inputs),
        outputs: layout(&abi.outputs),
    }
}

pub fn firmware(requested: &CBlockPorts) -> Result<CBlock, String> {
    // SAFETY: this statically linked C11 fixture transfers exactly the sizes
    // declared by its descriptor via memcpy. State is instance-local, and
    // callbacks cannot retain pointers or unload while a block is alive.
    unsafe {
        CBlock::new(
            requested,
            &descriptor(),
            CCallbacks {
                step: Some(g1_step),
                init: Some(g1_init),
                state_size: g1_firmware_abi.state_size,
                reentrant: true,
                ..Default::default()
            },
            vec![],
        )
    }
}
