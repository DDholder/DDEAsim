//! L1 扫频只执行冻结的内置电路。每个测量窗可追溯到同次运行的原始命令和测量。
use super::{portable, reserve_output};
use anyhow::{Context, Result, ensure};
use ddea_compiler::l1_injection::Bench;
use ddea_control::{injection::Stimulus, l1_injection as analysis};
use ddea_project::{local_root, prepare_entry, read_verified_models, sha256};
use ddea_runtime::authorize_builtin;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Component, Path, absolute},
};
use uuid::Uuid;

pub(super) const FORMAT: &str = "ddea.l1-sweep/1";
const MAX_LINE: usize = 256 * 1024;
const MAX_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_ROWS: u64 = 2_000_000;

fn relative(s: &str) -> Result<&Path> {
    let path = Path::new(s);
    ensure!(
        !s.is_empty()
            && !s.contains(':')
            && path.components().all(|c| matches!(c, Component::Normal(_))),
        "扫频只允许使用工程内的相对文件名。"
    );
    Ok(path)
}

fn save(path: &Path, bytes: &[u8]) -> Result<String> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(sha256(bytes))
}

fn publish(out: &Path, mut manifest: Value) -> Result<Value> {
    manifest["manifestSha256"] = sha256(&serde_json::to_vec(&manifest)?).into();
    save(&out.join("manifest.json"), &serde_json::to_vec(&manifest)?)?;
    Ok(manifest)
}

fn check_manifest(mut m: Value) -> Result<Value> {
    let digest = m
        .as_object_mut()
        .and_then(|o| o.remove("manifestSha256"))
        .context("缺少 L1 扫频摘要。")?;
    ensure!(
        digest == sha256(&serde_json::to_vec(&m)?)
            && m["format"] == FORMAT
            && m["engine"] == "circuit-l1/1"
            && m["sourceKind"] == "L1_injection"
            && m["runId"].as_str().is_some_and(|s| !s.trim().is_empty())
            && m["recordComplete"] == true
            && m["ok"] == true
            && m["status"] == "completed"
            && m["D"] == m["S"]
            && m["S"].as_u64().is_some_and(|n| (1..=MAX_ROWS).contains(&n)),
        "L1 扫频清单不完整或已改变。"
    );
    Ok(m)
}

fn verify_rows(record: &Path, m: &Value) -> Result<()> {
    let file = File::open(record.join("frames.jsonl"))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_BYTES,
        "原始扫频记录无效或超限。"
    );
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut line = Vec::new();
    for i in 1..=m["D"].as_u64().context("缺少持久化位置。")? {
        line.clear();
        let n = reader
            .by_ref()
            .take(MAX_LINE as u64)
            .read_until(b'\n', &mut line)?;
        ensure!(
            n > 1 && line.last() == Some(&b'\n'),
            "原始扫频记录在第 {i} 拍截断。"
        );
        hasher.update(&line);
    }
    ensure!(
        reader.fill_buf()?.is_empty() && m["framesSha256"] == format!("{:x}", hasher.finalize()),
        "原始扫频记录的长度或摘要错误。"
    );
    Ok(())
}

/// 原始拍按实际接受顺序写入。每次等待或测量周期都带频率、幅值和从零开始的周期号。
struct Stream {
    file: BufWriter<File>,
    hash: Sha256,
    count: u64,
    bytes: u64,
    trials: u64,
}

impl Stream {
    fn push(&mut self, s: Stimulus, row: &Value) -> Result<()> {
        let mut data = row.clone();
        if data["warmup"] != true {
            data["omegaRadS"] = s.omega_rad_s.into();
            data["amplitude"] = s.amplitude.into();
            data["cycle"] = s.cycle.into();
            data["trial"] = self.trials.into();
        }
        data["frame"] = (self.count + 1).into();
        let mut bytes = serde_json::to_vec(&data)?;
        bytes.push(b'\n');
        self.bytes += bytes.len() as u64;
        ensure!(
            self.count < MAX_ROWS && bytes.len() <= MAX_LINE && self.bytes <= MAX_BYTES,
            "扫频原始拍、帧大小或总字节数超限。"
        );
        self.file.write_all(&bytes)?;
        self.hash.update(&bytes);
        self.count += 1;
        Ok(())
    }
}

pub(super) fn run(spec: &Value, source: &Path, out: &Path) -> Result<Value> {
    analysis::validate(spec).map_err(anyhow::Error::msg)?;
    let base = source.parent().context("未指定配置目录。")?;
    let project = base.join(relative(spec["project"].as_str().context("未指定电路。")?)?);
    ensure!(
        project.canonicalize()?.starts_with(base.canonicalize()?),
        "扫频工程越出配置目录。"
    );
    let (root, snapshot) = prepare_entry(&project)?;
    execute(spec, &root, &snapshot, out, None)
}

pub(super) fn replay(record: &Path, out: &Path, m: Value) -> Result<Value> {
    let m = check_manifest(m)?;
    analysis::validate(&m["spec"]).map_err(anyhow::Error::msg)?;
    let root = absolute(record)?.join("snapshot");
    ensure!(local_root(&root), "只可从本地快照重放。");
    let path = root.join("input.json");
    let bytes = fs::read(path)?;
    ensure!(sha256(&bytes) == m["snapshotSha256"], "L1 扫频快照已改变。");
    let bundle = ddea_project::parse_json(&bytes)?;
    ensure!(bundle["spec"] == m["spec"], "扫频配置与冻结输入不一致。");
    verify_rows(record, &m)?;
    execute(
        &m["spec"],
        &root.join("models"),
        &bundle["snapshot"],
        out,
        Some((record, &m)),
    )
}

fn execute(
    spec: &Value,
    root: &Path,
    snapshot: &Value,
    out: &Path,
    original: Option<(&Path, &Value)>,
) -> Result<Value> {
    authorize_builtin(snapshot)?;
    ensure!(
        ddea_record::is_circuit_l1(snapshot),
        "注入扫频仅允许冻结的 L1 电路。"
    );
    let models = read_verified_models(snapshot, root)?;
    ensure!(
        snapshot["resources"]
            .as_array()
            .is_some_and(|a| a.len() == models.len()),
        "L1 扫频只能冻结被本电路直接使用的内置模型卡。"
    );
    let dir = absolute(out)?;
    ensure!(local_root(&dir), "L1 扫频输出目录必须在本地。");
    let frozen = dir.join("snapshot");
    let model_dir = frozen.join("models");
    // 只用计划检查绑定。各档首次推进时，从本轮冻结的副本读取经过核对的模型。
    let mut bench = Bench::new(snapshot, &model_dir, spec)?;
    reserve_output(&dir, original.map(|(r, _)| r)).context("请指定原记录外的新输出目录。")?;
    fs::create_dir(&frozen)?;
    fs::create_dir(&model_dir)?;
    for (name, bytes) in models {
        let path = model_dir.join(relative(&name)?);
        fs::create_dir_all(path.parent().context("缺少模型父目录。")?)?;
        save(&path, &bytes)?;
    }
    let digest = save(
        &frozen.join("input.json"),
        &serde_json::to_vec(&json!({"spec":spec,"snapshot":snapshot}))?,
    )?;
    let id = Uuid::new_v4().to_string();
    let mut stream = Stream {
        file: BufWriter::new(File::create_new(dir.join("frames.jsonl"))?),
        hash: Sha256::new(),
        count: 0,
        bytes: 0,
        trials: 0,
    };
    let cancel = dir.join("CANCEL");
    let result = analysis::analyze(spec, &id, &mut |stimulus| {
        if cancel.exists() {
            return Err("已取消注入扫频。".into());
        }
        if stimulus.cycle == 0 {
            stream.trials += 1;
        }
        bench
            .cycle(stimulus, &mut |row| stream.push(stimulus, row))
            .map_err(|e| format!("{e:#}"))
    });
    stream.file.flush()?;
    stream.file.get_ref().sync_all()?;
    let hash = format!("{:x}", stream.hash.finalize());
    let mut manifest = json!({"format":FORMAT,"sourceKind":"L1_injection","engine":"circuit-l1/1",
        "spec":spec,"snapshotSha256":digest,"framesSha256":hash,"runId":id,"S":stream.count,"D":stream.count,
        "ok":false,"recordComplete":false,"status":"failed"});
    if cancel.exists() {
        manifest["status"] = "cancelled".into();
        publish(&dir, manifest)?;
        anyhow::bail!("扫频已取消，保留已写入的原始数据。");
    }
    let data = match result {
        Ok(data) => data,
        Err(reason) => {
            manifest["error"] = reason.clone().into();
            publish(&dir, manifest)?;
            anyhow::bail!(reason)
        }
    };
    if let Some((_, previous)) = original {
        if previous["framesSha256"] != hash
            || previous["snapshotSha256"] != digest
            || previous["trials"] != data["trials"]
            || previous["injected"]["original"]["points"] != data["injected"]["original"]["points"]
        {
            manifest["error"] = "原始命令、测量窗或扫频结果与原记录不一致。".into();
            publish(&dir, manifest)?;
            anyhow::bail!("注入重放与冻结记录不一致。")
        }
        manifest["replay"] = json!({"sourceRunId":previous["runId"],"identical":true});
    }
    for field in ["config", "trials", "injected", "hardware_status"] {
        manifest[field] = data[field].clone();
    }
    manifest["ok"] = true.into();
    manifest["recordComplete"] = true.into();
    manifest["status"] = "completed".into();
    let manifest = publish(&dir, manifest)?;
    Ok(
        json!({"ok":true,"runId":id,"output":portable(&dir),"frames":stream.count,
        "snapshotSha256":digest,"framesSha256":hash,"points":manifest["injected"]["original"]["points"],
        "replay":manifest["replay"]}),
    )
}
