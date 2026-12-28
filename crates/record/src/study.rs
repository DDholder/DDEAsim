//! LLC / PFC 专项记录。读取只消费数据，永不加载求解器或执行快照。
use anyhow::{Context, Result, ensure};
use ddea_project::{parse_json, sha256};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
};

pub const FORMAT: &str = "ddea.study-record/1";
const MAX_LINE: u64 = 64 * 1024;
const MAX_STREAM: u64 = 128 * 1024 * 1024;

pub fn validate(input: &Value) -> Result<u64> {
    ensure!(
        input["format"] == "ddea.study/1"
            && input.as_object().is_some_and(|o| o.len() == 5)
            && input["caseId"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty() && s.len() <= 128)
            && input["seed"].is_u64()
            && input["config"].is_object(),
        "专项输入必须仅含版本、工况标识、非负整数种子、类别与参数。"
    );
    match input["kind"].as_str() {
        Some("llc") => Ok(65),
        Some("pfc") => Ok(10000),
        _ => anyhow::bail!("专项类别只允许 llc 或 pfc。"),
    }
}

fn bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    ensure!(path.is_file(), "缺少专项文件 {}", path.display());
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "专项文件超过限制 {}",
        path.display()
    );
    Ok(bytes)
}

pub fn input(path: &Path) -> Result<Value> {
    let snapshot = parse_json(&bounded(path, MAX_LINE)?)?;
    validate(&snapshot)?;
    Ok(snapshot)
}

fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

fn check_row(row: &Value, n: u64, first: &mut Option<u64>, pfc: bool) -> Result<()> {
    if pfc {
        let tick = row["sample"]["tick"]
            .as_u64()
            .context("PFC 采样缺少整数时钟。")?;
        let start = *first.get_or_insert(tick);
        ensure!(
            start.checked_add(n) == Some(tick)
                && row["control"]["current_tick"] == tick
                && row["gates"]["segments"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
                && row["end"].is_object(),
            "PFC 第 {} 拍时钟或门极记录错误。",
            n + 1
        );
    } else {
        let tick = row["load_tick"].as_u64().context("LLC 装载时刻缺失。")?;
        let end = row["cycle_end_tick"]
            .as_u64()
            .context("LLC 周期结束时刻缺失。")?;
        ensure!(
            row["s"] == n + 1
                && tick == first.unwrap_or(0)
                && end > tick
                && row["period_ticks"] == end - tick
                && row["edges"].as_array().is_some_and(|a| a.len() == 4)
                && row["measurement"].is_object(),
            "LLC 第 {} 周期装载、边沿或时序错误。",
            n + 1
        );
        *first = Some(end);
    }
    Ok(())
}

fn seal(manifest: &Value) -> Result<String> {
    Ok(sha256(&serde_json::to_vec(manifest)?))
}

/// 流式落盘。只有最后一次成功刷新的连续前缀可作为 D。
pub struct Writer {
    stream: BufWriter<File>,
    hash: Sha256,
    manifest: Value,
    count: u64,
    bytes: u64,
    position: Option<u64>,
    limit: u64,
}

impl Writer {
    pub fn create(dir: &Path, snapshot: &Value, id: &str) -> Result<Self> {
        let limit = validate(snapshot)?;
        let bytes = serde_json::to_vec(snapshot)?;
        ensure!(
            bytes.len() <= MAX_LINE as usize && !id.trim().is_empty(),
            "专项输入过大或缺少运行标识。"
        );
        write_new(&dir.join("snapshot.json"), &bytes)?;
        let manifest = json!({"format":FORMAT,"kind":snapshot["kind"],"caseId":snapshot["caseId"],
            "runId":id,"snapshotSha256":sha256(&bytes),"recordComplete":false,"D":0,"S":0});
        Ok(Self {
            stream: BufWriter::new(File::create_new(dir.join("frames.jsonl"))?),
            hash: Sha256::new(),
            manifest,
            count: 0,
            bytes: 0,
            position: None,
            limit,
        })
    }

    pub fn push(&mut self, row: &Value) -> Result<()> {
        ensure!(self.count < self.limit, "专项记录出现多余拍。");
        check_row(
            row,
            self.count,
            &mut self.position,
            self.manifest["kind"] == "pfc",
        )?;
        let mut bytes = serde_json::to_vec(row)?;
        bytes.push(b'\n');
        self.bytes += bytes.len() as u64;
        ensure!(
            bytes.len() as u64 <= MAX_LINE && self.bytes <= MAX_STREAM,
            "专项帧或累计数据超过预算。"
        );
        self.stream.write_all(&bytes)?;
        self.hash.update(bytes);
        self.count += 1;
        self.manifest["S"] = self.count.into();
        if self.count.is_multiple_of(512) {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.stream.flush()?;
        self.stream.get_ref().sync_data()?;
        self.manifest["D"] = self.count.into();
        Ok(())
    }

    pub fn finish(mut self, dir: &Path, result: &Result<Value>, cancelled: bool) -> Result<Value> {
        self.flush()?;
        let complete =
            !cancelled && result.as_ref().is_ok_and(Value::is_object) && self.count == self.limit;
        self.manifest["framesSha256"] = format!("{:x}", self.hash.finalize()).into();
        self.manifest["recordComplete"] = complete.into();
        self.manifest["status"] = if cancelled {
            "cancelled"
        } else if complete {
            "completed"
        } else {
            "failed"
        }
        .into();
        if let Ok(summary) = result
            && complete
        {
            self.manifest["summary"] = summary.clone();
        }
        if let Err(error) = result {
            self.manifest["error"] = format!("{error:#}").into();
        }
        self.manifest["manifestSha256"] = seal(&self.manifest)?.into();
        write_new(
            &dir.join("manifest.json"),
            &serde_json::to_vec(&self.manifest)?,
        )?;
        Ok(self.manifest)
    }
}

/// 仅在返回成功后才可发布回调收集的结果。快照、帧、指标及终态共同校验。
pub fn read(dir: &Path, emit: &mut dyn FnMut(&Value) -> Result<()>) -> Result<Value> {
    let mut m = parse_json(&bounded(&dir.join("manifest.json"), 2 * 1024 * 1024)?)?;
    let hash = m
        .as_object_mut()
        .and_then(|o| o.remove("manifestSha256"))
        .context("缺少专项清单摘要。")?;
    ensure!(hash == seal(&m)?, "专项指标或清单已改变。");
    m["manifestSha256"] = hash;
    let bytes = bounded(&dir.join("snapshot.json"), MAX_LINE)?;
    let snapshot = parse_json(&bytes)?;
    let count = validate(&snapshot)?;
    ensure!(
        m["format"] == FORMAT
            && m["snapshotSha256"] == sha256(&bytes)
            && m["caseId"] == snapshot["caseId"]
            && m["kind"] == snapshot["kind"]
            && m["runId"].as_str().is_some_and(|id| !id.trim().is_empty())
            && m["status"] == "completed"
            && m["recordComplete"] == true
            && m["S"] == count
            && m["D"] == count
            && m["summary"].is_object(),
        "专项快照、工况或已完成状态不一致。"
    );
    let file = File::open(dir.join("frames.jsonl"))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_STREAM,
        "专项帧文件无效或过大。"
    );
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut hash = Sha256::new();
    let mut position = None;
    for n in 0..count {
        buf.clear();
        let size = reader.by_ref().take(MAX_LINE).read_until(b'\n', &mut buf)?;
        ensure!(
            size > 1 && buf.last() == Some(&b'\n'),
            "第 {} 帧截断或超长。",
            n + 1
        );
        hash.update(&buf);
        let row: Value =
            serde_json::from_slice(&buf).with_context(|| format!("第 {} 帧无法解析。", n + 1))?;
        check_row(&row, n, &mut position, m["kind"] == "pfc")?;
        emit(&row)?;
    }
    ensure!(
        reader.fill_buf()?.is_empty() && m["framesSha256"] == format!("{:x}", hash.finalize()),
        "专项记录多出帧或帧摘要不一致。"
    );
    Ok(m)
}
