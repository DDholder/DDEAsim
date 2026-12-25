//! 工作台的 PCB 文件绑定和场数据分块。文件选择由宿主负责，界面不能通过改写
//! 分析配置的路径来切换已授权的板文件。独立保存时重新计算相对路径。

use ddea_pcb::{
    Board, Diagnostic, Mesh, Point, Study,
    dc::{Field, Solution},
    digest, read_board,
};
use serde::Serialize;
use std::{
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<Diagnostic>>;

fn issue(code: &str, message: &str, field: &str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::new(
            code,
            "desktop",
            message,
            "请重新选择源文件并核对路径、版本和端口",
        )
        .at(field),
    )
}

fn bytes(path: &Path) -> Result<Vec<u8>> {
    const LIMIT: u64 = 128 * 1024 * 1024;
    let bad = || {
        issue(
            "pcb.open",
            "无法读取 PCB 文件，请选择可访问的普通文件",
            "boardPath",
        )
    };
    if !ddea_project::local_root(path) {
        return Err(bad());
    }
    let file = File::open(path).map_err(|_| bad())?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(bad());
    }
    let mut data = vec![];
    file.take(LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|_| bad())?;
    if data.len() as u64 > LIMIT {
        return Err(issue(
            "pcb.open.limit",
            "PCB 工作台单文件上限为 128 MiB",
            "boardPath",
        ));
    }
    Ok(data)
}

fn checked_path(relative: &str, field: &str) -> Result<()> {
    if relative.trim().is_empty()
        || relative.contains([':', '\0'])
        || Path::new(relative)
            .components()
            .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
    {
        return Err(issue("pcb.path", "配置中须使用本地相对路径", field));
    }
    Ok(())
}

fn rebase(path: &Path, base: &Path) -> Result<String> {
    let bad = || {
        issue(
            "pcb.path",
            "无法生成相对路径，请将配置另存到与版图相同的磁盘",
            "boardPath",
        )
    };
    let base = std::path::absolute(base).map_err(|_| bad())?;
    let path = std::path::absolute(path).map_err(|_| bad())?;
    let shared = path
        .components()
        .zip(base.components())
        .take_while(|(a, b)| a == b)
        .count();
    if shared == 0 {
        return Err(bad());
    }
    let mut relative = PathBuf::new();
    for _ in base.components().skip(shared) {
        relative.push("..");
    }
    relative.extend(path.components().skip(shared));
    let result = relative.to_str().ok_or_else(bad)?.replace('\\', "/");
    checked_path(&result, "boardPath")?;
    Ok(result)
}

pub struct Document {
    pub board: Board,
    pub study: Option<Study>,
    pub board_path: String,
    pub name: String,
    base: PathBuf,
    file: PathBuf,
}

impl Document {
    pub fn open(path: &Path) -> Result<Self> {
        let base = path
            .parent()
            .ok_or_else(|| issue("pcb.path", "未找到源目录", "boardPath"))?
            .to_owned();
        let mut input = bytes(path)?;
        let study = if input.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') {
            if input.len() > 4 << 20 {
                return Err(issue("pcb.study.json", "分析配置超过 4 MiB", "study"));
            }
            let value = ddea_project::parse_json(&input).map_err(|_| {
                issue(
                    "pcb.study.json",
                    "配置不是有效的 JSON 或含重复字段",
                    "study",
                )
            })?;
            if value.get("caseId").is_some() {
                None
            } else {
                Some(serde_json::from_value::<Study>(value).map_err(|_| {
                    issue(
                        "pcb.study.schema",
                        "分析配置字段缺失、未知或类型有误",
                        "study",
                    )
                })?)
            }
        } else {
            None
        };
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let board_path = if let Some(s) = &study {
            checked_path(&s.board_path, "boardPath")?;
            if let Some(p) = &s.schematic_path {
                checked_path(p, "schematicPath")?;
            }
            input = bytes(&base.join(&s.board_path))?;
            s.board_path.clone()
        } else {
            name.clone()
        };
        let board = read_board(&input)?;
        let file = base.join(&board_path);
        Ok(Self {
            board,
            study,
            board_path,
            name,
            base,
            file,
        })
    }

    /// 打开旧配置时保留原摘要供复核。运行或另存前同时核验界面值和磁盘字节。
    pub fn checked_bytes(&self, study: &Study) -> Result<Vec<u8>> {
        if study.board_path != self.board_path {
            return Err(issue(
                "pcb.binding",
                "当前版图路径与分析配置不一致",
                "boardPath",
            ));
        }
        if let Some(p) = &study.schematic_path {
            checked_path(p, "schematicPath")?;
        }
        study.validate(&self.board)?;
        let data = bytes(&self.file)?;
        if digest(&data) != self.board.sha256 {
            return Err(issue(
                "pcb.board.changed",
                "源板已在外部修改，请重开并复核端口映射",
                "boardSha256",
            ));
        }
        Ok(data)
    }

    pub fn for_save(&self, mut study: Study, target: &Path) -> Result<Study> {
        self.checked_bytes(&study)?;
        let base = target
            .parent()
            .ok_or_else(|| issue("pcb.path", "未找到保存目录", "boardPath"))?;
        study.board_path = rebase(&self.file, base)?;
        if let Some(path) = &study.schematic_path {
            study.schematic_path = Some(rebase(&self.base.join(path), base)?);
        }
        Ok(study)
    }
}

#[derive(Serialize)]
pub struct Cell<'a> {
    points: [Point; 3],
    potentials: [f64; 3],
    layer: usize,
    sources: &'a [usize],
    field: &'a Field,
}

#[derive(Serialize)]
pub struct Chunk<'a> {
    pub cells: Vec<Cell<'a>>,
    pub total: usize,
    pub offset: usize,
}

pub fn chunk<'a>(
    mesh: &'a Mesh,
    solution: &'a Solution,
    offset: usize,
    limit: usize,
) -> Result<Chunk<'a>> {
    let total = mesh.triangles.len();
    let bad = || {
        issue(
            "pcb.record.range",
            "场数据分块范围非法或记录已损坏",
            "offset",
        )
    };
    if offset > total
        || !(1..=4096).contains(&limit)
        || mesh.nodes.len() != solution.potential_v.len()
        || solution.fields.len() != total
    {
        return Err(bad());
    }
    let mut cells = Vec::with_capacity(limit.min(total - offset));
    for (i, t) in mesh.triangles.iter().enumerate().skip(offset).take(limit) {
        if t.nodes.iter().any(|&n| n >= mesh.nodes.len()) {
            return Err(bad());
        }
        cells.push(Cell {
            points: t.nodes.map(|n| mesh.nodes[n]),
            potentials: t.nodes.map(|n| solution.potential_v[n]),
            layer: t.layer,
            sources: &t.sources,
            field: &solution.fields[i],
        });
    }
    Ok(Chunk {
        cells,
        total,
        offset,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ddea_pcb::dc::{rectangular_mesh, solve};
    use std::{fs, sync::atomic::AtomicBool};

    #[test]
    fn rebase_preserves_source_and_detects_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("铜条.json");
        let json = include_bytes!("../../../tests/pcb/analytical/strip_50mm.json");
        fs::write(&path, json).unwrap();
        let doc = Document::open(&path).unwrap();
        let mut s: Study =
            serde_json::from_slice(include_bytes!("../../../tests/pcb/studies/t01.json")).unwrap();
        s.board_path = "铜条.json".into();
        let dir = tmp.path().join("记录");
        fs::create_dir(&dir).unwrap();
        let target = dir.join("实验.json");
        let saved = doc.for_save(s.clone(), &target).unwrap();
        assert_eq!(saved.board_path, "../铜条.json");
        fs::write(&target, serde_json::to_vec(&saved).unwrap()).unwrap();
        let reopened = Document::open(&target).unwrap();
        assert_eq!(reopened.board.sha256, doc.board.sha256);
        assert_eq!(reopened.checked_bytes(&saved).unwrap(), json);
        s.board_path = "另一个文件.json".into();
        assert_eq!(doc.checked_bytes(&s).unwrap_err().code, "pcb.binding");
        fs::write(&path, "已变更").unwrap();
        assert_eq!(
            reopened.checked_bytes(&saved).unwrap_err().code,
            "pcb.board.changed"
        );
    }

    #[test]
    fn chunks_keep_full_precision_and_reject_broken_fields() {
        let flag = AtomicBool::new(false);
        let m = rectangular_mesh(0.05, 0.005, 35e-6, 10, 2, &flag).unwrap();
        let mut s = solve(&m, 1.72e-8, 10., 1e-10, 1000, &flag).unwrap();
        let end = chunk(&m, &s, 39, 4).unwrap();
        assert_eq!(end.total, 40);
        assert_eq!(end.cells.len(), 1);
        assert_eq!(
            end.cells[0].potentials,
            m.triangles[39].nodes.map(|n| s.potential_v[n])
        );
        assert!(chunk(&m, &s, 0, 4097).is_err());
        assert!(chunk(&m, &s, usize::MAX, 12).is_err());
        s.fields.pop();
        assert!(chunk(&m, &s, 0, 1).is_err());
    }
}
