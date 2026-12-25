use super::*;
use ddea_pcb::Study;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    format: String,
    status: String,
    record: ExperimentRecord,
    version: String,
    dependencies: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
}

pub(super) fn publish(
    a: &mut Archive<'_>,
    r: &ExperimentRecord,
    output: &Value,
    files: BTreeMap<String, String>,
    cancel: &AtomicBool,
) -> Result<()> {
    if r.metrics.iter().any(|m| !m.value.is_finite()) {
        return Err(problem("metrics", "数值结果非有限，拒绝发布"));
    }
    a.json("result.json", output)?;
    let report = report::markdown(r, output, &files);
    a.write("report.md", |w| w.write_all(report.as_bytes()))?;
    for (name, contents) in files {
        a.write(&name, |w| w.write_all(contents.as_bytes()))?;
    }
    let manifest = Manifest {
        format: FORMAT.into(),
        status: "completed".into(),
        record: r.clone(),
        version: env!("CARGO_PKG_VERSION").into(),
        dependencies: archive::versions(),
        files: a.files.clone(),
    };
    let raw = serde_json::to_vec_pretty(&manifest).map_err(|_| archive::output("manifest.json"))?;
    a.write("manifest.sha256", |w| w.write_all(digest(&raw).as_bytes()))?;
    a.write("manifest.tmp", |w| w.write_all(&raw))?;
    check_cancel(cancel)?;
    fs::rename(a.dir.join("manifest.tmp"), a.dir.join("manifest.json"))
        .map_err(|_| archive::output("manifest.json"))
}

fn permitted(name: &str) -> bool {
    matches!(
        name,
        "board.bin"
            | "study.json"
            | "experiment.json"
            | "result.json"
            | "report.md"
            | "buck.csv"
            | "replay.cir"
            | "replay.csv"
            | "load.csv"
            | "temperatures.csv"
            | "history.csv"
            | "network.cir"
            | "impedance.csv"
            | "branches.csv"
            | "spectrum.csv"
            | "step.csv"
            | "receiver.csv"
            | "ideal.csv"
            | "manual.csv"
            | "extracted.csv"
            | "ideal.cir"
            | "manual.cir"
            | "extracted.cir"
    ) || (1..=16).any(|n| name == format!("network.s{n}p"))
}
/// 只接受固定文件名。先验证完整性，再解码运行记录。上游源目录不从配置读取。
pub fn verify(dir: &Path) -> Result<ExperimentRecord> {
    let dir = local(dir)?;
    let bad = || archive::invalid("manifest.json");
    let sha = read_limited(&dir.join("manifest.sha256"), 64).map_err(|_| bad())?;
    archive::verify_hash(
        &dir,
        "manifest.json",
        std::str::from_utf8(&sha).map_err(|_| bad())?,
    )?;
    let manifest: Manifest = archive::read(&dir, "manifest.json")?;
    let r = manifest.record;
    if manifest.format != FORMAT
        || manifest.status != "completed"
        || r.format != FORMAT
        || Uuid::parse_str(&r.run_id).is_err()
        || r.metrics.is_empty()
        || ![
            "study.json",
            "board.bin",
            "experiment.json",
            "result.json",
            "report.md",
        ]
        .iter()
        .all(|k| manifest.files.contains_key(*k))
    {
        return Err(bad());
    }
    for (name, sha) in &manifest.files {
        if !permitted(name) {
            return Err(bad());
        }
        archive::verify_hash(&dir, name, sha)?;
    }
    let study: Study = archive::read(&dir, "study.json")?;
    if study.board_path != "board.bin" || study.schematic_path.is_some() {
        return Err(archive::invalid("study.json"));
    }
    let base = super::super::freeze(study, &read_limited(&dir.join("board.bin"), 128 << 20)?)?;
    let exp: Experiment = archive::read(&dir, "experiment.json")?;
    if r.kind != exp.kind()
        || r.title != exp.title()
        || r.study_digest != base.digest()
        || r.board_sha256 != base.board().sha256
        || r.input_digest != input_digest(&base, &exp, &r.parent)?
        || r.parent.as_ref().is_some_and(|p| {
            p.input_digest != base.digest()
                || p.manifest_hash.len() != 64
                || !matches!(exp, Experiment::Thermal(_))
        })
    {
        return Err(archive::invalid("experiment.json"));
    }
    Ok(r)
}

pub fn read_output(dir: &Path, id: &str, expected: &str) -> Result<Value> {
    let record = verify(dir)?;
    if record.run_id != id || record.input_digest != expected {
        return Err(archive::invalid("manifest.json"));
    }
    archive::read(dir, "result.json")
}

/// 页面按段读取，避免一次发送整板温度场或全部历史时间片。
pub fn read_part(
    data: &Value,
    key: &str,
    frame: usize,
    offset: usize,
    limit: usize,
) -> Result<Value> {
    read_stride(data, key, frame, offset, limit, 1)
}
pub fn read_stride(
    data: &Value,
    key: &str,
    frame: usize,
    offset: usize,
    limit: usize,
    stride: usize,
) -> Result<Value> {
    let row = match key {
        "buckSamples" => &data["buckSamples"],
        "cells" => &data["cells"],
        "temperatures" => &data["transient"]["frames"][frame]["temperatureC"],
        "history" => &data["transient"]["history"],
        "sweep" => &data["sweep"],
        "points" => &data["response"]["points"],
        "spectrum" => &data["spectrum"],
        "source" => &data["source"],
        "waveform" => &data["cases"][frame]["waveform"],
        _ => return Err(problem("key", "未知的结果分块")),
    };
    let items = row
        .as_array()
        .ok_or_else(|| problem("key", "该运行没有对应的数据分块"))?;
    if limit == 0 || limit > 4096 || offset > items.len() || !(1..=1_000_000).contains(&stride) {
        return Err(problem("limit", "分块范围无效，每次可读 1～4096 项"));
    }
    Ok(
        json!({"offset":offset,"total":items.len(),"items":items[offset..].iter().step_by(stride).take(limit).collect::<Vec<_>>()}),
    )
}
