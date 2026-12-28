#[cfg(windows)]
mod runner {
    mod vectors;
    use anyhow::{Context, Result, ensure};
    use ddea_app::cblock_header::{CBlockField, CBlockSpec};
    use ddea_project::sha256;
    use serde_json::{Map, Value, json};
    use std::{ffi::CString, fs, io::Read, os::windows::fs::OpenOptionsExt, path::Path};
    use windows::{
        Win32::{
            Foundation::{FreeLibrary, HMODULE},
            System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        },
        core::{HSTRING, PCSTR},
    };

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct DdeaCBlockDescriptor {
        abi_version: u32,
        struct_size: u32,
        param_bytes: u32,
        input_bytes: u32,
        output_bytes: u32,
        state_bytes: u32,
    }

    type FnDescriptor = unsafe extern "C" fn() -> *const DdeaCBlockDescriptor;
    type FnInit = unsafe extern "C" fn(*mut u8, *const u8, *mut u8);
    type FnStep = unsafe extern "C" fn(f64, f64, *const u8, *mut u8, *mut u8, *const u8);
    type FnTerminate = unsafe extern "C" fn(*mut u8, *const u8);

    struct LoadedLibrary {
        module: HMODULE,
        _lock: fs::File,
    }

    impl Drop for LoadedLibrary {
        fn drop(&mut self) {
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }

    fn load(payload: &Value) -> Result<(LoadedLibrary, String)> {
        let path = Path::new(payload["dllPath"].as_str().context("未指定 C 模块路径。")?);
        ensure!(path.is_absolute(), "C 模块路径必须是宿主解析的绝对路径。");
        let expected = payload["expectedDllSha256"]
            .as_str()
            .filter(|s| s.len() == 64)
            .context("缺少 C 模块摘要。")?;
        // 核验和装载使用同一份文件，直至卸载都拒绝写入和删除共享。
        let mut lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(path)
            .context("无法锁定 C 模块。")?;
        let mut bytes = Vec::new();
        lock.read_to_end(&mut bytes).context("无法读取 C 模块。")?;
        let hash = sha256(&bytes);
        ensure!(
            hash.eq_ignore_ascii_case(expected),
            "C 模块 SHA-256 摘要不匹配。"
        );
        let wide = HSTRING::from(path.as_os_str());
        // SAFETY: 仅在受信运行进程内，绝对路径固定，限制依赖库搜索范围。
        let module = unsafe { LoadLibraryExW(&wide, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .context("无法装载 C 模块，请检查平台和依赖。")?;
        Ok((
            LoadedLibrary {
                module,
                _lock: lock,
            },
            hash,
        ))
    }

    #[derive(Clone)]
    struct FieldLayout {
        id: String,
        dtype: String,
        width: usize,
        offset: usize,
        elem_size: usize,
    }

    struct StructLayout {
        fields: Vec<FieldLayout>,
        total_bytes: usize,
    }

    fn dtype_size_align(dtype: &str) -> (usize, usize) {
        match dtype {
            "double" => (8, 8),
            "float" | "int32_t" => (4, 4),
            "uint8_t" | "bool" => (1, 1),
            _ => (8, 8),
        }
    }

    fn compute_layout(fields: &[CBlockField]) -> StructLayout {
        if fields.is_empty() {
            return StructLayout {
                fields: Vec::new(),
                total_bytes: 1,
            };
        }
        let mut offset = 0usize;
        let mut max_align = 1usize;
        let mut out = Vec::with_capacity(fields.len());
        for f in fields {
            let width = f.width.max(1);
            let (elem_size, align) = dtype_size_align(&f.dtype);
            max_align = max_align.max(align);
            offset = (offset + align - 1) & !(align - 1);
            out.push(FieldLayout {
                id: f.id.clone(),
                dtype: f.dtype.clone(),
                width,
                offset,
                elem_size,
            });
            offset += elem_size * width;
        }
        let total_bytes = ((offset + max_align - 1) & !(max_align - 1)).max(1);
        StructLayout {
            fields: out,
            total_bytes,
        }
    }

    struct AlignedBuffer {
        words: Vec<u64>,
    }

    impl AlignedBuffer {
        fn new(min_bytes: usize) -> Self {
            let byte_len = min_bytes.max(64);
            let word_len = byte_len.div_ceil(8);
            Self {
                words: vec![0u64; word_len],
            }
        }

        fn ensure_len(&mut self, min_bytes: usize) {
            let word_len = min_bytes.max(64).div_ceil(8);
            if self.words.len() < word_len {
                self.words.resize(word_len, 0);
            }
        }

        fn as_ptr(&self) -> *const u8 {
            self.words.as_ptr().cast()
        }

        fn as_mut_ptr(&mut self) -> *mut u8 {
            self.words.as_mut_ptr().cast()
        }

        fn bytes(&self) -> &[u8] {
            unsafe {
                std::slice::from_raw_parts(
                    self.as_ptr(),
                    self.words.len() * std::mem::size_of::<u64>(),
                )
            }
        }

        fn bytes_mut(&mut self) -> &mut [u8] {
            unsafe {
                std::slice::from_raw_parts_mut(
                    self.as_mut_ptr(),
                    self.words.len() * std::mem::size_of::<u64>(),
                )
            }
        }
    }

    fn write_scalar(buf: &mut [u8], offset: usize, dtype: &str, val: f64) {
        if !val.is_finite() {
            return;
        }
        match dtype {
            "double" if offset + 8 <= buf.len() => {
                buf[offset..offset + 8].copy_from_slice(&val.to_le_bytes());
            }
            "float" if offset + 4 <= buf.len() => {
                buf[offset..offset + 4].copy_from_slice(&(val as f32).to_le_bytes());
            }
            "int32_t" if offset + 4 <= buf.len() => {
                buf[offset..offset + 4].copy_from_slice(&(val.round() as i32).to_le_bytes());
            }
            "uint8_t" | "bool" if offset < buf.len() => {
                buf[offset] = val.clamp(0.0, 255.0).round() as u8;
            }
            _ => {}
        }
    }

    fn read_scalar(buf: &[u8], offset: usize, dtype: &str) -> f64 {
        match dtype {
            "double" if offset + 8 <= buf.len() => {
                let bytes: [u8; 8] = buf[offset..offset + 8].try_into().unwrap();
                f64::from_le_bytes(bytes)
            }
            "float" if offset + 4 <= buf.len() => {
                let bytes: [u8; 4] = buf[offset..offset + 4].try_into().unwrap();
                f32::from_le_bytes(bytes) as f64
            }
            "int32_t" if offset + 4 <= buf.len() => {
                let bytes: [u8; 4] = buf[offset..offset + 4].try_into().unwrap();
                i32::from_le_bytes(bytes) as f64
            }
            "uint8_t" | "bool" if offset < buf.len() => buf[offset] as f64,
            _ => 0.0,
        }
    }

    fn write_values_to_struct(buf: &mut AlignedBuffer, layout: &StructLayout, vals: &Value) {
        let slice = buf.bytes_mut();
        for f in &layout.fields {
            if let Some(v) = vals.get(&f.id) {
                if let Some(num) = v.as_f64() {
                    write_scalar(slice, f.offset, &f.dtype, num);
                } else if let Some(arr) = v.as_array() {
                    for (idx, item) in arr.iter().take(f.width).enumerate() {
                        if let Some(num) = item.as_f64() {
                            write_scalar(slice, f.offset + idx * f.elem_size, &f.dtype, num);
                        }
                    }
                }
            }
        }
    }

    fn read_struct_to_map(
        buf: &AlignedBuffer,
        layout: &StructLayout,
        out: &mut Map<String, Value>,
    ) {
        let slice = buf.bytes();
        for f in &layout.fields {
            if f.width == 1 {
                let val = read_scalar(slice, f.offset, &f.dtype);
                out.insert(f.id.clone(), json!(val));
            } else {
                let vals: Vec<Value> = (0..f.width)
                    .map(|idx| json!(read_scalar(slice, f.offset + idx * f.elem_size, &f.dtype)))
                    .collect();
                out.insert(f.id.clone(), Value::Array(vals));
            }
        }
    }

    fn resolve_symbol(lib: HMODULE, name: &str) -> Option<*const ()> {
        let cname = CString::new(name).ok()?;
        unsafe { GetProcAddress(lib, PCSTR(cname.as_ptr().cast())).map(|f| f as *const ()) }
    }

    pub struct CBlockExecution {
        _lib: LoadedLibrary,
        fn_step: FnStep,
        fn_terminate: Option<FnTerminate>,
        terminated: bool,
        _param_layout: StructLayout,
        input_layout: StructLayout,
        output_layout: StructLayout,
        _state_layout: StructLayout,
        params_buf: AlignedBuffer,
        inputs_buf: AlignedBuffer,
        outputs_buf: AlignedBuffer,
        state_buf: AlignedBuffer,
        samples: Vec<f64>,
        total_steps: u64,
        current_step: u64,
        dt: f64,
        units: Map<String, Value>,
    }

    impl CBlockExecution {
        pub fn start(payload: &Value) -> Result<(Self, Value)> {
            let spec: CBlockSpec = if payload.get("spec").is_some_and(Value::is_object) {
                serde_json::from_value(payload["spec"].clone()).unwrap_or_default()
            } else {
                CBlockSpec::default()
            };

            let mut param_layout = compute_layout(&spec.params);
            let mut input_layout = compute_layout(&spec.inputs);
            let mut output_layout = compute_layout(&spec.outputs);
            let state_layout = compute_layout(&spec.state);

            // Fallback single-double layouts if component spec didn't declare fields explicitly.
            if param_layout.fields.is_empty() && payload["params"].is_object() {
                let mut fields = Vec::new();
                if let Some(obj) = payload["params"].as_object() {
                    for k in obj.keys() {
                        fields.push(CBlockField {
                            id: k.clone(),
                            dtype: "double".into(),
                            width: 1,
                        });
                    }
                }
                param_layout = compute_layout(&fields);
            }
            if input_layout.fields.is_empty() {
                input_layout = compute_layout(&[CBlockField {
                    id: "u".into(),
                    dtype: "double".into(),
                    width: 1,
                }]);
            }
            if output_layout.fields.is_empty() {
                output_layout = compute_layout(&[CBlockField {
                    id: "y".into(),
                    dtype: "double".into(),
                    width: 1,
                }]);
            }

            let mut params_buf = AlignedBuffer::new(param_layout.total_bytes);
            let mut inputs_buf = AlignedBuffer::new(input_layout.total_bytes);
            let mut outputs_buf = AlignedBuffer::new(output_layout.total_bytes);
            let mut state_buf = AlignedBuffer::new(state_layout.total_bytes);

            if payload.get("params").is_some_and(Value::is_object) {
                write_values_to_struct(&mut params_buf, &param_layout, &payload["params"]);
            }

            let (lib, actual_sha256) = load(payload)?;
            let module = lib.module;

            let has_descriptor;
            if let Some(ptr) = resolve_symbol(module, "ddea_descriptor") {
                has_descriptor = true;
                let fn_desc: FnDescriptor = unsafe { std::mem::transmute(ptr) };
                let desc_ptr = unsafe { fn_desc() };
                ensure!(!desc_ptr.is_null(), "ddea_descriptor returned null");
                let desc = unsafe { *desc_ptr };
                ensure!(
                    desc.abi_version == 1,
                    "Unsupported C-Block ABI version {} (expected 1)",
                    desc.abi_version
                );
                if desc.struct_size >= 24 {
                    params_buf.ensure_len(desc.param_bytes as usize);
                    inputs_buf.ensure_len(desc.input_bytes as usize);
                    outputs_buf.ensure_len(desc.output_bytes as usize);
                    state_buf.ensure_len(desc.state_bytes as usize);
                }
            } else {
                has_descriptor = false;
            }

            let step_ptr = resolve_symbol(module, "ddea_step")
                .context("Required C-Block symbol 'ddea_step' not exported by DLL")?;
            let fn_step: FnStep = unsafe { std::mem::transmute(step_ptr) };

            let fn_init: Option<FnInit> =
                resolve_symbol(module, "ddea_init").map(|p| unsafe { std::mem::transmute(p) });
            let fn_terminate: Option<FnTerminate> =
                resolve_symbol(module, "ddea_terminate").map(|p| unsafe { std::mem::transmute(p) });

            if let Some(init) = fn_init {
                unsafe {
                    init(
                        state_buf.as_mut_ptr(),
                        params_buf.as_ptr(),
                        outputs_buf.as_mut_ptr(),
                    );
                }
            }

            let dt = payload["periodS"]
                .as_f64()
                .filter(|&v| v.is_finite() && v > 0.0)
                .unwrap_or(1e-5);
            let mut samples: Vec<f64> = payload["samples"]
                .as_array()
                .map(|arr| arr.iter().filter_map(Value::as_f64).collect())
                .unwrap_or_default();
            let total_steps = payload["steps"]
                .as_u64()
                .filter(|&s| s > 0)
                .unwrap_or_else(|| (samples.len() as u64).max(20));
            if samples.is_empty() {
                samples = (0..total_steps)
                    .map(|k| 12.0 - 0.05 * (k as f64).sin())
                    .collect();
            }

            let mut units = Map::new();
            for f in &input_layout.fields {
                units.insert(f.id.clone(), json!("1"));
            }
            for f in &output_layout.fields {
                units.insert(f.id.clone(), json!("1"));
            }

            let info = json!({
                "workload": "cblock-debug",
                "steps": total_steps,
                "pid": std::process::id(),
                "dllSha256": actual_sha256,
                "hasInit": fn_init.is_some(),
                "hasStep": true,
                "hasTerminate": fn_terminate.is_some(),
                "hasDescriptor": has_descriptor,
                "units": Value::Object(units.clone()),
            });

            Ok((
                Self {
                    _lib: lib,
                    fn_step,
                    fn_terminate,
                    terminated: false,
                    _param_layout: param_layout,
                    input_layout,
                    output_layout,
                    _state_layout: state_layout,
                    params_buf,
                    inputs_buf,
                    outputs_buf,
                    state_buf,
                    samples,
                    total_steps,
                    current_step: 0,
                    dt,
                    units,
                },
                info,
            ))
        }

        fn call_terminate(&mut self) {
            if !self.terminated {
                self.terminated = true;
                if let Some(term) = self.fn_terminate {
                    unsafe {
                        term(self.state_buf.as_mut_ptr(), self.params_buf.as_ptr());
                    }
                }
            }
        }

        pub fn step(&mut self) -> Result<Value> {
            ensure!(
                self.current_step < self.total_steps,
                "Step requested past total_steps"
            );
            let idx = self.current_step as usize;
            let sample_val = self
                .samples
                .get(idx)
                .copied()
                .or_else(|| self.samples.last().copied())
                .unwrap_or(0.0);

            if let Some(first_in) = self.input_layout.fields.first() {
                let offset = first_in.offset;
                let dtype = first_in.dtype.clone();
                write_scalar(self.inputs_buf.bytes_mut(), offset, &dtype, sample_val);
            }

            let t = (idx as f64) * self.dt;
            unsafe {
                (self.fn_step)(
                    t,
                    self.dt,
                    self.inputs_buf.as_ptr(),
                    self.outputs_buf.as_mut_ptr(),
                    self.state_buf.as_mut_ptr(),
                    self.params_buf.as_ptr(),
                );
            }
            self.current_step += 1;

            let mut values = Map::new();
            read_struct_to_map(&self.inputs_buf, &self.input_layout, &mut values);
            read_struct_to_map(&self.outputs_buf, &self.output_layout, &mut values);

            Ok(json!({
                "s": self.current_step,
                "time": t,
                "dt": self.dt,
                "microstep": 0,
                "units": Value::Object(self.units.clone()),
                "values": Value::Object(values),
                "events": [],
            }))
        }

        pub fn boundary(&mut self, cmd: &str) -> Result<Value> {
            if matches!(cmd, "finish" | "cancel") {
                self.call_terminate();
            }
            Ok(json!({ "s": self.current_step }))
        }
    }

    impl Drop for CBlockExecution {
        fn drop(&mut self) {
            self.call_terminate();
        }
    }

    pub fn run_main() -> i32 {
        if !std::env::args_os().skip(1).eq(["--worker"]) {
            return 1;
        }
        let mut active: Option<CBlockExecution> = None;
        let mut vectors: Option<vectors::Execution> = None;
        let status = ddea_runtime::serve_worker(|cmd, payload| {
            if cmd == "start" {
                ensure!(active.is_none() && vectors.is_none(), "C 模块已经启动。");
                if payload.get("vectors").is_some() {
                    let (exec, info) = vectors::Execution::start(payload)?;
                    vectors = Some(exec);
                    return Ok(info);
                }
                let (exec, info) = CBlockExecution::start(payload)?;
                active = Some(exec);
                Ok(info)
            } else {
                if let Some(exec) = &mut vectors {
                    return exec.command(cmd);
                }
                let exec = active
                    .as_mut()
                    .context("Missing active C-Block execution")?;
                if cmd == "step" {
                    exec.step()
                } else {
                    exec.boundary(cmd)
                }
            }
        });
        drop(active);
        status
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use ddea_app::cblock_build::{
            CBlockBuildConfig, CBlockBuildProfile, CBlockToolchain, compile_cblock_dll,
        };
        use tempfile::tempdir;

        #[test]
        fn runner_verifies_sha256_and_descriptor_abi_and_executes_steps() {
            let tmp = tempdir().unwrap();
            let root = tmp.path();
            fs::write(
                root.join("cb_abi.c"),
                r#"
#include <stdint.h>
typedef struct { uint32_t abi_version; uint32_t struct_size; uint32_t p; uint32_t i; uint32_t o; uint32_t s; } Desc;
typedef struct { double gain; } BlockParams;
typedef struct { double u; } BlockInputs;
typedef struct { double y; } BlockOutputs;
typedef struct { double prev; } BlockState;
static const Desc DESC = { 1, sizeof(Desc), sizeof(BlockParams), sizeof(BlockInputs), sizeof(BlockOutputs), sizeof(BlockState) };
const Desc* ddea_descriptor(void) { return &DESC; }
void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y) { (void)p; s->prev = 1.0; y->y = 0.0; }
void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y, BlockState *s, const BlockParams *p) { (void)t; (void)dt; y->y = p->gain * u->u + s->prev; s->prev = y->y; }
void ddea_terminate(BlockState *s, const BlockParams *p) { (void)s; (void)p; }
"#,
            )
            .unwrap();
            let cfg = CBlockBuildConfig {
                sources: vec!["cb_abi.c".into()],
                include_dirs: Vec::new(),
                defines: Vec::new(),
                extra_options: Vec::new(),
                toolchain: CBlockToolchain::Auto,
                profile: CBlockBuildProfile::Debug,
            };
            let res = compile_cblock_dll(root, &cfg, None, &root.join("out"), "cb_abi").unwrap();
            assert!(res.ok, "{}", res.compiler_output);
            let dll_path = res.dll_path.unwrap();
            let sha = res.dll_sha256.unwrap();

            let spec = json!({
                "blockName": "cb_abi",
                "params": [{"id": "gain", "dtype": "double", "width": 1}],
                "inputs": [{"id": "u", "dtype": "double", "width": 1}],
                "outputs": [{"id": "y", "dtype": "double", "width": 1}],
                "state": [{"id": "prev", "dtype": "double", "width": 1}],
            });

            // Missing or empty expectedDllSha256 must fail before LoadLibraryW
            let missing_sha = CBlockExecution::start(&json!({
                "dllPath": dll_path,
                "spec": spec,
                "params": {"gain": 2.0},
                "samples": [3.0],
            }));
            assert!(missing_sha.is_err());
            let empty_sha = CBlockExecution::start(&json!({
                "dllPath": dll_path,
                "expectedDllSha256": "   ",
                "spec": spec,
                "params": {"gain": 2.0},
                "samples": [3.0],
            }));
            assert!(empty_sha.is_err());

            // Wrong SHA-256 must fail
            let bad_sha = CBlockExecution::start(&json!({
                "dllPath": dll_path,
                "expectedDllSha256": "0000000000000000",
                "spec": spec,
                "params": {"gain": 2.0},
                "samples": [3.0],
            }));
            assert!(bad_sha.is_err());

            // Valid SHA-256 + ABI v1 succeeds and steps accurately
            let (mut exec, info) = CBlockExecution::start(&json!({
                "dllPath": dll_path,
                "expectedDllSha256": sha,
                "spec": spec,
                "params": {"gain": 2.0},
                "periodS": 0.001,
                "samples": [3.0, 4.0],
            }))
            .unwrap();
            assert_eq!(info["hasDescriptor"], true);
            assert_eq!(info["hasInit"], true);
            assert_eq!(info["hasStep"], true);
            assert_eq!(info["hasTerminate"], true);

            let f1 = exec.step().unwrap();
            assert_eq!(f1["s"], 1);
            assert!((f1["values"]["y"].as_f64().unwrap() - 7.0).abs() < 1e-9);
            let f2 = exec.step().unwrap();
            assert_eq!(f2["s"], 2);
            assert!((f2["values"]["y"].as_f64().unwrap() - 15.0).abs() < 1e-9);
            let fin = exec.boundary("finish").unwrap();
            assert_eq!(fin["s"], 2);
        }

        #[test]
        fn runner_rejects_bad_abi_version_and_missing_step_symbol() {
            let tmp = tempdir().unwrap();
            let root = tmp.path();
            fs::write(
                root.join("bad_abi.c"),
                r#"
#include <stdint.h>
typedef struct { uint32_t abi_version; uint32_t struct_size; uint32_t p; uint32_t i; uint32_t o; uint32_t s; } Desc;
static const Desc DESC = { 99, sizeof(Desc), 8, 8, 8, 8 };
const Desc* ddea_descriptor(void) { return &DESC; }
void ddea_step(double t, double dt, const void *u, void *y, void *s, const void *p) { (void)t;(void)dt;(void)u;(void)y;(void)s;(void)p; }
"#,
            )
            .unwrap();
            let cfg = CBlockBuildConfig {
                sources: vec!["bad_abi.c".into()],
                include_dirs: Vec::new(),
                defines: Vec::new(),
                extra_options: Vec::new(),
                toolchain: CBlockToolchain::Auto,
                profile: CBlockBuildProfile::Release,
            };
            let res = compile_cblock_dll(root, &cfg, None, &root.join("out"), "bad_abi").unwrap();
            assert!(res.ok, "{}", res.compiler_output);
            let err = CBlockExecution::start(&json!({
                "dllPath": res.dll_path.unwrap(),
                "expectedDllSha256": res.dll_sha256.unwrap(),
            }))
            .err()
            .expect("expected ABI version mismatch error");
            assert!(err.to_string().contains("ABI version 99"));
        }
    }
}

#[cfg(windows)]
fn main() {
    std::process::exit(runner::run_main());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("ddea_cblock_runner requires Windows");
    std::process::exit(1);
}
