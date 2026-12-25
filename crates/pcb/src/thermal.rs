//! 板级热网络。原始几何使用 m，热流流出为正，升温用 K，节点温度用 ℃。
//! 器件损耗和板铜分别记账。热网络中保留未激励铜、过孔及板框内的介质。
//! 瞬态只提交已收敛的时间窗，试算不改变上游的控制和开关事件记录。

mod board;
mod geometry;
mod network;
mod raster;
mod reduced;
pub use reduced::{ElectricalState, PhaseDrive, PhasePart};
mod transient;
pub use board::{estimate, solve_board, solve_board_with};
pub use network::{Boundary, Link, Network, Node, ThermalState, via_conductance};
pub use transient::*;

use crate::{Board, Diagnostic, Mesh, Point, Study, dc, poll};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::atomic::AtomicBool};

type Result<T> = std::result::Result<T, Diagnostic>;

fn err(field: impl Into<String>, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(
        "pcb.thermal.invalid",
        "thermal",
        message,
        "请核对热材料、SI 单位、工况及输入记录",
    )
    .at(field)
}
fn positive(v: f64) -> bool {
    v.is_finite() && v > 0.
}
fn nonnegative(v: f64) -> bool {
    v.is_finite() && v >= 0.
}
fn legal_temp(v: f64) -> bool {
    v.is_finite() && v > -273.15
}

/// 经校验的同一上游记录，各路径只可取一档完整网格和对应解。
pub struct CopperLoss<'a> {
    pub path: usize,
    pub mesh: &'a Mesh,
    pub solution: &'a dc::Solution,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThermalMaterial {
    pub source: String,
    pub in_plane_wpmk: f64,
    pub through_wpmk: f64,
    pub density_kgpm3: f64,
    pub specific_heat_jpkgk: f64,
    pub range_c: [f64; 2],
}
impl ThermalMaterial {
    fn check(&self, key: &str, ambient: f64) -> Result<()> {
        for (name, v) in [
            ("inPlaneWpmk", self.in_plane_wpmk),
            ("throughWpmk", self.through_wpmk),
            ("densityKgpm3", self.density_kgpm3),
            ("specificHeatJpkgk", self.specific_heat_jpkgk),
        ] {
            if !positive(v) {
                return Err(err(
                    format!("{key}.{name}"),
                    "热导率、密度和比热必须是有限正值",
                ));
            }
        }
        if self.source.trim().is_empty() {
            return Err(err(format!("{key}.source"), "未注明热材料来源"));
        }
        if !self.range_c.into_iter().all(legal_temp)
            || self.range_c[0] >= self.range_c[1]
            || !self.accepts(ambient)
        {
            return Err(err(
                format!("{key}.rangeC"),
                "材料适用温区无效或未覆盖环境温度",
            ));
        }
        Ok(())
    }
    fn accepts(&self, t: f64) -> bool {
        (self.range_c[0]..=self.range_c[1]).contains(&t)
    }
    fn capacity(&self, volume: f64) -> f64 {
        volume * self.density_kgpm3 * self.specific_heat_jpkgk
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Package {
    pub case_board_kpw: f64,
    pub case_jpk: f64,
    pub junction_case_kpw: Option<f64>,
    pub junction_jpk: Option<f64>,
    pub fixed_case_c: Option<f64>,
    pub case_ambient_kpw: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Device {
    pub reference: String,
    pub layer: String,
    #[serde(default)]
    pub pins: Vec<String>,
    pub source: String,
    /// 固定稳态损耗或瞬态参考电流下标称导通损耗。
    pub power_w: f64,
    pub package: Option<Package>,
    pub coefficient_per_k: Option<f64>,
    #[serde(default)]
    pub loss_table: Option<LossTable>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Contact {
    pub name: String,
    pub layer: String,
    pub min_m: Point,
    pub max_m: Point,
    pub boundary: ContactBoundary,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ContactBoundary {
    Insulated,
    Fixed {
        temperature_c: f64,
    },
    Convection {
        h_wpm2k: f64,
        temperature_c: f64,
    },
    Sink {
        contact_kpw: f64,
        ambient_kpw: f64,
        capacity_jpk: f64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThermalStudy {
    pub schema_version: u32,
    pub edge_m: f64,
    pub levels: usize,
    pub max_nodes: usize,
    pub ambient_c: f64,
    pub top_h_wpm2k: f64,
    pub bottom_h_wpm2k: f64,
    pub side_h_wpm2k: f64,
    pub threshold_c: f64,
    pub copper: ThermalMaterial,
    pub dielectric: ThermalMaterial,
    pub mask: ThermalMaterial,
    pub mask_thickness_m: f64,
    pub devices: Vec<Device>,
    pub contacts: Vec<Contact>,
    pub transient: Option<TransientStudy>,
    /// 控制暂停和恢复，排除于物理输入摘要之外。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<Continuation>,
}

impl Default for ThermalStudy {
    fn default() -> Self {
        let material = |name: &str, k, through, density, cp| ThermalMaterial {
            source: format!("试验假设，{name}，恒定物性"),
            in_plane_wpmk: k,
            through_wpmk: through,
            density_kgpm3: density,
            specific_heat_jpkgk: cp,
            range_c: [-50., 180.],
        };
        Self {
            schema_version: 1,
            edge_m: 0.004,
            levels: 3,
            max_nodes: 150_000,
            ambient_c: 25.,
            top_h_wpm2k: 10.,
            bottom_h_wpm2k: 10.,
            side_h_wpm2k: 0.,
            threshold_c: 40.,
            copper: material("铜", 400., 400., 8960., 385.),
            dielectric: material("FR4", 0.6, 0.3, 1850., 1000.),
            mask: material("阻焊层", 0.2, 0.2, 1250., 1200.),
            mask_thickness_m: 0.,
            devices: vec![],
            contacts: vec![],
            transient: None,
            continuation: None,
        }
    }
}
impl ThermalStudy {
    /// T11/T19 受控演示。功率独立指定，不把整机测量差额分配到器件。
    pub fn eka(transient: bool, feedback: bool) -> Self {
        let mut devices = vec![];
        for phase in 1..=2 {
            for (prefix, suffix, power_w, alpha, thermal_mass) in [
                ("Q", "01", 0.62, 0.005, 0.11),
                ("Q", "02", 0.41, 0.005, 0.11),
                ("L", "01", 0.35, 0.00393, 1.2),
                ("R", "03", 0.08, 0.0001, 0.05),
            ] {
                let mos = prefix == "Q";
                devices.push(Device {
                    reference: format!("{prefix}{phase}{suffix}"),
                    layer: "F.Cu".into(),
                    pins: vec![],
                    source: "演示假设，8 A 负载下给定器件损耗和等效热路，未经同板校准".into(),
                    power_w,
                    coefficient_per_k: Some(alpha),
                    loss_table: None,
                    package: Some(Package {
                        case_board_kpw: if mos { 4. } else { 7. },
                        case_jpk: thermal_mass,
                        junction_case_kpw: mos.then_some(2.),
                        junction_jpk: mos.then_some(0.012),
                        fixed_case_c: None,
                        case_ambient_kpw: None,
                    }),
                });
            }
        }
        Self {
            devices,
            edge_m: 0.003,
            mask_thickness_m: 15e-6,
            transient: transient.then(|| TransientStudy::eka(feedback)),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Estimate {
    pub rows: usize,
    pub columns: usize,
    pub layers: usize,
    pub max_nodes: usize,
    pub estimated_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cell {
    pub layer: usize,
    pub center_m: Point,
    pub area_m2: f64,
    pub copper_area_m2: f64,
    pub temperature_c: f64,
    pub rise_k: f64,
    pub gradient_kpm: Point,
    pub flux_wpm2: Point,
    /// 流向下一铜层的热流，最下层为零。
    pub through_w: f64,
    pub source_w: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mapping {
    pub source: String,
    pub input_w: f64,
    pub projected_w: f64,
    /// 按有源热单元归集的源功率权重，索引指向 cells 数组。
    pub weights: Vec<(usize, f64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceTemperature {
    pub reference: String,
    pub center_m: Point,
    pub layer: usize,
    pub board_c: f64,
    pub case_c: Option<f64>,
    pub junction_c: Option<f64>,
    pub loss_w: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Level {
    pub grid: Estimate,
    pub cell_size_m: Point,
    pub nodes: usize,
    pub links: usize,
    pub material_volume_m3: BTreeMap<String, f64>,
    pub iterations: usize,
    pub input_w: f64,
    pub boundary_w: BTreeMap<String, f64>,
    pub residual_w: f64,
    pub max_c: f64,
    pub min_c: f64,
    pub mean_c: f64,
    pub hot_area_m2: Vec<f64>,
    pub devices: Vec<DeviceTemperature>,
    pub max_change_k: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThermalResult {
    pub schema_version: u32,
    pub board_sha256: String,
    pub input_digest: String,
    pub layers: Vec<String>,
    pub levels: Vec<Level>,
    pub converged: bool,
    pub cells: Vec<Cell>,
    pub mappings: Vec<Mapping>,
    pub transient: Option<TransientResult>,
    pub diagnostics: Vec<Diagnostic>,
}
