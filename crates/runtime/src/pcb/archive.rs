//! 结果读取器只接受程序生成的固定文件名。清单和每个分块都验证摘要。

use super::{FORMAT, Frozen, Mesh, Record, Result, check_cancel, local, read_limited, report};
use ddea_pcb::{Analysis, Diagnostic, dc::Field, digest};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

const FIXED: [&str; 8] = [
    "board.bin",
    "study.json",
    "checks.json",
    "mesh.json",
    "ports.csv",
    "vias.csv",
    "losses.csv",
    "report.md",
];

pub(super) fn invalid(name: &str) -> Diagnostic {
    Diagnostic::new(
        "pcb.record.invalid",
        "record",
        "PCB 运行记录不完整、已损坏或版本不支持",
        "请检查清单和分块，使用上次完整记录或重新计算",
    )
    .at(name)
}

pub(super) fn output(name: &str) -> Diagnostic {
    Diagnostic::new(
        "pcb.record.write",
        "record",
        "无法创建或写入 PCB 运行记录",
        "请使用新的本机目录并检查写入权限和磁盘空间",
    )
    .at(name)
}

fn names(i: usize, j: usize) -> [String; 2] {
    [
        format!("p{i}-l{j}-mesh.json"),
        format!("p{i}-l{j}-fields.json"),
    ]
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    format: String,
    status: String,
    run_id: String,
    input_digest: String,
    board_sha256: String,
    files: BTreeMap<String, String>,
    version: String,
    dependencies: BTreeMap<String, String>,
    platform: String,
    threads: usize,
    command: String,
    elapsed_ms: u64,
    peak_working_set_bytes: Option<usize>,
}

struct BlockWriter<'a> {
    file: File,
    cancel: &'a AtomicBool,
    hash: Sha256,
}

impl Write for BlockWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        check_cancel(self.cancel).map_err(io::Error::other)?;
        let n = self.file.write(bytes)?;
        self.hash.update(&bytes[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fields {
    potential_v: Vec<f64>,
    fields: Vec<Field>,
}

pub(super) struct Archive<'a> {
    pub(super) dir: PathBuf,
    cancel: &'a AtomicBool,
    pub(super) files: BTreeMap<String, String>,
}

impl<'a> Archive<'a> {
    pub fn create(out: &Path, cancel: &'a AtomicBool) -> Result<Self> {
        let dir = local(out)?;
        fs::create_dir(&dir).map_err(|_| output(&out.display().to_string()))?;
        Ok(Self {
            dir,
            cancel,
            files: BTreeMap::new(),
        })
    }

    pub(super) fn write(
        &mut self,
        name: &str,
        save: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> Result<()> {
        check_cancel(self.cancel)?;
        let file = File::create_new(self.dir.join(name)).map_err(|_| output(name))?;
        let mut writer = BufWriter::with_capacity(
            64 * 1024,
            BlockWriter {
                file,
                cancel: self.cancel,
                hash: Sha256::new(),
            },
        );
        let done = save(&mut writer)
            .and_then(|_| writer.flush())
            .and_then(|_| writer.get_ref().file.sync_all());
        check_cancel(self.cancel)?;
        done.map_err(|_| output(name))?;
        self.files.insert(
            name.into(),
            format!("{:x}", writer.get_ref().hash.clone().finalize()),
        );
        Ok(())
    }

    pub(super) fn json(&mut self, name: &str, value: &impl Serialize) -> Result<()> {
        self.write(name, |w| {
            serde_json::to_writer(w, value).map_err(io::Error::other)
        })
    }

    pub fn freeze(&mut self, frozen: &Frozen) -> Result<()> {
        self.write("board.bin", |w| w.write_all(&frozen.bytes))?;
        let mut study = frozen.study.clone();
        study.board_path = "board.bin".into();
        study.schematic_path = None;
        self.json("study.json", &study)
    }

    pub fn level(&mut self, i: usize, j: usize, mesh: &Mesh, result: &mut Analysis) -> Result<()> {
        let [grid, data] = names(i, j);
        let fields = Fields {
            potential_v: std::mem::take(&mut result.solution.potential_v),
            fields: std::mem::take(&mut result.solution.fields),
        };
        self.json(&grid, mesh)?;
        self.json(&data, &fields)
    }

    pub fn publish(&mut self, record: &Record) -> Result<()> {
        let mut index = Vec::new();
        for (i, path) in record.paths.iter().enumerate() {
            for (j, level) in path.levels.iter().enumerate() {
                let [grid, data] = names(i, j);
                index.push(
                    json!({"path":i,"level":j,"mesh":grid,"fields":data,"stats":level.stats}),
                );
            }
        }
        self.json("mesh.json", &index)?;
        self.json("checks.json", record)?;
        for (name, bytes) in report::exports(record) {
            self.write(name, |w| w.write_all(bytes.as_bytes()))?;
        }
        check_cancel(self.cancel)?;
        let manifest = Manifest {
            format: FORMAT.into(),
            status: "completed".into(),
            run_id: record.run_id.clone(),
            input_digest: record.input_digest.clone(),
            board_sha256: record.study.board_sha256.clone(),
            files: self.files.clone(),
            version: env!("CARGO_PKG_VERSION").into(),
            dependencies: versions(),
            platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            threads: 1,
            command: "ddea pcb run study.json --out <新目录>".into(),
            elapsed_ms: record.elapsed_ms,
            peak_working_set_bytes: record.peak_working_set_bytes,
        };
        let data = serde_json::to_vec_pretty(&manifest).map_err(|_| output("manifest.json"))?;
        self.write("manifest.sha256", |w| w.write_all(digest(&data).as_bytes()))?;
        self.write("manifest.tmp", |w| w.write_all(&data))?;
        check_cancel(self.cancel)?;
        fs::rename(
            self.dir.join("manifest.tmp"),
            self.dir.join("manifest.json"),
        )
        .map_err(|_| output("manifest.json"))
    }

    pub fn failure(&self, run_id: &str, error: &Diagnostic) {
        self.failure_for(FORMAT, run_id, error);
    }
    pub(super) fn failure_for(&self, format: &str, run_id: &str, error: &Diagnostic) {
        let status = if error.code == "pcb.cancelled" {
            "cancelled"
        } else {
            "failed"
        };
        let value = json!({"format":format,"status":status,"runId":run_id,"diagnostics":[error]});
        // 仅作故障取证，写盘失败不覆盖原始诊断，也不发布成功清单。
        if let Ok(file) = File::create_new(self.dir.join("failure.json")) {
            let _ = serde_json::to_writer(file, &value);
        }
    }
}

pub(super) fn versions() -> BTreeMap<String, String> {
    include_str!("../../../../Cargo.lock")
        .split("[[package]]")
        .filter_map(|package| {
            let mut lines = package.trim().lines();
            let name = lines.next()?.strip_prefix("name = ")?.trim_matches('"');
            let version = lines.next()?.strip_prefix("version = ")?.trim_matches('"');
            matches!(
                name,
                "ddea-pcb" | "geo" | "spade" | "i_overlay" | "num-complex" | "rustfft"
            )
            .then(|| (name.to_owned(), version.to_owned()))
        })
        .collect()
}

fn block(dir: &Path, name: &str) -> Result<File> {
    let path = dir.join(name);
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(invalid(name));
    }
    File::open(path).map_err(|_| invalid(name))
}

pub(super) fn read<T: DeserializeOwned>(dir: &Path, name: &str) -> Result<T> {
    serde_json::from_reader(BufReader::with_capacity(65536, block(dir, name)?))
        .map_err(|_| invalid(name))
}

pub(super) fn verify_hash(dir: &Path, name: &str, hash: &str) -> Result<()> {
    let mut file = block(dir, name)?;
    let mut h = Sha256::new();
    let mut bytes = [0; 65536];
    loop {
        let n = file.read(&mut bytes).map_err(|_| invalid(name))?;
        if n == 0 {
            break;
        }
        h.update(&bytes[..n]);
    }
    if format!("{:x}", h.finalize()) != hash {
        return Err(invalid(name));
    }
    Ok(())
}

pub fn verify_record(dir: &Path) -> Result<Record> {
    let dir = local(dir)?;
    let err = || invalid("manifest.json");
    let hash = read_limited(&dir.join("manifest.sha256"), 64).map_err(|_| err())?;
    verify_hash(
        &dir,
        "manifest.json",
        std::str::from_utf8(&hash).map_err(|_| err())?,
    )?;
    let manifest: Manifest = read(&dir, "manifest.json")?;
    if manifest.format != FORMAT
        || manifest.status != "completed"
        || manifest.files.len() > FIXED.len() + 12
    {
        return Err(err());
    }
    // 先验证固定文件并核对冻结配置，再由合法的路径数和档数推导分块名。
    let verify = |name: &str| {
        verify_hash(
            &dir,
            name,
            manifest.files.get(name).ok_or_else(|| invalid(name))?,
        )
    };
    for name in FIXED {
        verify(name)?;
    }
    let study: ddea_pcb::Study = read(&dir, "study.json")?;
    if study.board_path != "board.bin" || study.schematic_path.is_some() {
        return Err(invalid("study.json"));
    }
    let frozen = super::freeze(study, &read_limited(&dir.join("board.bin"), 128 << 20)?)?;
    let record: Record = read(&dir, "checks.json")?;
    if manifest.run_id != record.run_id
        || manifest.input_digest != frozen.digest
        || record.input_digest != frozen.digest
        || record.study.input_digest()? != frozen.digest
        || manifest.board_sha256 != frozen.study.board_sha256
        || record.study.research_variable != frozen.study.research_variable
        || record.paths.len() != frozen.study.paths.len()
    {
        return Err(invalid("checks.json"));
    }
    let mut files = BTreeSet::from(FIXED.map(str::to_owned));
    let mut converged = frozen.study.mesh.levels == 3;
    for (i, path) in record.paths.iter().enumerate() {
        if path.levels.len() != frozen.study.mesh.levels
            || path.changes.len() + 1 != path.levels.len()
        {
            return Err(invalid("checks.json"));
        }
        for (j, level) in path.levels.iter().enumerate() {
            let s = &level.solution;
            let current = frozen.study.paths[i].current_a;
            let loss = s.layer_losses_w.values().sum::<f64>()
                + s.vias.iter().map(|v| v.loss_w).sum::<f64>();
            let power = s.voltage_drop_v * s.inlet_current_a;
            if level.stats.triangles == 0
                || level.stats.triangles > frozen.study.mesh.max_triangles
                || level.stats.nodes == 0
                || level.stats.area_m2 <= 0.
                || level.stats.min_quality <= 0.
                || !(0.0..=frozen.study.mesh.tolerance).contains(&s.residual)
                || (s.inlet_current_a - current).abs() > 1e-6 * current
                || (s.outlet_current_a + current).abs() > 1e-6 * current
                || (s.inlet_current_a + s.outlet_current_a).abs() > 1e-6 * current
                || power <= 0.
                || (loss - power).abs() > 1e-4 * power
                || (loss - s.copper_loss_w).abs() > 1e-10 * power
                || (s.resistance_ohm * current - s.voltage_drop_v).abs() > 1e-10 * s.voltage_drop_v
                || s.vias.iter().any(|v| {
                    v.resistance_ohm <= 0.
                        || v.loss_w < 0.
                        || v.layers.iter().any(|k| *k >= record.layers.len())
                })
                || s.layer_losses_w
                    .iter()
                    .any(|(k, w)| *k >= record.layers.len() || *w < 0.)
            {
                return Err(invalid("checks.json"));
            }
            if j > 0 {
                let c = ddea_pcb::compare_levels(&path.levels[j - 1], level, current)?;
                let saved = &path.changes[j - 1];
                if saved.passed != c.passed
                    || saved.voltage_change != c.voltage_change
                    || saved.loss_change != c.loss_change
                    || saved.via_changes != c.via_changes
                {
                    return Err(invalid("checks.json"));
                }
                if j == 2 {
                    converged &= c.passed;
                }
            }
            for name in names(i, j) {
                verify(&name)?;
                files.insert(name);
            }
        }
    }
    if converged != record.converged || !files.iter().eq(manifest.files.keys()) {
        return Err(err());
    }
    Ok(record)
}

pub fn read_level(dir: &Path, path: usize, level: usize) -> Result<(Mesh, Analysis)> {
    load_level(dir, path, level, None)
}

/// 桌面已打开的运行目录可能在再次读取前被替换，核对运行 ID 与输入摘要。
pub fn read_bound_level(
    dir: &Path,
    path: usize,
    level: usize,
    id: &str,
    digest: &str,
) -> Result<(Mesh, Analysis)> {
    load_level(dir, path, level, Some((id, digest)))
}

fn load_level(
    dir: &Path,
    path: usize,
    level: usize,
    expected: Option<(&str, &str)>,
) -> Result<(Mesh, Analysis)> {
    let record = verify_record(dir)?;
    if let Some((id, hash)) = expected
        && (id != record.run_id || hash != record.input_digest)
    {
        return Err(Diagnostic::new(
            "pcb.record.changed",
            "record",
            "磁盘上的 PCB 记录已更换",
            "请重新打开运行记录并复核输入摘要",
        ));
    }
    let mut analysis = record
        .paths
        .into_iter()
        .nth(path)
        .and_then(|p| p.levels.into_iter().nth(level))
        .ok_or_else(|| invalid("mesh.json"))?;
    let [grid, values] = names(path, level);
    let mesh: Mesh = read(dir, &grid)?;
    let fields: Fields = read(dir, &values)?;
    if fields.potential_v.len() != mesh.nodes.len()
        || fields.fields.len() != mesh.triangles.len()
        || analysis.solution.vias.len() != mesh.barrels.len()
        || analysis.stats.nodes != mesh.nodes.len()
        || analysis.stats.triangles != mesh.triangles.len()
        || mesh.triangles.iter().any(|t| {
            t.nodes.iter().any(|n| *n >= mesh.nodes.len()) || t.layer >= record.layers.len()
        })
        || mesh
            .barrels
            .iter()
            .any(|b| b.nodes.iter().any(|n| *n >= mesh.nodes.len()))
        || mesh
            .inlet
            .iter()
            .chain(&mesh.outlet)
            .chain(mesh.equipotential.iter().flatten())
            .any(|k| *k >= mesh.nodes.len())
        || fields
            .fields
            .iter()
            .any(|f| f.area_m2 <= 0. || f.loss_density_wpm2 < 0.)
    {
        return Err(invalid(&values));
    }
    analysis.solution.fields = fields.fields;
    analysis.solution.potential_v = fields.potential_v;
    Ok((mesh, analysis))
}
