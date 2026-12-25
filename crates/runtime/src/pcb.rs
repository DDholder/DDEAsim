//! PCB 作业在运行前冻结配置与板文件，命令行、桌面共用同一条执行路径。
//! 每次只保留一档场量，运行目录只增不改。完整清单是成功发布的最后一步。
#![allow(clippy::result_large_err)]

mod archive;
pub mod demo;
pub mod experiment;
mod report;

use archive::Archive;
pub use archive::{read_bound_level, read_level, verify_record};
use ddea_pcb::{Analysis, Board, Convergence, Diagnostic, Mesh, Study, dc, prepare, read_board};
pub use report::{Comparison, Delta, compare, export_comparison};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Diagnostic>;
const FORMAT: &str = "ddea.pcb.dc/1";

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(Diagnostic::cancelled());
    }
    Ok(())
}

fn input_error(path: &Path) -> Diagnostic {
    Diagnostic::new(
        "pcb.input.read",
        "input",
        "无法读取 PCB 输入文件",
        "请使用可读的本机文件，核对相对路径和文件大小",
    )
    .at(path.display().to_string())
}

fn local(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path).map_err(|_| input_error(path))?;
    if !ddea_project::local_root(&absolute) {
        return Err(input_error(path));
    }
    Ok(absolute)
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let path = local(path)?;
    let err = || input_error(&path);
    if !path.is_file() {
        return Err(err());
    }
    let mut bytes = Vec::new();
    File::open(&path)
        .and_then(|f| f.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|_| err())?;
    if bytes.len() as u64 > limit {
        return Err(err());
    }
    Ok(bytes)
}

/// 仅提供只读访问，求解和归档永远消费同一份板文件字节。
pub struct Frozen {
    board: Board,
    study: Study,
    bytes: Vec<u8>,
    digest: String,
}

impl Frozen {
    pub fn study(&self) -> &Study {
        &self.study
    }
    pub fn board(&self) -> &Board {
        &self.board
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
}

pub fn inspect(path: &Path) -> Result<Board> {
    read_board(&read_limited(path, 128 << 20)?)
}

fn relative(study: &Study) -> Result<()> {
    for (field, path) in [
        ("boardPath", Some(study.board_path.as_str())),
        ("schematicPath", study.schematic_path.as_deref()),
    ] {
        if let Some(path) = path
            && (path.trim().is_empty()
                || Path::new(path)
                    .components()
                    .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir)))
        {
            return Err(Diagnostic::new(
                "pcb.input.path",
                "input",
                "PCB 资源路径必须相对于分析配置",
                "请重新选择本机板文件或关联的原理图",
            )
            .at(field));
        }
    }
    Ok(())
}

pub fn freeze(study: Study, board_bytes: &[u8]) -> Result<Frozen> {
    if board_bytes.len() > 128 << 20 {
        return Err(input_error(Path::new(&study.board_path)));
    }
    relative(&study)?;
    let board = read_board(board_bytes)?;
    study.validate(&board)?;
    Ok(Frozen {
        digest: study.input_digest()?,
        study,
        board,
        bytes: board_bytes.to_vec(),
    })
}

pub fn load(path: &Path) -> Result<Frozen> {
    let path = local(path)?;
    let bytes = read_limited(&path, 4 << 20)?;
    let value = ddea_project::parse_json(&bytes).map_err(|_| {
        Diagnostic::new(
            "pcb.study.json",
            "input",
            "PCB 配置不是有效的 JSON 或含重复字段",
            "请检查文件编码、括号与重复的键名",
        )
        .at(path.display().to_string())
    })?;
    let study: Study = serde_json::from_value(value).map_err(|_| {
        Diagnostic::new(
            "pcb.study.schema",
            "input",
            "PCB 配置字段缺失、未知或类型有误",
            "请对照第 1 版分析配置样例，数值字段使用 SI 单位",
        )
        .at(path.display().to_string())
    })?;
    relative(&study)?;
    let board_path = path
        .parent()
        .ok_or_else(|| input_error(&path))?
        .join(&study.board_path);
    freeze(study, &read_limited(&board_path, 128 << 20)?)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub input_digest: String,
    pub diagnostics: Vec<Diagnostic>,
    pub paths: Vec<Vec<Estimate>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleTriangle {
    pub layer: usize,
    pub points: [ddea_pcb::Point; 3],
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Estimate {
    pub sample: Vec<SampleTriangle>,
    pub nodes: usize,
    pub triangles: usize,
    pub barrels: usize,
    pub unknowns: usize,
    pub estimated_bytes: usize,
}

pub fn preview(frozen: &Frozen, cancel: &AtomicBool) -> Result<Preview> {
    let plan = prepare(&frozen.study, &frozen.board, cancel)?;
    let mut paths = Vec::new();
    for i in 0..frozen.study.paths.len() {
        let mut levels = Vec::new();
        for j in 0..frozen.study.mesh.levels {
            check_cancel(cancel)?;
            let mesh = plan.mesh(i, j, cancel)?;
            let nodes = mesh.nodes.len();
            let triangles = mesh.triangles.len();
            let barrels = mesh.barrels.len();
            let unknowns = dc::unknown_count(&mesh, cancel)?;
            // 估计网格、场量、稀疏行与工作向量。实测进程峰值另记，不用于替代资源门禁。
            let estimated_bytes = nodes * 96 + triangles * 256 + unknowns * 512 + barrels * 320;
            let sample = mesh
                .triangles
                .iter()
                .step_by(triangles.div_ceil(2048).max(1))
                .map(|t| SampleTriangle {
                    layer: t.layer,
                    points: t.nodes.map(|k| mesh.nodes[k]),
                })
                .collect();
            levels.push(Estimate {
                nodes,
                triangles,
                barrels,
                unknowns,
                estimated_bytes,
                sample,
            });
        }
        paths.push(levels);
    }
    Ok(Preview {
        input_digest: frozen.digest.clone(),
        diagnostics: plan.diagnostics,
        paths,
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub run_id: String,
    pub sequence: u64,
    pub elapsed_us: u64,
    pub stage: &'static str,
    pub path: Option<usize>,
    pub level: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathResult {
    pub port_ids: [String; 2],
    pub port_nets: [String; 2],
    /// 节点电位和单元场量按档分块存储，使用 read_level 取回。
    pub levels: Vec<Analysis>,
    pub changes: Vec<Convergence>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub run_id: String,
    pub study: Study,
    pub input_digest: String,
    pub layers: Vec<ddea_pcb::Layer>,
    pub paths: Vec<PathResult>,
    pub diagnostics: Vec<Diagnostic>,
    pub converged: bool,
    pub elapsed_ms: u64,
    pub peak_working_set_bytes: Option<usize>,
}

#[cfg(windows)]
fn peak_bytes() -> Option<usize> {
    use windows_sys::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let mut memory = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: 当前进程伪句柄始终可用，缓冲对象有效且长度与 Win32 结构一致。
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut memory,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    };
    (ok != 0).then_some(memory.PeakWorkingSetSize)
}

#[cfg(not(windows))]
fn peak_bytes() -> Option<usize> {
    None
}

fn execute(
    frozen: &Frozen,
    archive: &mut Archive<'_>,
    cancel: &AtomicBool,
    run_id: &str,
    notify: &mut impl FnMut(&'static str, Option<usize>, Option<usize>),
) -> Result<Record> {
    let start = Instant::now();
    notify("prepare", None, None);
    check_cancel(cancel)?;
    let study = &frozen.study;
    let plan = prepare(study, &frozen.board, cancel)?;
    archive.freeze(frozen)?;
    let mut paths = Vec::new();
    let mut diagnostics = plan.diagnostics.clone();
    let mut converged = study.mesh.levels == 3;
    for (i, path) in study.paths.iter().enumerate() {
        let ports = [&path.inlet, &path.outlet].map(|p| {
            frozen.board.copper.iter().find(|c| {
                c.kind == "strip"
                    || (frozen.board.layers[c.layer].name == p.layer
                        && p.id.as_ref().is_none_or(|id| *id == c.id)
                        && c.pad
                            .as_ref()
                            .is_some_and(|pad| pad.reference == p.reference && pad.pin == p.pin))
            })
        });
        let mut result = PathResult {
            port_ids: ports.map(|c| c.map(|v| v.id.clone()).unwrap_or_default()),
            port_nets: ports.map(|c| c.map(|v| v.net.clone()).unwrap_or_default()),
            levels: Vec::new(),
            changes: Vec::new(),
        };
        for j in 0..study.mesh.levels {
            notify("mesh", Some(i), Some(j));
            check_cancel(cancel)?;
            let mesh = plan.mesh(i, j, cancel)?;
            notify("solve", Some(i), Some(j));
            check_cancel(cancel)?;
            let mut analysis = plan.solve(i, &mesh, cancel)?;
            notify("write", Some(i), Some(j));
            check_cancel(cancel)?;
            archive.level(i, j, &mesh, &mut analysis)?;
            if let Some(previous) = result.levels.last() {
                let change = ddea_pcb::compare_levels(previous, &analysis, path.current_a)?;
                if j == 2 {
                    converged &= change.passed;
                    diagnostics.extend(change.diagnostics.iter().cloned());
                }
                result.changes.push(change);
            }
            result.levels.push(analysis);
        }
        paths.push(result);
    }
    let record = Record {
        run_id: run_id.to_owned(),
        study: study.clone(),
        input_digest: frozen.digest.clone(),
        layers: frozen.board.layers.clone(),
        diagnostics,
        converged,
        paths,
        elapsed_ms: start.elapsed().as_millis() as u64,
        peak_working_set_bytes: peak_bytes(),
    };
    archive.publish(&record)?;
    Ok(record)
}

/// 每次请求发出一次终态。半成品即使留在磁盘，也不能作为完整记录重开。
pub fn run(
    frozen: &Frozen,
    out: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> Result<Record> {
    let run_id = Uuid::new_v4().to_string();
    let mut sequence = 0;
    let start = Instant::now();
    let mut notify = |stage, path, level| {
        sequence += 1;
        progress(Progress {
            run_id: run_id.clone(),
            sequence,
            elapsed_us: start.elapsed().as_micros() as u64,
            stage,
            path,
            level,
        });
    };
    let result = Archive::create(out, cancel).and_then(|mut archive| {
        let result = execute(frozen, &mut archive, cancel, &run_id, &mut notify);
        if let Err(error) = &result {
            archive.failure(&run_id, error);
        }
        result
    });
    let status = match &result {
        Ok(_) => "completed",
        Err(d) if d.code == "pcb.cancelled" => "cancelled",
        Err(_) => "failed",
    };
    notify(status, None, None);
    result
}
