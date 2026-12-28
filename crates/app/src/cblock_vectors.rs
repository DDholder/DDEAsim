//! 版本化 C 模块输入。静态校验和受信运行器使用相同的字段表及触发规则。
use crate::cblock_header::{CBlockField, CBlockSpec, generate_cblock_header};
use anyhow::{Context, Result, bail, ensure};
use ddea_control::{CBlock, CBlockPorts, FieldType, PortSpec, PortValues, StructLayout, describe};
pub use ddea_control::{CCallbacks, CInit, CStep, CTerminate};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SECTIONS: [&str; 4] = ["BlockParams", "BlockInputs", "BlockOutputs", "BlockState"];
const LIMIT: usize = 1_048_576;

struct Schema {
    spec: CBlockSpec,
    fields: [Vec<PortSpec>; 4],
    layouts: [StructLayout; 4],
    reentrant: bool,
}

fn fields(raw: &[CBlockField]) -> Result<Vec<PortSpec>> {
    ensure!(raw.len() <= 256, "C 模块每个结构最多允许 256 个字段。");
    raw.iter()
        .map(|f| {
            ensure!(
                f.id.len() <= 128 && (1..=65536).contains(&f.width),
                "C 模块字段 {} 标识过长或宽度超出范围。",
                f.id
            );
            let kind = match f.dtype.as_str() {
                "float" => FieldType::F32,
                "double" => FieldType::F64,
                "int32_t" => FieldType::I32,
                "uint8_t" => FieldType::U8,
                "bool" => FieldType::Boolean,
                _ => bail!("C 模块字段 {} 类型无效。", f.id),
            };
            Ok(PortSpec::new(&f.id, kind, f.width))
        })
        .collect()
}

impl Schema {
    fn read(raw: &Value) -> Result<Self> {
        let spec: CBlockSpec =
            serde_json::from_value(raw.clone()).context("C 模块端口表格式无效。")?;
        ensure!(
            !spec.inputs.is_empty() && !spec.outputs.is_empty(),
            "C 模块须声明输入和输出。"
        );
        ensure!(
            raw.get("reentrant").is_none_or(Value::is_boolean),
            "重入声明须为布尔值。"
        );
        let fields = [
            fields(&spec.params)?,
            fields(&spec.inputs)?,
            fields(&spec.outputs)?,
            fields(&spec.state)?,
        ];
        generate_cblock_header(&spec)
            .map_err(|d| anyhow::anyhow!("C 模块字段或标识无效，位置 {}。", d.pointer))?;
        let [params, inputs, outputs, state] = &fields;
        let ports = CBlockPorts {
            inputs: inputs.clone(),
            outputs: outputs.clone(),
        };
        let descriptor =
            describe(&ports).map_err(|_| anyhow::anyhow!("C 模块输入、输出同名或结构过大。"))?;
        let layout = |p: &[PortSpec]| {
            StructLayout::from_ports(p).map_err(|_| anyhow::anyhow!("C 模块参数或状态结构无效。"))
        };
        let layouts = [
            layout(params)?,
            descriptor.inputs,
            descriptor.outputs,
            layout(state)?,
        ];
        ensure!(
            layouts.iter().all(|l| l.size <= LIMIT),
            "C 模块的单个结构超过 1 MiB。"
        );
        Ok(Self {
            spec,
            fields,
            layouts,
            reentrant: raw["reentrant"] == true,
        })
    }

    // ABI 1 保留旧描述符的前六字。扩展表不含指针，按声明顺序编码类型、
    // 宽度、字节偏移、字段大小、对齐及标识，运行器先核对整表长度再读取。
    fn words(&self) -> Vec<(u32, String)> {
        let fixed = |n: u32| (n, n.to_string());
        let mut words = vec![fixed(1), fixed(0)];
        for (name, l) in SECTIONS.iter().zip(&self.layouts) {
            words.push((l.size.max(1) as u32, format!("sizeof({name})")));
        }
        // 平台 1 表示 Windows x64，调用约定 1 表示 C。
        words.extend([fixed(1), fixed(1), fixed(u32::from(self.reentrant))]);
        for (name, l) in SECTIONS.iter().zip(&self.layouts) {
            words.push((l.alignment as u32, format!("__alignof({name})")));
            words.push(fixed(l.fields.len() as u32));
            for field in &l.fields {
                let p = &field.port;
                let id = &p.id;
                let code = match p.field_type {
                    FieldType::F32 => 1,
                    FieldType::F64 => 2,
                    FieldType::I32 => 3,
                    FieldType::U8 => 4,
                    FieldType::Boolean => 5,
                };
                let expr = format!("(({name}*)0)->{id}");
                let width = if p.width == 1 {
                    "1".into()
                } else {
                    format!("sizeof({expr})/sizeof({expr}[0])")
                };
                words.extend([
                    fixed(code),
                    (p.width as u32, width),
                    (field.offset as u32, format!("offsetof({name},{id})")),
                    (field.size as u32, format!("sizeof({expr})")),
                    (field.alignment as u32, format!("__alignof({expr})")),
                    fixed(id.len() as u32),
                ]);
                words.extend(id.bytes().map(|b| fixed(u32::from(b))));
            }
        }
        words[1] = fixed((words.len() * 4) as u32);
        words
    }

    fn location(&self, index: usize) -> String {
        match index {
            0 => return "ABI 版本".into(),
            1 => return "描述符长度".into(),
            2..=5 => return format!("{} 大小", SECTIONS[index - 2]),
            6 => return "平台".into(),
            7 => return "调用约定".into(),
            8 => return "重入声明".into(),
            _ => {}
        }
        let mut offset = 9;
        for (section, fields) in SECTIONS.iter().zip(&self.fields) {
            if index == offset {
                return format!("{section} 对齐");
            }
            if index == offset + 1 {
                return format!("{section} 字段数");
            }
            offset += 2;
            for field in fields {
                let len = 6 + field.id.len();
                if index < offset + len {
                    let part = ["类型", "宽度", "偏移", "大小", "对齐", "标识长度"]
                        .get(index - offset)
                        .copied()
                        .unwrap_or("标识");
                    return format!("{section}.{} 的{part}", field.id);
                }
                offset += len;
            }
        }
        "描述符长度".into()
    }
}

/// 为已授权的逐端口任务生成实际编译器可求值的 ABI 描述符。
pub fn header(spec: &Value) -> Result<String> {
    let schema = Schema::read(spec)?;
    let header =
        generate_cblock_header(&schema.spec).map_err(|_| anyhow::anyhow!("无法生成 C 接口。"))?;
    let (prefix, _) = header
        .split_once("void ddea_init(")
        .context("C 模块接口模板缺少入口。")?;
    let words = schema
        .words()
        .into_iter()
        .map(|(_, s)| s)
        .collect::<Vec<_>>()
        .join(",\n        ");
    Ok(format!(
        r#"{prefix}
#include <stddef.h>
#if !defined(_WIN64) || !(defined(_M_X64) || defined(__x86_64__))
#error DDEA_WINDOWS_X64_REQUIRED
#endif
void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y,
               BlockState *s, const BlockParams *p);
const uint32_t *ddea_descriptor(void) {{
    static const uint32_t words[] = {{
        {words}
    }};
    return words;
}}
#endif
"#
    ))
}

pub fn descriptor(spec: &Value) -> Result<Vec<u32>> {
    Ok(Schema::read(spec)?
        .words()
        .into_iter()
        .map(|(n, _)| n)
        .collect())
}

type Path = Vec<String>;
fn path(v: &Value) -> Result<Path> {
    let path: Path = serde_json::from_value(v["path"].clone()).context("缺少实例分段路径。")?;
    ensure!(
        (1..=32).contains(&path.len())
            && path
                .iter()
                .all(|s| !s.trim().is_empty() && s.len() <= 128 && !s.contains('\0')),
        "实例路径分段无效。"
    );
    Ok(path)
}

fn keys(v: &Value, allowed: &[&str]) -> Result<()> {
    for key in v.as_object().context("向量字段应为对象。")?.keys() {
        ensure!(
            allowed.contains(&key.as_str()),
            "向量中存在多余字段 {key}。"
        );
    }
    Ok(())
}

fn values(fields: &[PortSpec], v: &Value) -> Result<PortValues> {
    let object = v.as_object().context("需要按字段标识提供数值。")?;
    let mut result = PortValues::new();
    for p in fields {
        let value = object
            .get(&p.id)
            .with_context(|| format!("缺少字段 {}。", p.id))?;
        let nums = if p.width == 1 {
            std::slice::from_ref(value)
        } else {
            value
                .as_array()
                .filter(|a| a.len() == p.width)
                .with_context(|| format!("字段 {} 应包含 {} 个元素。", p.id, p.width))?
        };
        let decoded = nums
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let value = x
                    .as_f64()
                    .or_else(|| {
                        if p.field_type == FieldType::Boolean {
                            x.as_bool().map(|b| u8::from(b) as f64)
                        } else {
                            None
                        }
                    })
                    .with_context(|| format!("字段 {}[{i}] 需要数值或声明的布尔值。", p.id))?;
                let valid = match p.field_type {
                    FieldType::F32 => value.abs() <= f32::MAX as f64,
                    FieldType::F64 => value.is_finite(),
                    FieldType::Boolean => value == 0. || value == 1.,
                    FieldType::U8 => value.fract() == 0. && (0.0..=255.).contains(&value),
                    FieldType::I32 => {
                        value.fract() == 0. && (i32::MIN as f64..=i32::MAX as f64).contains(&value)
                    }
                };
                ensure!(valid, "字段 {}[{i}] 数值超出声明类型范围。", p.id);
                Ok(if p.field_type == FieldType::F32 {
                    value as f32 as f64
                } else {
                    value
                })
            })
            .collect::<Result<Vec<_>>>()?;
        result.insert(p.id.clone(), decoded);
    }
    if let Some(key) = object.keys().find(|k| !result.contains_key(*k)) {
        bail!("字段 {key} 未声明。");
    }
    Ok(result)
}

struct Clock {
    first: u64,
    last: Option<u64>,
    sequence: u64,
    side: String,
}
impl Clock {
    fn check(&self, row: &Value) -> Result<(u64, u64)> {
        let tick = row["tick"].as_u64().context("缺少整数皮秒时刻。")?;
        ensure!(
            row["sequence"].as_u64() == Some(self.sequence),
            "触发序号应为 {}。",
            self.sequence
        );
        let dt = match self.last {
            None => self.first,
            Some(last) => tick
                .checked_sub(last)
                .filter(|d| *d > 0)
                .context("同一实例的触发时刻须严格递增。")?,
        };
        ensure!(
            row.get("reset").is_none_or(Value::is_boolean),
            "复位字段须为布尔值。"
        );
        ensure!(
            row.get("side").is_none_or(|v| v == &self.side),
            "输入侧与声明不一致。"
        );
        ensure!(
            row.get("dtTicks").is_none_or(|v| v.as_u64() == Some(dt)),
            "间隔与实际触发时间不符。"
        );
        Ok((tick, dt))
    }
    fn commit(&mut self, tick: u64) {
        self.sequence += 1;
        self.last = Some(tick);
    }
}

struct Config {
    clock: Clock,
    params: Vec<u8>,
}

fn bindings(v: &Value, fields: &[Vec<PortSpec>; 4]) -> Result<()> {
    keys(v, &["inputs", "outputs"])?;
    for (name, spec) in [("inputs", &fields[1]), ("outputs", &fields[2])] {
        let links = v[name]
            .as_object()
            .filter(|m| !m.is_empty())
            .with_context(|| format!("缺少电路绑定 {name}。"))?;
        for (id, link) in links {
            let p = spec
                .iter()
                .find(|p| &p.id == id)
                .with_context(|| format!("绑定字段 {id} 未声明。"))?;
            let pin = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
            ensure!(
                if p.width == 1 {
                    pin(link)
                } else {
                    name == "inputs"
                        && link
                            .as_array()
                            .is_some_and(|a| a.len() == p.width && a.iter().all(pin))
                },
                "电路绑定 {id} 的端口名或宽度无效。"
            );
        }
        ensure!(
            name != "inputs" || links.len() == spec.len(),
            "必须绑定全部 C 输入。"
        );
    }
    Ok(())
}

fn prepare(schema: &Schema, v: &Value) -> Result<BTreeMap<Path, Config>> {
    keys(v, &["format", "instances", "rows", "circuit"])?;
    ensure!(
        v["format"] == "ddea.cblock-input/1",
        "不支持的 C 模块输入版本。"
    );
    let circuit = v.get("circuit");
    if let Some(c) = circuit {
        keys(c, &["relativePath"])?;
        let path = c["relativePath"].as_str().context("未指定联合电路。")?;
        ensure!(
            !path.is_empty()
                && !path.contains(':')
                && path
                    .split(['\\', '/'])
                    .all(|s| !matches!(s, "" | "." | "..")),
            "电路须使用工程内的相对路径。"
        );
        ensure!(v.get("rows").is_none(), "电路联合运行不能同时指定离线行。");
    }
    let instances = v["instances"]
        .as_array()
        .filter(|a| (1..=64).contains(&a.len()))
        .context("需要 1 至 64 个 C 模块实例。")?;
    ensure!(
        instances.len() == 1 || schema.reentrant,
        "非重入 C 模块不能同时创建多个实例。"
    );
    let mut configs = BTreeMap::new();
    for (index, instance) in instances.iter().enumerate() {
        keys(
            instance,
            &[
                "path",
                "trigger",
                "periodTicks",
                "side",
                "params",
                "bindings",
            ],
        )?;
        let id = path(instance)?;
        let first = match instance["trigger"].as_str() {
            Some("periodic") => instance["periodTicks"]
                .as_u64()
                .filter(|n| *n > 0)
                .context("周期触发须提供正整数 periodTicks。")?,
            Some("edge") if instance.get("periodTicks").is_none_or(Value::is_u64) => 0,
            _ => bail!("实例 {id:?} 的触发类型或周期无效。"),
        };
        let side = instance["side"]
            .as_str()
            .filter(|s| matches!(*s, "left" | "right"))
            .context("采样侧须为 left 或 right。")?
            .to_owned();
        let inputs = values(
            &schema.fields[0],
            instance.get("params").unwrap_or(&json!({})),
        )
        .map_err(|e| anyhow::anyhow!("实例 {id:?} 参数错误，{e}"))?;
        let mut params = StructLayout::pack(&schema.fields[0], &inputs)
            .map_err(|_| anyhow::anyhow!("参数编码失败。"))?;
        if params.is_empty() {
            params.push(0);
        }
        if circuit.is_some() {
            bindings(&instance["bindings"], &schema.fields)?;
        } else {
            ensure!(
                instance.get("bindings").is_none(),
                "离线实例不接受电路绑定。"
            );
        }
        let config = Config {
            clock: Clock {
                first,
                last: None,
                sequence: 0,
                side,
            },
            params,
        };
        ensure!(
            configs.insert(id, config).is_none(),
            "第 {} 个实例路径重复。",
            index + 1
        );
    }
    if circuit.is_none() {
        let rows = v["rows"]
            .as_array()
            .filter(|r| (1..=100_000).contains(&r.len()))
            .context("需要 1 至 100,000 行输入。")?;
        for (i, row) in rows.iter().enumerate() {
            keys(
                row,
                &[
                    "path", "tick", "sequence", "inputs", "reset", "side", "dtTicks",
                ],
            )?;
            let id = path(row)?;
            let config = configs
                .get_mut(&id)
                .with_context(|| format!("第 {} 行实例 {id:?} 不存在。", i + 1))?;
            let position = |e: anyhow::Error| anyhow::anyhow!("实例 {id:?} 第 {} 行，{e}", i + 1);
            let (tick, _) = config.clock.check(row).map_err(position)?;
            values(&schema.fields[1], &row["inputs"]).map_err(position)?;
            config.clock.commit(tick);
        }
        for (id, c) in &mut configs {
            ensure!(c.clock.sequence != 0, "实例 {id:?} 缺少样本。");
            c.clock.sequence = 0;
            c.clock.last = None;
        }
    }
    Ok(configs)
}

/// 供宿主在任何原生操作之前校验整份输入。此函数不加载 DLL。
pub fn validate(spec: &Value, vectors: &Value) -> Result<()> {
    prepare(&Schema::read(spec)?, vectors)?;
    Ok(())
}

fn scalar_map(values: &PortValues) -> Value {
    let mut object = json!({});
    for (name, data) in values {
        object[name] = if data.len() == 1 {
            json!(data[0])
        } else {
            json!(data)
        };
    }
    object
}

struct Instance {
    clock: Clock,
    block: CBlock,
}

/// 仅供已核验模块的隔离工作进程使用，宿主只使用静态校验。
pub struct NativeBlocks {
    inputs: Vec<PortSpec>,
    slots: BTreeMap<Path, Instance>,
    stopped: bool,
}

impl NativeBlocks {
    /// # Safety
    /// 入口必须来自仍加载的受信模块，遵守 CBlock 的内存约定。整个运行期间固定 DLL。
    pub unsafe fn new(
        raw: &Value,
        vectors: &Value,
        actual: &[u32],
        step: CStep,
        init: Option<CInit>,
        terminate: Option<CTerminate>,
    ) -> Result<Self> {
        let schema = Schema::read(raw)?;
        let configs = prepare(&schema, vectors)?;
        let expected = schema.words();
        ensure!(
            expected.len() == actual.len(),
            "C 模块 {} 的 ABI 描述符长度不匹配。",
            schema.spec.block_name
        );
        if let Some(index) = expected
            .iter()
            .zip(actual)
            .position(|((expected, _), actual)| expected != actual)
        {
            bail!(
                "C 模块 {} 的 ABI 不匹配，{} 与声明不同，受影响的实例为 {:?}。",
                schema.spec.block_name,
                schema.location(index),
                configs.keys().collect::<Vec<_>>()
            );
        }
        let [_, inputs, outputs, _] = schema.fields;
        let ports = CBlockPorts { inputs, outputs };
        let abi = describe(&ports).map_err(|_| anyhow::anyhow!("C 模块的结构布局无效。"))?;
        let mut slots = BTreeMap::new();
        for (id, config) in configs {
            let callbacks = CCallbacks {
                step: Some(step),
                init,
                terminate,
                state_size: schema.layouts[3].size.max(1),
                parameter_size: schema.layouts[0].size.max(1),
                reentrant: schema.reentrant,
            };
            // SAFETY: 上方逐字核验完整的编译器描述符，DLL 由运行器持有。
            let block =
                unsafe { CBlock::new(&ports, &abi, callbacks, config.params) }.map_err(|_| {
                    anyhow::anyhow!("实例 {id:?} 初始化失败，请检查重入声明和初始输出。")
                })?;
            slots.insert(
                id,
                Instance {
                    clock: config.clock,
                    block,
                },
            );
        }
        Ok(Self {
            slots,
            inputs: ports.inputs,
            stopped: false,
        })
    }

    pub fn invoke(&mut self, row: &Value) -> Result<Value> {
        ensure!(!self.stopped, "C 模块失败后不得继续执行。");
        let id = path(row)?;
        let instance = self
            .slots
            .get_mut(&id)
            .with_context(|| format!("C 实例 {id:?} 不存在。"))?;
        let (tick, dt) = instance.clock.check(row)?;
        let inputs = values(&self.inputs, &row["inputs"])
            .map_err(|e| anyhow::anyhow!("实例 {id:?} 在 {tick} ps 的输入错误，{e}"))?;
        let reset = row["reset"] == true;
        // 从首次可能产生外部副作用的调用开始，任何失败都阻断后续重试。
        self.stopped = true;
        if reset {
            instance
                .block
                .reset()
                .map_err(|_| anyhow::anyhow!("实例 {id:?} 复位失败。"))?;
        }
        let time = tick as f64 / 1e12;
        let outputs = instance
            .block
            .step(time, dt as f64 / 1e12, &inputs)
            .map_err(|_| {
                anyhow::anyhow!("实例 {id:?} 在 {tick} ps 的输出无效，请检查数值范围及布尔编码。")
            })?;
        instance.clock.commit(tick);
        let event = json!({"source":"cblock.step","path":id,"tick":tick,"eventTime":time,
            "dtTicks":dt,"sequence":instance.clock.sequence-1,"side":instance.clock.side,
            "inputs":scalar_map(&inputs),"outputs":scalar_map(&outputs),"reset":reset,
            "callCount":instance.clock.sequence});
        self.stopped = false;
        Ok(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> (Value, Value) {
        (
            json!({"blockName":"reg","inputs":[{"id":"x","dtype":"float","width":2},{"id":"fault","dtype":"bool"}],
            "outputs":[{"id":"y","dtype":"int32_t"}],"params":[{"id":"gain","dtype":"uint8_t"}]}),
            json!({"format":"ddea.cblock-input/1","instances":[{"path":["ctrl"],"side":"left","trigger":"edge","params":{"gain":10}}],
            "rows":[{"path":["ctrl"],"sequence":0,"tick":0,"inputs":{"x":[1.,2.],"fault":false}},
                    {"path":["ctrl"],"sequence":1,"tick":5,"inputs":{"x":[1.,2.],"fault":1}}]}),
        )
    }

    #[test]
    fn uc23_static_typed_vectors_and_boolean_header() -> Result<()> {
        let (spec, example) = data();
        validate(&spec, &example)?;
        let typed: CBlockSpec = serde_json::from_value(spec.clone())?;
        let text = generate_cblock_header(&typed)?;
        assert!(text.contains("#define DDEA_BOOL uint8_t"));
        assert_eq!(crate::parse_cblock_header(&text, "reg")?, typed);
        let words = descriptor(&spec)?;
        assert_eq!(words[0], 1);
        assert_eq!(words[1] as usize, words.len() * 4);
        assert_eq!(words[2..6], [1, 12, 4, 1]);
        let mut v = example;
        v.as_object_mut().unwrap().remove("rows");
        v["circuit"] = json!({"relativePath":"m3.ddec"});
        v["instances"][0]["bindings"] =
            json!({"inputs":{"x":["vout","current"],"fault":"fault"},"outputs":{"y":"enable"}});
        validate(&spec, &v)?;
        v["instances"][0]["bindings"]["inputs"]["x"] = json!(["vout"]);
        assert!(validate(&spec, &v).is_err());
        Ok(())
    }

    #[test]
    fn uc24_invalid_vectors_fail_before_loading() {
        let (spec, original) = data();
        for (pointer, bad) in [
            ("/format", json!("new")),
            ("/instances/0/params/gain", json!(256)),
            ("/instances/0/params/gain", json!(2.5)),
            ("/instances/0/path", json!([])),
            ("/instances/0/side", json!("both")),
            ("/instances/0/trigger", json!("periodic")),
            ("/rows/1/path", json!(["unknown"])),
            ("/rows/1/tick", json!(0)),
            ("/rows/1/sequence", json!(2)),
            ("/rows/1/inputs/fault", json!(2)),
            ("/rows/1/inputs/x", json!([1.])),
            ("/rows/1/inputs/x", json!([1e80, 0.])),
            ("/rows/1/inputs", json!({"fault":true})),
        ] {
            let mut v = original.clone();
            *v.pointer_mut(pointer).unwrap() = bad;
            assert!(validate(&spec, &v).is_err(), "应拒绝 {pointer}");
        }
        let mut v = original.clone();
        v["rows"][0]["dtTicks"] = json!(5);
        assert!(validate(&spec, &v).is_err());
        let mut v = original.clone();
        v["rows"][0]["inputs"]["extra"] = json!(0);
        assert!(validate(&spec, &v).is_err());
        let mut v = original.clone();
        v["instances"]
            .as_array_mut()
            .unwrap()
            .push(original["instances"][0].clone());
        assert!(validate(&spec, &v).is_err());
    }
}
