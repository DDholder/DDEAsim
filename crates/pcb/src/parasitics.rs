//! 准静态寄生提取。端口按实际电流方向编号，复数采用 [实部, 虚部]。
use crate::{Board, Diagnostic, Material, MeshSettings, Port, digest, poll};
pub use num_complex::Complex64 as Complex;
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;

pub type Matrix = Vec<Vec<f64>>;
pub type ComplexMatrix = Vec<Vec<Complex>>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Conductor {
    pub name: String,
    pub inlet: Vec<Port>,
    pub outlet: Vec<Port>,
    pub net: String,
    pub role: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParasiticStudy {
    pub schema_version: u32,
    pub board_sha256: String,
    pub material: Material,
    pub dielectric_source: String,
    pub relative_permittivity: f64,
    pub loss_tangent: f64,
    pub conductors: Vec<Conductor>,
    pub reference_net: String,
    pub mesh: MeshSettings,
    pub frequencies_hz: Vec<f64>,
    pub reference_ohm: f64,
    pub skin_effect: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Network {
    pub port_names: Vec<String>,
    pub frequency_hz: [f64; 2],
    pub resistance_ohm: Matrix,
    pub inductance_h: Matrix,
    pub capacitance_f: Matrix,
    #[serde(default)]
    pub skin: Vec<FosterTerm>,
    #[serde(default)]
    pub loss_tangent: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FosterTerm {
    pub port: usize,
    pub pole_rad_s: f64,
    pub delta_ohm: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrequencyPoint {
    pub frequency_hz: f64,
    pub z_ohm: ComplexMatrix,
    pub s: ComplexMatrix,
}

mod network;
mod quality;
pub use network::{cascade, deembed, s_to_z, touchstone, z_to_s};
pub use quality::{Difference, Quality};

type Result<T> = std::result::Result<T, Diagnostic>;

fn problem(field: &str, message: &str) -> Diagnostic {
    Diagnostic::new(
        "pcb.parasitics.invalid",
        "parasitics",
        message,
        "请检查几何、端口方向、材料来源、模型边界与有效频段",
    )
    .at(field)
}

mod eka;
mod magnetic;
mod ports;
pub use eka::{eka_phase_study, eka_study, move_eka_c103};
pub use magnetic::{RectangularBar, uniform_bars};
pub use ports::{Contact, PortMap, Preflight, dc_limit, preflight};
mod electric;
mod spice;
pub mod switching;
pub use electric::{CapacitanceCell, parallel_plate};
pub use spice::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParasiticLevel {
    pub edge_m: f64,
    pub projection_cell_m: f64,
    pub triangles: Vec<usize>,
    pub unknowns: Vec<usize>,
    pub max_residual: f64,
    pub max_power_error: f64,
    pub resistance_ohm: Matrix,
    pub inductance_h: Matrix,
    pub change: Option<Difference>,
    pub max_dc_change: Option<f64>,
    pub loop_inductance_h: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParasiticResult {
    pub schema_version: u32,
    pub input_digest: String,
    pub board_sha256: String,
    pub model_digest: String,
    pub temperature_c: f64,
    pub ports: Vec<PortMap>,
    pub levels: Vec<ParasiticLevel>,
    pub capacitance_cells: Vec<CapacitanceCell>,
    pub model: Network,
    pub reduced_model: Network,
    pub quality: Quality,
    pub reference_ohm: f64,
    pub sweep: Vec<FrequencyPoint>,
    pub touchstone: String,
    /// 仅在三档复算通过后提供用于下游联算的子电路。
    pub spice: String,
    pub diagnostics: Vec<Diagnostic>,
    pub converged: bool,
}

fn frozen<T: Serialize>(item: &T) -> Result<String> {
    Ok(digest(
        &serde_json::to_vec(item).map_err(|_| problem("digest", "无法生成模型摘要"))?,
    ))
}

impl ParasiticStudy {
    pub fn input_digest(&self) -> Result<String> {
        frozen(self)
    }
}

// 对称薄板扩散的精确级数 x coth(x)=1+2Σ x²/(x²+n²π²)，x²=μ₀ t² s/(4ρ)。
// 高频尾项按一阶矩汇总，全部支路的低频斜率严格为 μ₀t²R/(12ρ)。
fn add_skin(terms: &mut Vec<FosterTerm>, port: usize, r: f64, thickness: f64, rho: f64) {
    use std::f64::consts::PI;
    if r <= 0. {
        return;
    }
    let tau = PI * 1e-7 * thickness * thickness / rho;
    let mut tail = PI * PI / 6.;
    const ORDER: usize = 24;
    for i in 1..=ORDER {
        let k = (i * i) as f64;
        tail -= 1. / k;
        terms.push(FosterTerm {
            port,
            pole_rad_s: k * PI * PI / tau,
            delta_ohm: 2. * r,
        });
    }
    let k = 3. * (ORDER as f64 + 0.5).powi(2);
    terms.push(FosterTerm {
        port,
        pole_rad_s: k * PI * PI / tau,
        delta_ohm: 2. * r * k * tail,
    });
}

pub fn extract(
    board: &Board,
    study: &ParasiticStudy,
    cancel: &AtomicBool,
) -> Result<ParasiticResult> {
    extract_with_progress(board, study, cancel, |_, _, _| {})
}

/// 各阶段进度，依次为已完成工作单元、预计总数、阶段说明。只发布完整提取结果。
pub fn extract_with_progress(
    board: &Board,
    study: &ParasiticStudy,
    cancel: &AtomicBool,
    mut report: impl FnMut(usize, usize, &str),
) -> Result<ParasiticResult> {
    let n = study.conductors.len();
    let total = (n + 1).saturating_mul(study.mesh.levels).saturating_add(3);
    report(0, total, "正在核对焊盘与返回路径");
    let plan = ports::plan(board, study, cancel)?;
    report(1, total, "正在计算跨层电容与屏蔽");
    let (capacitance_f, capacitance_cells) =
        electric::extract_c(board, &plan, study.relative_permittivity, cancel)?;
    let mut levels: Vec<ParasiticLevel> = vec![];
    let mut sweep = vec![];
    let mut last_model = None;
    let mut converged = false;
    let frequencies = &study.frequencies_hz;
    for (level, grid) in plan.grids.iter().enumerate() {
        let mut basis = vec![];
        let mut triangles = vec![];
        let mut unknowns = vec![];
        let mut r = vec![vec![0.; n]; n];
        let mut skin = vec![];
        let mut residual = 0_f64;
        let mut power = 0_f64;
        for (i, path) in plan.paths.iter().enumerate() {
            poll(cancel)?;
            report(
                2 + level * (n + 1) + i,
                total,
                &format!(
                    "第 {} 档，正在求解{}电流分布",
                    level + 1,
                    study.conductors[i].name
                ),
            );
            let mesh = path.prepared.mesh_contacts(
                0,
                level,
                path.groups.each_ref().map(|g| g.as_slice()),
                cancel,
            )?;
            let analysis = path.prepared.solve(0, &mesh, cancel)?;
            let solution = &analysis.solution;
            residual = residual.max(solution.residual);
            power = power.max(solution.power_error);
            r[i][i] = solution.resistance_ohm;
            if study.skin_effect {
                let mut losses = std::collections::BTreeMap::<u64, f64>::new();
                for (&l, &loss) in &solution.layer_losses_w {
                    *losses
                        .entry(plan.layers.thickness[l].to_bits())
                        .or_default() += loss;
                }
                for (b, v) in mesh.barrels.iter().zip(&solution.vias) {
                    *losses.entry(b.plating_m.to_bits()).or_default() += v.loss_w;
                }
                for (t, loss) in losses {
                    add_skin(
                        &mut skin,
                        i,
                        loss,
                        f64::from_bits(t),
                        study.material.resistivity_ohm_m,
                    );
                }
            }
            triangles.push(mesh.triangles.len());
            unknowns.push(solution.unknowns);
            basis.push(grid.project(board, &plan.layers, &mesh, &analysis, cancel)?);
        }
        report(2 + level * (n + 1) + n, total, "正在积分部分电感与互感");
        let inductance_h = grid.inductance(&plan.layers, &basis, cancel)?;
        let model = Network {
            port_names: study.conductors.iter().map(|p| p.name.clone()).collect(),
            frequency_hz: [frequencies[0], *frequencies.last().unwrap()],
            resistance_ohm: r.clone(),
            inductance_h: inductance_h.clone(),
            capacitance_f: capacitance_f.clone(),
            skin,
            loss_tangent: study.loss_tangent,
        };
        let trial = model.sweep(frequencies, study.reference_ohm, cancel)?;
        let mut change = None;
        let mut max_dc_change = None;
        if let Some(last) = levels.last() {
            let diff = quality::compare(&sweep, &trial, |_| true);
            let dc = (0..n)
                .map(|i| (r[i][i] - last.resistance_ohm[i][i]).abs() / r[i][i])
                .fold(0., f64::max);
            converged = level == 2
                && diff.max_magnitude_change <= 0.02
                && diff.max_phase_change_deg <= 2.
                && dc <= 0.01
                && triangles
                    .iter()
                    .zip(&last.triangles)
                    .all(|(fine, coarse)| fine > coarse);
            change = Some(diff);
            max_dc_change = Some(dc);
        }
        levels.push(ParasiticLevel {
            edge_m: study.mesh.edge_m / (1 << level) as f64,
            projection_cell_m: grid.h,
            triangles,
            unknowns,
            max_residual: residual,
            max_power_error: power,
            resistance_ohm: r,
            inductance_h,
            change,
            max_dc_change,
            loop_inductance_h: model.loop_inductance(&vec![1.; n])?,
        });
        sweep = trial;
        last_model = Some(model);
    }
    report(total - 1, total, "正在核对无源性、留出频点和导出模型");
    let model = last_model.ok_or_else(|| problem("mesh", "缺少提取结果"))?;
    let (reduced_model, quality) = model.reduce(frequencies, study.reference_ohm, cancel)?;
    let touchstone = touchstone(&sweep, study.reference_ohm)?;
    let mut diagnostics = plan.summary.diagnostics;
    let spice = if converged {
        reduced_model.to_spice()?
    } else {
        diagnostics.push(
            problem(
                "mesh.levels",
                "三档收敛条件未满足，当前结果仅供诊断，不能用于联合仿真",
            )
            .warning(),
        );
        String::new()
    };
    if !quality.reduced && !model.skin.is_empty() {
        diagnostics
            .push(problem("quality", "未选出满足留出误差的更低阶模型，保留完整模型").warning());
    }
    poll(cancel)?;
    let result = ParasiticResult {
        schema_version: 1,
        input_digest: study.input_digest()?,
        board_sha256: board.sha256.clone(),
        temperature_c: study.material.temperature_c,
        model_digest: frozen(&(&model, &reduced_model))?,
        ports: plan.summary.ports,
        levels,
        capacitance_cells,
        model,
        reduced_model,
        quality,
        reference_ohm: study.reference_ohm,
        sweep,
        touchstone,
        spice,
        diagnostics,
        converged,
    };
    report(total, total, "寄生提取完成");
    Ok(result)
}
