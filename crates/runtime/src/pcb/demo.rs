//! 随包 EKA 数据只按固定清单读取。演示入口不接受页面指定的路径。
use super::{Diagnostic, Path, PathBuf, Result, read_limited};
use ddea_pcb::digest;

const CATALOG: &str = include_str!("../../../../tests/pcb/SHA256SUMS");
const EKA: &str = "EKA-Buck-ab8d1e7/";
pub const BOARD_SHA256: &str = "9c8e646190f567f59145975109ab07edf2fc128313b1f4cb57f714d6be2194b0";

fn problem(field: &str) -> Diagnostic {
    Diagnostic::new(
        "pcb.demo.invalid",
        "input",
        "EKA 演示工况不存在、文件缺失或摘要不符",
        "请从同一发行包恢复演示原件，改版请使用独立打开功能",
    )
    .at(field)
}

pub fn case_path(case: &str) -> Result<PathBuf> {
    let exe = std::env::current_exe().map_err(|_| problem("fixtures/pcb"))?;
    let dir = exe.parent().ok_or_else(|| problem("fixtures/pcb"))?;
    // 桌面程序位于根目录，CLI 位于 runtime。发行包不回退到开发者目录。
    let bundle = if dir.ends_with("runtime") {
        dir.parent().unwrap_or(dir)
    } else {
        dir
    };
    let root = bundle.join("fixtures/pcb");
    if root.is_dir() || bundle.join("bundle.json").is_file() {
        return verified_case(&root, case);
    }
    let repo = dir
        .ancestors()
        .take(4)
        .find(|p| p.ends_with("target"))
        .and_then(Path::parent)
        .ok_or_else(|| problem("fixtures/pcb"))?;
    verified_case(&repo.join("tests/pcb"), case)
}

fn verified_case(root: &Path, case: &str) -> Result<PathBuf> {
    macro_rules! cases {
        ($($id:literal),+) => {
            match case {
                $($id => include_bytes!(concat!("../../../../tests/pcb/studies/", $id, ".json")).as_slice(),)+
                _ => return Err(problem("case")),
            }
        };
    }
    let original = cases!(
        "t04-gnd-a",
        "t04-gnd-b",
        "t04-l101-a",
        "t04-l101-b",
        "t04-l201-a",
        "t04-l201-b"
    );
    let path = root.join(format!("studies/{case}.json"));
    if read_limited(&path, 1 << 20)? != original {
        return Err(problem(case));
    }
    for (hash, file) in CATALOG.lines().filter_map(|line| line.split_once("  ")) {
        if (file.starts_with(EKA) && (file.contains("/KiCad/") || file.ends_with("/LICENSE")))
            || file == "Buck负载实测.csv"
        {
            let bytes = read_limited(&root.join(file), 128 << 20)?;
            if digest(&bytes) != hash {
                return Err(problem(file));
            }
        }
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn six_cases_share_one_frozen_board_and_reject_paths() {
        for track in ["gnd", "l101", "l201"] {
            for variant in ["a", "b"] {
                let path = case_path(&format!("t04-{track}-{variant}")).unwrap();
                let model = crate::pcb::load(&path).unwrap();
                assert_eq!(model.board().sha256, BOARD_SHA256);
                assert_eq!(model.board().layers.len(), 4);
                assert_eq!(
                    model.study().material.via_plating_m.len(),
                    usize::from(variant == "b")
                );
            }
        }
        assert_eq!(
            case_path("../../study").unwrap_err().code,
            "pcb.demo.invalid"
        );
        assert!(case_path("").is_err());
    }
}
