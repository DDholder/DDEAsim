//! 隔离进程内的显式逐端口作业。只有编译并冻结的数据可以到达此入口。
use super::*;
use ddea_app::{
    cblock_vectors::{self as vectors, NativeBlocks},
    native_circuit::{self, NativeCircuit},
};

type Callback = Box<dyn FnMut(&Value) -> Result<Value>>;

enum Job {
    Offline {
        blocks: NativeBlocks,
        rows: Vec<Value>,
    },
    Circuit(Box<NativeCircuit<Callback>>),
}

pub(super) struct Execution {
    // 字段按声明顺序析构。清理实例并调用可选的终止入口后才能卸载 DLL。
    job: Option<Job>,
    _library: LoadedLibrary,
    steps: u64,
    position: u64,
}

fn values(event: &Value) -> (Value, Value) {
    let mut result = json!({});
    let mut units = json!({});
    for section in ["inputs", "outputs"] {
        for (id, value) in event[section].as_object().into_iter().flatten() {
            if let Some(array) = value.as_array() {
                for (j, element) in array.iter().enumerate() {
                    let key = format!("{id}[{j}]");
                    result[&key] = element.clone();
                    units[&key] = json!("1");
                }
            } else {
                result[id] = value.clone();
                units[id] = json!("1");
            }
        }
    }
    (result, units)
}

impl Execution {
    pub(super) fn start(payload: &Value) -> Result<(Self, Value)> {
        let spec = &payload["spec"];
        let v = &payload["vectors"];
        vectors::validate(spec, v)?;
        let circuit = if v.get("circuit").is_some() {
            let snapshot = &payload["circuitSnapshot"];
            let root = Path::new(
                payload["circuitRoot"]
                    .as_str()
                    .context("缺少已冻结的联合电路根目录。")?,
            );
            ensure!(root.is_absolute(), "电路根目录须为绝对路径。");
            native_circuit::validate(snapshot, v)?;
            Some((snapshot, root))
        } else {
            None
        };
        let expected = vectors::descriptor(spec)?;
        let (lib, hash) = load(payload)?;
        let module = lib.module;
        let descriptor = resolve_symbol(module, "ddea_descriptor")
            .context("逐端口任务需要导出 ddea_descriptor。")?;
        let step = resolve_symbol(module, "ddea_step").context("C 模块缺少入口 ddea_step。")?;
        // SAFETY: 受信模块须遵守 C 调用约定，入口及返回的常量表在模块卸载前有效。
        let read = unsafe {
            std::mem::transmute::<*const (), unsafe extern "C" fn() -> *const u32>(descriptor)
        };
        let table = unsafe { read() };
        ensure!(
            !table.is_null() && table.is_aligned(),
            "C 模块描述符为空或未对齐。"
        );
        // 先读取固定两字前缀，扩展表长度必须由本地声明决定，不按外部值分配内存。
        let prefix = unsafe { std::slice::from_raw_parts(table, 2) };
        ensure!(
            prefix == &expected[..2],
            "C 模块 ABI 版本或描述符长度不符。"
        );
        let actual = unsafe { std::slice::from_raw_parts(table, expected.len()) };
        // SAFETY: 受信模块使用固定 C 签名，NativeBlocks 在首次调用前再逐项核对描述符。
        // lib 在 blocks 析构后才会卸载，函数指针不外泄。
        let step = unsafe { std::mem::transmute::<*const (), vectors::CStep>(step) };
        let init = resolve_symbol(module, "ddea_init")
            .map(|p| unsafe { std::mem::transmute::<*const (), vectors::CInit>(p) });
        let terminate = resolve_symbol(module, "ddea_terminate")
            .map(|p| unsafe { std::mem::transmute::<*const (), vectors::CTerminate>(p) });
        let mut blocks = unsafe { NativeBlocks::new(spec, v, actual, step, init, terminate)? };
        let (job, steps) = if let Some((snapshot, root)) = circuit {
            let callback: Callback = Box::new(move |row| blocks.invoke(row));
            let run = NativeCircuit::new(snapshot, root, v, callback)?;
            let steps = run.steps();
            (Job::Circuit(Box::new(run)), steps)
        } else {
            let rows = v["rows"].as_array().context("缺少输入行。")?.clone();
            let steps = rows.len() as u64;
            (Job::Offline { blocks, rows }, steps)
        };
        let info = json!({"workload":"cblock-debug","steps":steps,"pid":std::process::id(),
            "dllSha256":hash,"hasInit":init.is_some(),"hasStep":true,
            "hasTerminate":terminate.is_some(),"hasDescriptor":true});
        Ok((
            Self {
                job: Some(job),
                _library: lib,
                steps,
                position: 0,
            },
            info,
        ))
    }

    pub(super) fn command(&mut self, cmd: &str) -> Result<Value> {
        if cmd != "step" {
            if matches!(cmd, "finish" | "cancel") {
                drop(self.job.take());
            }
            return Ok(json!({"s":self.position}));
        }
        ensure!(self.position < self.steps, "已到达 C 模块任务终点。");
        // 失败时丢弃整份作业。已发生的原生写入不能靠复制内存回滚，也不能重调。
        let mut job = self.job.take().context("已终止的原生任务不能重试。")?;
        let frame = match &mut job {
            Job::Circuit(run) => run.step()?,
            Job::Offline { blocks, rows } => {
                let event = blocks.invoke(&rows[self.position as usize])?;
                let (values, units) = values(&event);
                let dt = event["dtTicks"].as_u64().context("控制调用缺少间隔。")? as f64 / 1e12;
                json!({"s":self.position+1,"time":event["eventTime"],"dt":dt,"microstep":0,
                    "units":units,"values":values,"events":[event]})
            }
        };
        self.position += 1;
        self.job = Some(job);
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ddea_app::cblock_build::{
        CBlockBuildConfig, CBlockBuildProfile, CBlockToolchain, compile_cblock_dll,
    };
    use tempfile::tempdir;

    fn fixture() -> Result<(tempfile::TempDir, Value)> {
        let dir = tempdir()?;
        let spec = json!({"blockName":"reg","reentrant":true,
            "params":[{"id":"gain","dtype":"double"},{"id":"trim","dtype":"float","width":2}],
            "inputs":[{"id":"reference","dtype":"double"},{"id":"currents","dtype":"float","width":2},{"id":"fault","dtype":"bool"}],
            "outputs":[{"id":"duty","dtype":"float","width":2},{"id":"enabled","dtype":"bool"},{"id":"calls","dtype":"int32_t"},{"id":"interval","dtype":"double"}],
            "state":[{"id":"integral","dtype":"double"},{"id":"count","dtype":"int32_t"}]});
        fs::write(dir.path().join("block.h"), vectors::header(&spec)?)?;
        fs::write(
            dir.path().join("run.c"),
            r#"
#include "block.h"
static int starts, calls, ends;
__declspec(dllexport) int stats(void){ return 10000*starts+100*calls+ends; }
void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y) {
    ++starts;
    s->integral = 0;
    s->count=0;
}
void ddea_step(double t,double dt,const BlockInputs *u,BlockOutputs *y,
               BlockState *s,const BlockParams *p) {
    ++calls;
    s->integral += p->gain * u->reference;
    y->calls = ++s->count;
    y->enabled = (u->reference < 0) ? 2 : !u->fault;
    for(int i=0;i<2;i++) y->duty[i] = (float)(s->integral + u->currents[i] + p->trim[i]);
    y->interval = dt;
}
void ddea_terminate(BlockState *s,const BlockParams *p) {++ends;}
"#,
        )?;
        let config = CBlockBuildConfig {
            sources: vec!["run.c".into()],
            include_dirs: vec![],
            defines: vec![],
            extra_options: vec![],
            toolchain: CBlockToolchain::Auto,
            profile: CBlockBuildProfile::Debug,
        };
        let result = compile_cblock_dll(
            dir.path(),
            &config,
            Some("block.h"),
            &dir.path().join("out"),
            "reg",
        )?;
        ensure!(result.ok, "测试模块编译失败。{}", result.compiler_output);
        ensure!(result.has_debug_symbols, "测试模块未找到调试符号。");
        let vectors = json!({"format":"ddea.cblock-input/1","instances":[
            {"path":["A"],"trigger":"periodic","periodTicks":10000000,"side":"left","params":{"gain":2,"trim":[0.25,0.5]}},
            {"path":["B"],"trigger":"edge","side":"right","params":{"gain":3,"trim":[0.25,0.5]}}
        ],"rows":[]});
        Ok((
            dir,
            json!({"dllPath":result.dll_path,"expectedDllSha256":result.dll_sha256,"spec":spec,"vectors":vectors}),
        ))
    }

    fn rows() -> Vec<Value> {
        let mut out = vec![];
        for sequence in 0..4 {
            for (path, delta) in [("A", 10000000), ("B", 12500000)] {
                out.push(json!({"path":[path],"tick":sequence*delta,"sequence":sequence,"reset":path=="A" && sequence==2,
                    "inputs":{"reference":1,"currents":[0.125,-0.1],"fault":sequence==1}}));
            }
        }
        out
    }

    fn stats(exec: &Execution) -> i32 {
        let ptr = resolve_symbol(exec._library.module, "stats").unwrap();
        // SAFETY: 测试源导出已知签名，运行对象在调用期间持有模块。
        unsafe { std::mem::transmute::<*const (), unsafe extern "C" fn() -> i32>(ptr)() }
    }

    #[test]
    fn uc23_real_dll_multichannel_reset_interleaving_and_batch() -> Result<()> {
        let (_dir, mut payload) = fixture()?;
        for mode in ["A", "B", "interleaved", "batch"] {
            let mut v = payload["vectors"].clone();
            let mut input = rows();
            if mode == "batch" {
                input.sort_by_key(|row| row["path"][0].to_string());
            }
            if mode == "A" || mode == "B" {
                input.retain(|r| r["path"][0] == mode);
                v["instances"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|i| i["path"][0] == mode);
            }
            v["rows"] = json!(input);
            let mut data = payload.clone();
            data["vectors"] = v;
            let (mut exec, info) = Execution::start(&data)?;
            assert_eq!(info["steps"], input.len());
            let instances = data["vectors"]["instances"].as_array().unwrap().len() as i32;
            assert_eq!(stats(&exec), instances * 10000);
            for (i, row) in input.iter().enumerate() {
                let frame = exec.command("step")?;
                assert_eq!(frame["s"], i + 1);
                let e = &frame["events"][0];
                let a = row["path"][0] == "A";
                let seq = row["sequence"].as_u64().unwrap();
                let n = if a { seq % 2 + 1 } else { seq + 1 };
                let x = n as f32 * if a { 2. } else { 3. };
                assert_eq!(e["outputs"]["calls"], n as f64);
                assert_eq!(e["outputs"]["enabled"], if seq == 1 { 0. } else { 1. });
                assert_eq!(
                    e["outputs"]["duty"],
                    json!([
                        (x + 0.375) as f64,
                        (x as f64 - 0.1_f32 as f64 + 0.5) as f32 as f64
                    ])
                );
                assert_eq!(e["callCount"], seq + 1);
                assert_eq!(e["inputs"]["currents"][1], -0.1_f32 as f64);
                let dt = if a {
                    10000000
                } else if seq == 0 {
                    0
                } else {
                    12500000
                };
                assert_eq!(e["dtTicks"], dt);
                assert_eq!(e["outputs"]["interval"], dt as f64 / 1e12);
                assert_eq!(e["path"], row["path"]);
                assert_eq!(e["tick"], row["tick"]);
                assert_eq!(e["reset"], row["reset"]);
                assert_eq!(frame["values"]["duty[0]"], e["outputs"]["duty"][0]);
            }
            exec.command("finish")?;
            exec.command("finish")?;
            let inits = instances + i32::from(mode != "B");
            assert_eq!(
                stats(&exec),
                inits * 10000 + input.len() as i32 * 100 + instances
            );
        }
        payload["vectors"]["rows"] = json!(rows());
        let (mut exec, _) = Execution::start(&payload)?;
        exec.command("pause")?;
        exec.command("cancel")?;
        assert_eq!(stats(&exec), 20002);
        assert!(exec.command("step").is_err());
        Ok(())
    }

    #[test]
    fn uc24_descriptor_and_invalid_output_are_terminal() -> Result<()> {
        let (_dir, mut data) = fixture()?;
        data["vectors"]["rows"] = json!(rows());
        let mut wrong = data.clone();
        // bool 与 uint8_t 大小和对齐相同，仍须核对声明的类型。
        wrong["spec"]["outputs"][1]["dtype"] = json!("uint8_t");
        let e = Execution::start(&wrong)
            .err()
            .context("未阻止字段类型错误。")?;
        assert!(e.to_string().contains("BlockOutputs.enabled"));
        wrong = data.clone();
        wrong["spec"]["reentrant"] = json!(false);
        assert!(Execution::start(&wrong).is_err());
        data["vectors"]["rows"][1]["inputs"]["reference"] = json!(-1);
        let (mut exec, _) = Execution::start(&data)?;
        exec.command("step")?;
        assert!(exec.command("step").is_err());
        assert!(exec.command("step").is_err());
        assert_eq!(stats(&exec), 20202);
        Ok(())
    }
}
