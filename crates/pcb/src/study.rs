use crate::{Board, Diagnostic, Point, digest};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Study {
    pub schema_version: u32,
    pub board_path: String,
    pub board_sha256: String,
    pub temperature_c: f64,
    pub material: Material,
    pub paths: Vec<Excitation>,
    pub mesh: MeshSettings,
    #[serde(default)]
    pub schematic_path: Option<String>,
    #[serde(default)]
    pub research_variable: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Material {
    pub resistivity_ohm_m: f64,
    pub temperature_c: f64,
    pub source: String,
    #[serde(default)]
    pub thickness_m: BTreeMap<String, f64>,
    #[serde(default)]
    pub z_m: BTreeMap<String, f64>,
    pub plating_m: Option<f64>,
    pub diameter_kind: Option<String>,
    #[serde(default)]
    pub via_plating_m: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Port {
    pub reference: String,
    pub pin: String,
    pub layer: String,
    pub id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Excitation {
    pub name: String,
    pub current_a: f64,
    pub inlet: Port,
    pub outlet: Port,
    #[serde(default)]
    pub probes: Vec<[Port; 2]>,
    #[serde(default)]
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Section {
    pub layer: String,
    pub start: Point,
    pub end: Point,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MeshSettings {
    pub edge_m: f64,
    pub levels: usize,
    pub max_triangles: usize,
    pub tolerance: f64,
    pub max_iterations: usize,
}

pub(crate) fn invalid(field: &str, message: &str) -> Diagnostic {
    Diagnostic::new(
        "pcb.study.invalid",
        "study",
        message,
        "请核对分析配置、SI 单位和材料来源",
    )
    .at(field)
}

pub(crate) fn poll(cancel: &AtomicBool) -> Result<(), Diagnostic> {
    if cancel.load(Ordering::Relaxed) {
        Err(Diagnostic::cancelled())
    } else {
        Ok(())
    }
}

impl Study {
    pub fn input_digest(&self) -> Result<String, Diagnostic> {
        let mut frozen = self.clone();
        // 同一板的路径、原理图导航路径和研究备注不改变求解值。
        frozen.board_path.clear();
        frozen.schematic_path = None;
        frozen.research_variable = None;
        let bytes =
            serde_json::to_vec(&frozen).map_err(|_| invalid("study", "无法规范化分析配置"))?;
        Ok(digest(&bytes))
    }

    pub fn validate(&self, board: &Board) -> Result<(), Diagnostic> {
        if self.schema_version != 1 {
            return Err(invalid("schemaVersion", "仅支持第 1 版 PCB 分析配置"));
        }
        if self.board_sha256 != board.sha256 || self.board_sha256.len() != 64 {
            return Err(Diagnostic::new(
                "pcb.board.changed",
                "study",
                "源板已变更或未锁定",
                "请重新核对层、材料、焊盘和引脚映射，再更新摘要",
            )
            .at("boardSha256"));
        }
        if self.board_path.trim().is_empty() || std::path::Path::new(&self.board_path).is_absolute()
        {
            return Err(invalid("boardPath", "须指定相对板文件路径"));
        }
        let m = &self.material;
        if !self.temperature_c.is_finite()
            || self.temperature_c <= -273.15
            || self.temperature_c != m.temperature_c
        {
            return Err(invalid("material.temperatureC", "须提供工作温度下的电阻率"));
        }
        if !(m.resistivity_ohm_m > 0. && m.resistivity_ohm_m.is_finite())
            || m.source.trim().is_empty()
        {
            return Err(invalid(
                "material.resistivityOhmM",
                "电阻率须为有限正值并标明来源",
            ));
        }
        let known = |name: &str| board.layers.iter().any(|l| l.name == name);
        for (name, t) in &m.thickness_m {
            if !known(name) || !valid_thickness(*t) {
                return Err(invalid(
                    &format!("material.thicknessM.{name}"),
                    "铜层未知或厚度超出范围",
                ));
            }
        }
        for (name, z) in &m.z_m {
            if !known(name) || !z.is_finite() {
                return Err(invalid(&format!("material.zM.{name}"), "层高或图层无效"));
            }
        }
        if m.plating_m.is_some_and(|x| !valid_thickness(x)) {
            return Err(invalid("material.platingM", "单侧孔铜厚度无效"));
        }
        for (id, t) in &m.via_plating_m {
            if !valid_thickness(*t) || !board.holes.iter().any(|h| h.plated && h.id == *id) {
                return Err(invalid(
                    &format!("material.viaPlatingM.{id}"),
                    "指定孔不存在、未金属化或孔铜厚度无效",
                ));
            }
        }
        if self.paths.is_empty() || self.paths.len() > 2 {
            return Err(invalid("paths", "请选择一条路径或分别指定供电和回流"));
        }
        for path in &self.paths {
            if path.name.trim().is_empty()
                || !path.current_a.is_finite()
                || path.current_a <= 0.
                || path.current_a != self.paths[0].current_a
            {
                return Err(invalid(
                    "paths.currentA",
                    "须填写路径名，各段注流幅值必须相同且为有限正值",
                ));
            }
            for s in &path.sections {
                if !known(&s.layer)
                    || s.start == s.end
                    || !s.start.into_iter().chain(s.end).all(f64::is_finite)
                {
                    return Err(invalid(
                        "paths.sections",
                        "截面须指定有效图层和不同的两个端点",
                    ));
                }
            }
        }
        self.mesh.validate()
    }
}

pub(crate) fn valid_thickness(t: f64) -> bool {
    t > 0. && t <= 0.005
}

impl MeshSettings {
    pub fn validate(&self) -> Result<(), Diagnostic> {
        if !(self.edge_m > 0. && self.edge_m.is_finite() && matches!(self.levels, 1 | 3)) {
            return Err(invalid(
                "mesh.edgeM",
                "目标边长须为有限正值，网格限单档预览或三档复算",
            ));
        }
        if !((1..=2_000_000).contains(&self.max_triangles)
            && (1..=100_000).contains(&self.max_iterations)
            && self.tolerance > 0.
            && self.tolerance <= 1e-8)
        {
            return Err(invalid(
                "mesh",
                "单档三角形预算上限 200 万，迭代上限 10 万次，残差容限须在 (0, 10⁻⁸]",
            ));
        }
        Ok(())
    }
}
