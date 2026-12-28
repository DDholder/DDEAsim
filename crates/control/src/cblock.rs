//! 原生 C 模块描述符和实例缓冲。按标量类型拷贝，所有回调地址至少按 8 字节对齐。
use crate::Result;
use std::{
    alloc::Layout,
    collections::{BTreeMap, BTreeSet},
    ffi::c_void,
    sync::Mutex,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    F32,
    F64,
    I32,
    U8,
    Boolean,
}
impl FieldType {
    fn scalar(self) -> Layout {
        match self {
            Self::F32 => Layout::new::<f32>(),
            Self::F64 => Layout::new::<f64>(),
            Self::I32 => Layout::new::<i32>(),
            Self::U8 | Self::Boolean => Layout::new::<u8>(),
        }
    }
    fn valid(self, x: f64) -> bool {
        x.is_finite()
            && match self {
                Self::F64 => true,
                Self::F32 => x.abs() <= f32::MAX as f64,
                Self::I32 => x.fract() == 0. && (i32::MIN as f64..=i32::MAX as f64).contains(&x),
                Self::U8 => x.fract() == 0. && (0.0..=255.).contains(&x),
                Self::Boolean => x == 0. || x == 1.,
            }
    }
    fn put(self, x: f64, bytes: &mut [u8]) {
        match self {
            Self::F64 => bytes.copy_from_slice(&x.to_ne_bytes()),
            Self::F32 => bytes.copy_from_slice(&(x as f32).to_ne_bytes()),
            Self::I32 => bytes.copy_from_slice(&(x as i32).to_ne_bytes()),
            Self::U8 | Self::Boolean => bytes[0] = x as u8,
        }
    }
    fn get(self, bytes: &[u8]) -> f64 {
        match self {
            Self::F64 => f64::from_ne_bytes(bytes.try_into().unwrap()),
            Self::F32 => f32::from_ne_bytes(bytes.try_into().unwrap()) as f64,
            Self::I32 => i32::from_ne_bytes(bytes.try_into().unwrap()) as f64,
            Self::U8 | Self::Boolean => bytes[0] as f64,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortSpec {
    pub id: String,
    pub field_type: FieldType,
    pub width: usize,
}
impl PortSpec {
    pub fn new(id: impl Into<String>, field_type: FieldType, width: usize) -> Self {
        Self {
            id: id.into(),
            field_type,
            width,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CBlockPorts {
    pub inputs: Vec<PortSpec>,
    pub outputs: Vec<PortSpec>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldLayout {
    pub port: PortSpec,
    pub offset: usize,
    pub size: usize,
    pub alignment: usize,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructLayout {
    pub fields: Vec<FieldLayout>,
    pub size: usize,
    pub alignment: usize,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CBlockDescriptor {
    pub abi_version: u32,
    pub platform: String,
    pub calling_convention: String,
    pub inputs: StructLayout,
    pub outputs: StructLayout,
}

pub type PortValues = BTreeMap<String, Vec<f64>>;
impl StructLayout {
    pub fn from_ports(ports: &[PortSpec]) -> Result<Self> {
        Self::calculate(ports, &mut BTreeSet::new())
    }

    /// 使用同一布局和类型检查编码参数或静态校验向量。
    pub fn pack(ports: &[PortSpec], values: &PortValues) -> Result<Vec<u8>> {
        Self::from_ports(ports)?.encode(values)
    }
    fn calculate<'a>(ports: &'a [PortSpec], ids: &mut BTreeSet<&'a str>) -> Result<Self> {
        let mut record = Layout::new::<()>();
        let mut fields = Vec::with_capacity(ports.len());
        for p in ports {
            if p.width == 0 || p.id.trim().is_empty() || p.id.contains('\0') || !ids.insert(&p.id) {
                return Err(format!("invalid or duplicate C port: {}", p.id));
            }
            let scalar = p.field_type.scalar();
            let size = scalar
                .size()
                .checked_mul(p.width)
                .ok_or("C array too large")?;
            let array =
                Layout::from_size_align(size, scalar.align()).map_err(|_| "C array too large")?;
            let (extended, offset) = record.extend(array).map_err(|_| "C layout overflow")?;
            record = extended;
            fields.push(FieldLayout {
                port: p.clone(),
                offset,
                size,
                alignment: scalar.align(),
            });
        }
        Ok(Self {
            fields,
            size: record.pad_to_align().size(),
            alignment: record.align(),
        })
    }
    fn encode(&self, values: &PortValues) -> Result<Vec<u8>> {
        if self.fields.len() != values.len() {
            return Err("wrong C input count".into());
        }
        let mut bytes = buffer(self.size)?;
        for f in &self.fields {
            let p = &f.port;
            let data = values
                .get(&p.id)
                .filter(|v| v.len() == p.width)
                .ok_or_else(|| format!("missing or wrong width C input: {}", p.id))?;
            let fields =
                bytes[f.offset..f.offset + f.size].chunks_exact_mut(p.field_type.scalar().size());
            for (&x, slot) in data.iter().zip(fields) {
                if !p.field_type.valid(x) {
                    return Err(format!("invalid C input value: {}", p.id));
                }
                p.field_type.put(x, slot);
            }
        }
        Ok(bytes)
    }
    fn decode(&self, bytes: &[u8]) -> Result<PortValues> {
        let mut values = PortValues::new();
        for f in &self.fields {
            let p = &f.port;
            let mut data = Vec::with_capacity(p.width);
            for slot in
                bytes[f.offset..f.offset + f.size].chunks_exact(p.field_type.scalar().size())
            {
                let x = p.field_type.get(slot);
                if !p.field_type.valid(x) {
                    return Err(format!("invalid C output value: {}", p.id));
                }
                data.push(x);
            }
            values.insert(p.id.clone(), data);
        }
        Ok(values)
    }
}

fn buffer(size: usize) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    b.try_reserve_exact(size)
        .map_err(|_| "C buffer too large")?;
    b.resize(size, 0);
    Ok(b)
}

#[derive(Clone)]
struct Aligned {
    words: Vec<u64>,
    size: usize,
}

impl Aligned {
    fn new(size: usize) -> Result<Self> {
        let n = size.div_ceil(8).max(1);
        let mut words = Vec::new();
        words
            .try_reserve_exact(n)
            .map_err(|_| "C 模块缓冲区过大。")?;
        words.resize(n, 0);
        Ok(Self { words, size })
    }

    fn copy(bytes: &[u8]) -> Result<Self> {
        let mut out = Self::new(bytes.len())?;
        // SAFETY: 已按整字向上分配，目标与输入无重叠。
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                out.words.as_mut_ptr().cast(),
                bytes.len(),
            )
        };
        Ok(out)
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: 内存已初始化，只借用原始描述符的有效长度。
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast(), self.size) }
    }
    fn as_ptr(&self) -> *const c_void {
        self.words.as_ptr().cast()
    }
    fn as_mut_ptr(&mut self) -> *mut c_void {
        self.words.as_mut_ptr().cast()
    }
}

pub fn describe(ports: &CBlockPorts) -> Result<CBlockDescriptor> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        s => s,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64".to_owned(),
        "aarch64" => "arm64".to_owned(),
        _ => usize::BITS.to_string(),
    };
    let mut ids = BTreeSet::new();
    Ok(CBlockDescriptor {
        abi_version: 1,
        platform: format!("{os}-{arch}"),
        calling_convention: "cdecl".into(),
        inputs: StructLayout::calculate(&ports.inputs, &mut ids)?,
        outputs: StructLayout::calculate(&ports.outputs, &mut ids)?,
    })
}

pub type CStep =
    unsafe extern "C" fn(f64, f64, *const c_void, *mut c_void, *mut c_void, *const c_void);
pub type CInit = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void);
pub type CTerminate = unsafe extern "C" fn(*mut c_void, *const c_void);
#[derive(Clone, Copy, Default)]
pub struct CCallbacks {
    pub step: Option<CStep>,
    pub init: Option<CInit>,
    pub terminate: Option<CTerminate>,
    pub state_size: usize,
    pub parameter_size: usize,
    pub reentrant: bool,
}

// Zero denotes an exclusive entry. A guard also releases on failed initialization.
static LIVE: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());
struct Registration(usize);
impl Registration {
    fn acquire(step: CStep, reentrant: bool) -> Result<Self> {
        let key = step as usize;
        let mut entries = LIVE.lock().unwrap();
        if let Some(count) = entries.get_mut(&key) {
            if *count == 0 || !reentrant {
                return Err("non-reentrant C module already in use".into());
            }
            *count += 1;
        } else {
            entries.insert(key, usize::from(reentrant));
        }
        Ok(Self(key))
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        let mut entries = LIVE.lock().unwrap();
        let count = entries.get_mut(&self.0).unwrap();
        if *count <= 1 {
            entries.remove(&self.0);
        } else {
            *count -= 1;
        }
    }
}

pub struct CBlock {
    descriptor: CBlockDescriptor,
    cb: CCallbacks,
    parameters: Aligned,
    state: Aligned,
    output: Aligned,
    _registration: Registration,
}
impl CBlock {
    /// # Safety
    /// Callbacks must remain loaded for the block lifetime, be callable from
    /// any thread, and use only the described byte lengths for each borrowed
    /// buffer. They must not retain pointers, unwind, or require alignment above 8 bytes.
    /// Set `reentrant` only for independently runnable instances.
    pub unsafe fn new(
        ports: &CBlockPorts,
        actual: &CBlockDescriptor,
        cb: CCallbacks,
        parameters: Vec<u8>,
    ) -> Result<Self> {
        let descriptor = describe(ports)?;
        if &descriptor != actual {
            return Err("C ABI version, platform, calling convention or layout mismatch".into());
        }
        if cb.parameter_size != parameters.len() {
            return Err("wrong C parameter size".into());
        }
        let registration = Registration::acquire(cb.step.ok_or("missing C step")?, cb.reentrant)?;
        let parameters = Aligned::copy(&parameters)?;
        let (state, output) = Self::initialize(cb, &parameters, &descriptor.outputs)?;
        Ok(Self {
            descriptor,
            cb,
            parameters,
            state,
            output,
            _registration: registration,
        })
    }
    fn initialize(
        cb: CCallbacks,
        parameters: &Aligned,
        layout: &StructLayout,
    ) -> Result<(Aligned, Aligned)> {
        let mut state = Aligned::new(cb.state_size)?;
        let mut output = Aligned::new(layout.size)?;
        if let Some(init) = cb.init {
            // SAFETY: construction verifies descriptor and parameter size; buffers live through the call.
            unsafe {
                init(
                    state.as_mut_ptr().cast(),
                    parameters.as_ptr().cast(),
                    output.as_mut_ptr().cast(),
                )
            };
        }
        layout.decode(output.bytes())?;
        Ok((state, output))
    }
    pub fn reset(&mut self) -> Result<()> {
        (self.state, self.output) =
            Self::initialize(self.cb, &self.parameters, &self.descriptor.outputs)?;
        Ok(())
    }
    pub fn step(&mut self, t: f64, dt: f64, inputs: &PortValues) -> Result<PortValues> {
        if !t.is_finite() || !dt.is_finite() || dt < 0. {
            return Err("invalid C step time".into());
        }
        let input = Aligned::copy(&self.descriptor.inputs.encode(inputs)?)?;
        let mut state = self.state.clone();
        let mut output = self.output.clone();
        // SAFETY: distinct input, output, state and parameter buffers match the verified ABI.
        unsafe {
            (self.cb.step.unwrap())(
                t,
                dt,
                input.as_ptr().cast(),
                output.as_mut_ptr().cast(),
                state.as_mut_ptr().cast(),
                self.parameters.as_ptr().cast(),
            )
        };
        let values = self.descriptor.outputs.decode(output.bytes())?;
        self.state = state;
        self.output = output;
        Ok(values)
    }
    pub fn outputs(&self) -> Result<PortValues> {
        self.descriptor.outputs.decode(self.output.bytes())
    }
}
impl Drop for CBlock {
    fn drop(&mut self) {
        if let Some(terminate) = self.cb.terminate {
            // SAFETY: construction requires callbacks to stay valid until drop.
            unsafe {
                terminate(
                    self.state.as_mut_ptr().cast(),
                    self.parameters.as_ptr().cast(),
                )
            };
        }
    }
}
