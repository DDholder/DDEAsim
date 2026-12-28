//! 只在单独授权的原生作业中冻结 C 接口、端口向量及可选电路。
//! 主进程负责核验回执和发布，动态模块只由隔离进程装载。
use super::*;
use anyhow::ensure;
use ddea_app::{DiscreteEventRecord, EventKey, cblock_build::check_no_reparse_point};
use std::collections::BTreeMap;
#[cfg(test)]
#[path = "native_cases.rs"]
mod tests;

pub(super) struct Input {
    pub payload: Value,
    pub steps: u64,
}

impl Input {
    pub(super) fn is_independent(&self) -> bool {
        self.payload["vectors"].get("rows").is_some()
    }
}

pub(super) fn verify_prefix(
    dir: &Path,
    frames: &[Value],
    durable: u64,
) -> Result<(String, String, usize)> {
    ensure!(
        frames.len() as u64 == durable,
        "可发布帧数与持久化位置不一致。"
    );
    let verify = |name: &str, rows: &mut dyn Iterator<Item = &Value>| -> Result<(String, usize)> {
        let path = dir.join(name);
        let bytes = fs::read(&path)?;
        let mut position = 0;
        let mut count = 0;
        for row in rows {
            let line = canonical_json(row);
            let end = position + line.len();
            ensure!(
                bytes.get(position..end) == Some(line.as_bytes()) && bytes.get(end) == Some(&b'\n'),
                "原生记录 {name} 第 {} 行与已提交数据不一致。",
                count + 1
            );
            count += 1;
            position = end + 1;
        }
        ensure!(position == bytes.len(), "原生记录 {name} 存在未提交尾部。");
        Ok((sha256(&bytes), count))
    };
    let (data, _) = verify("frames.jsonl", &mut frames.iter())?;
    let (events, count) = verify(
        "events.jsonl",
        &mut frames
            .iter()
            .flat_map(|v| v["events"].as_array().into_iter().flatten()),
    )?;
    Ok((data, events, count))
}

pub(super) fn freeze(root: &Path, req: &CBlockJobRequest) -> Result<Option<Input>> {
    let component = req.document["components"]
        .as_array()
        .and_then(|a| {
            a.iter()
                .find(|v| v["id"] == req.component_id && v["type"] == "CBlock")
        })
        .context("找不到已授权的 C-Block 组件。")?;
    ensure!(
        !req.component_id.is_empty()
            && req.component_id.len() <= 128
            && !req.component_id.contains(['/', '\\', ':'])
            && !req.component_id.ends_with(['.', ' ']),
        "C-Block 组件标识不可作为构建目录。"
    );
    let Some(vectors) = &req.vectors else {
        return Ok(None);
    };
    ensure!(
        req.samples.is_empty(),
        "逐端口输入和旧标量输入不能同时提供。"
    );
    let spec = &component["cblock"];
    ddea_app::cblock_vectors::validate(spec, vectors)?;
    let mut payload = json!({"vectors":vectors,"spec":spec});
    let steps = if let Some(circuit) = vectors.get("circuit") {
        let relative = circuit["relativePath"]
            .as_str()
            .context("缺少电路工程相对路径。")?;
        let source = check_no_reparse_point(root, relative)
            .map_err(|_| anyhow::anyhow!("电路路径必须位于当前授权目录内，且不得经过重解析点。"))?;
        ensure!(
            source
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ddec")),
            "需要选择联合电路工程。"
        );
        let (dir, snapshot) = ddea_project::prepare_entry(&source)?;
        ensure!(
            dir.canonicalize()?.starts_with(root.canonicalize()?),
            "关联电路根目录超出授权范围。"
        );
        ddea_record::authorize_builtin(&snapshot)?;
        ddea_app::native_circuit::validate(&snapshot, vectors)?;
        let steps = ddea_record::circuit_worker(&snapshot)?["steps"]
            .as_u64()
            .context("电路未给出记录帧数。")?;
        payload["circuitSnapshot"] = snapshot;
        payload["circuitRoot"] = json!(dir);
        steps
    } else {
        vectors["rows"]
            .as_array()
            .context("逐端口输入缺少样本。")?
            .len() as u64
    };
    ensure!(
        (1..=100000).contains(&steps),
        "原生调试作业须在 1 至 100000 帧内。"
    );
    Ok(Some(Input { payload, steps }))
}

pub(super) fn check_build(ops: &ProjectOps, built: &CBlockCompileResult) -> Result<()> {
    let pin = ops
        .trust
        .pinned_cblock_config
        .as_ref()
        .context("缺少已授权的 C-Block 构建输入。")?;
    ensure!(
        pin.compiler_digest.as_deref() == Some(built.compiler_digest.as_str())
            && built.closure_digest == pin.closure_digest,
        "编译器、架构或依赖在构建期间发生变化。"
    );
    let dll = built.dll_path.as_deref().context("构建结果缺少 DLL。")?;
    let actual = sha256(&fs::read(dll)?);
    ensure!(
        built.dll_sha256.as_ref() == Some(&actual),
        "DLL 与本次构建摘要不一致。"
    );
    Ok(())
}

#[derive(Default)]
pub(super) struct Prefix {
    last: Option<f64>,
    ordinal: BTreeMap<String, (u64, Option<u64>)>,
    files: Option<(File, File)>,
}
impl Prefix {
    fn validate(&mut self, frame: &Value, s: u64, input: Option<&Input>) -> Result<Vec<u8>> {
        let t = frame["time"].as_f64().context("缺少回执时刻。")?;
        let independent = input.is_some_and(Input::is_independent);
        let previous = if independent {
            t
        } else {
            self.last.unwrap_or(0.)
        };
        ensure!(
            frame["s"] == s
                && frame["microstep"] == 0
                && t >= 0.
                && t >= previous
                && frame["dt"].as_f64().is_some_and(|dt| dt >= 0.)
                && frame["values"].as_object().is_some_and(|m| m
                    .iter()
                    .all(|(k, v)| !k.is_empty() && v.is_number() && frame["units"][k].is_string())),
            "C-Block 第 {s} 帧的顺序、通道或时标错误。"
        );
        let events = frame["events"].as_array().context("缺少原生作业事件表。")?;
        let mut data = Vec::new();
        let mut last = previous;
        for event in events {
            let time = event["eventTime"].as_f64().context("缺少事件时刻。")?;
            let eps = 32. * f64::EPSILON * t;
            ensure!(
                time >= last - eps && time <= t + eps && event["source"].is_string(),
                "原生作业事件不在提交区间。"
            );
            last = time;
            if event["source"] == "cblock.step" {
                let vectors = &input.context("旧样本不能混入原生向量事件。")?.payload["vectors"];
                let path = &event["path"];
                let inst = vectors["instances"]
                    .as_array()
                    .and_then(|v| v.iter().find(|i| i["path"] == *path))
                    .context("原生事件使用了未绑定实例。")?;
                let (n, last_tick) = self.ordinal.entry(canonical_json(path)).or_default();
                let tick = event["tick"].as_u64().context("原生事件缺少皮秒时刻。")?;
                let dt = match *last_tick {
                    Some(previous) => tick
                        .checked_sub(previous)
                        .filter(|v| *v > 0)
                        .context("原生调用时间未推进。")?,
                    None if inst["trigger"] == "edge" => 0,
                    None => inst["periodTicks"]
                        .as_u64()
                        .context("原生周期触发缺少名义周期。")?,
                };
                ensure!(
                    event["sequence"] == *n
                        && event["dtTicks"] == dt
                        && event["callCount"] == *n + 1
                        && time == tick as f64 / 1e12
                        && event["side"] == inst["side"]
                        && event["inputs"].is_object()
                        && event["outputs"].is_object(),
                    "第 {s} 帧的原生调用序号、时标或输入输出无效。"
                );
                if let Some(rows) = vectors.get("rows") {
                    let r = &rows[s as usize - 1];
                    ensure!(
                        path == &r["path"]
                            && r["tick"] == tick
                            && r["sequence"] == *n
                            && event["reset"] == (r["reset"] == true)
                            && t == time,
                        "原生调用与请求的输入行不一致。"
                    );
                }
                *last_tick = Some(tick);
                *n += 1;
            }
            data.extend_from_slice(canonical_json(event).as_bytes());
            data.push(b'\n');
        }
        if independent {
            ensure!(
                events.len() == 1 && events[0]["source"] == "cblock.step",
                "独立输入行必须恰好完成一次调用。"
            );
        }
        self.last = Some(t);
        Ok(data)
    }
    /// 完整回执才写入，刷新两条流后才允许宿主更新 D。
    pub fn accept(
        &mut self,
        dir: &Path,
        frame: &Value,
        s: u64,
        input: Option<&Input>,
    ) -> Result<()> {
        let data = self.validate(frame, s, input)?;
        if self.files.is_none() {
            self.files = Some((
                File::create_new(dir.join("frames.jsonl"))?,
                File::create_new(dir.join("events.jsonl"))?,
            ));
        }
        let (frames, trace) = self.files.as_mut().unwrap();
        writeln!(frames, "{}", canonical_json(frame))?;
        trace.write_all(&data)?;
        frames.sync_data()?;
        trace.sync_data()?;
        Ok(())
    }
}

/// 历史记录仅按冻结数据核对，忽略本机 DLL 和工具链路径，绝不触发原生代码。
pub(crate) fn open_native(dir: &Path) -> Result<Option<(Value, WaveformDataset)>> {
    let path = dir.join("manifest.json");
    if !path.is_file() {
        return Ok(None);
    }
    let m = read_json(&path)?;
    if m["format"] != "ddea.cblock-debug/1" {
        return Ok(None);
    }
    let count = m["D"].as_u64().context("原生作业未声明持久化位置。")?;
    ensure!(
        m["runId"].as_str().is_some_and(|id| !id.trim().is_empty())
            && matches!(
                m["status"].as_str(),
                Some("completed" | "cancelled" | "failed")
            )
            && count <= 100000
            && m["S"].as_u64().is_some_and(|n| n >= count)
            && m["recordComplete"] == (m["status"] == "completed" && m["S"] == count),
        "原生作业的终态或持久化位置错误。"
    );
    let raw = fs::read(dir.join("snapshot/input.json"))?;
    let snapshot: Value = serde_json::from_slice(&raw)?;
    let strict = m.get("snapshotSha256").is_some();
    if strict {
        ensure!(
            m["snapshotSha256"] == sha256(&raw)
                && snapshot["dllSha256"] == m["dllSha256"]
                && snapshot["compilerDigest"] == m["compilerDigest"]
                && snapshot["closureDigest"] == m["closureDigest"],
            "原生作业的快照或构建标识改变。"
        );
    }
    let input = if let Some(payload) = snapshot.get("nativeInput") {
        ensure!(
            strict && snapshot["inputDigest"] == sha256(canonical_json(payload).as_bytes()),
            "逐端口向量的摘要不符。"
        );
        ddea_app::cblock_vectors::validate(&payload["spec"], &payload["vectors"])?;
        let steps = if let Some(s) = payload.get("circuitSnapshot") {
            ddea_app::native_circuit::validate(s, &payload["vectors"])?;
            ddea_record::circuit_worker(s)?["steps"]
                .as_u64()
                .context("电路帧数无效。")?
        } else {
            payload["vectors"]["rows"]
                .as_array()
                .context("缺少原始行。")?
                .len() as u64
        };
        ensure!(
            count <= steps && (m["recordComplete"] != true || count == steps),
            "原生作业的记录长度与计划不符。"
        );
        Some(Input {
            payload: payload.clone(),
            steps,
        })
    } else {
        None
    };
    let mut prefix = Prefix::default();
    let mut rows = vec![];
    for line in fs::read_to_string(dir.join("frames.jsonl"))?.lines() {
        let s = rows.len() as u64 + 1;
        ensure!(s <= count, "原生记录有额外帧。");
        let frame = serde_json::from_str(line)?;
        prefix.validate(&frame, s, input.as_ref())?;
        rows.push(frame);
    }
    let (frames, events, _) = verify_prefix(dir, &rows, count)?;
    if strict {
        ensure!(
            m["framesSha256"] == frames && m["eventsSha256"] == events,
            "原生作业存在损坏的波形或事件记录。"
        );
    }
    let period = snapshot["model"]["clocks"][0]["period"]
        .as_f64()
        .unwrap_or(1e-5);
    let ds = build_cblock_dataset(
        m["runId"].as_str().context("原生作业缺少标识。")?,
        period,
        &rows,
        input.as_ref(),
    );
    Ok(Some((m, ds)))
}

pub(super) fn events(frames: &[Value]) -> Vec<DiscreteEventRecord> {
    let mut out = Vec::new();
    for frame in frames {
        for item in frame["events"].as_array().into_iter().flatten() {
            let time = item["eventTime"].as_f64().unwrap_or_default();
            let source = item["source"].as_str().unwrap_or_default().to_owned();
            let key = EventKey {
                time_s: time,
                tick: item["tick"]
                    .as_u64()
                    .unwrap_or_else(|| (time * 1e12).round() as u64),
                microstep: item["microstep"].as_u64().unwrap_or(0) as u32,
                priority: out.len() as u32,
                stable_id: source.clone(),
                sequence: out.len() as u64,
            };
            out.push(DiscreteEventRecord {
                key,
                source,
                state_changes: item
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                ..Default::default()
            });
        }
    }
    out
}
