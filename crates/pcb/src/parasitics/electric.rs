use super::ports::Plan;
use super::*;
use crate::geometry::{drill, shape};
use crate::overlay::{Rule, cut, merge};
use geo::{Area, MultiPolygon};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacitanceCell {
    pub ports: [usize; 2],
    pub layers: [usize; 2],
    pub gap_m: f64,
    pub area_m2: f64,
    pub capacitance_f: f64,
}

pub fn parallel_plate(area_m2: f64, gap_m: f64, relative_permittivity: f64) -> Result<f64> {
    let c = 8.8541878128e-12 * relative_permittivity * area_m2 / gap_m;
    if !(area_m2 > 0. && gap_m > 0. && relative_permittivity >= 1. && c.is_finite() && c > 0.) {
        return Err(problem(
            "capacitanceF",
            "平行板面积、间距与介质参数必须为有效正值",
        ));
    }
    Ok(c)
}

// 逐对积分相视的铜面，中间层的所有实铜都会屏蔽直接耦合，孔洞按真实钻孔扣除。
// Maxwell 矩阵保留回流导体为显式节点，端口一一对应，行和为零。
pub(super) fn extract_c(
    board: &Board,
    plan: &Plan,
    er: f64,
    cancel: &AtomicBool,
) -> Result<(Matrix, Vec<CapacitanceCell>)> {
    let n = plan.paths.len();
    let stack = &plan.layers;
    let mut matrix = vec![vec![0.; n]; n];
    let mut cells = vec![];
    let mut active = vec![vec![MultiPolygon::<f64>::new(vec![]); board.layers.len()]; n];
    for (i, sel) in plan.paths.iter().enumerate() {
        for r in &sel.prepared.geometry[0].regions {
            active[i][r.layer].0.push(r.copper.clone());
        }
    }
    let mut shields = vec![];
    for layer in 0..board.layers.len() {
        poll(cancel)?;
        let copper: Vec<_> = board
            .copper
            .iter()
            .filter(|c| c.layer == layer)
            .map(|c| shape(&c.polygon))
            .collect();
        let holes: Vec<_> = board
            .holes
            .iter()
            .filter(|h| (h.layers[0]..=h.layers[1]).contains(&layer))
            .map(drill)
            .collect();
        let sheets = merge(copper.iter());
        shields.push(if holes.is_empty() {
            sheets
        } else {
            cut(&sheets, &merge(holes.iter()), Rule::Difference)
        });
    }
    for (i, top) in active.iter().enumerate() {
        for (a, area) in top.iter().enumerate() {
            if area.0.is_empty() {
                continue;
            }
            let mut visible = area.clone();
            for b in a + 1..board.layers.len() {
                poll(cancel)?;
                if visible.0.is_empty() {
                    break;
                }
                let gap = stack.z[b] - stack.z[a] - 0.5 * (stack.thickness[b] + stack.thickness[a]);
                for (j, sheets) in active.iter().enumerate() {
                    if i == j || sheets[b].0.is_empty() {
                        continue;
                    }
                    let overlap = cut(&visible, &sheets[b], Rule::Intersect).unsigned_area();
                    if overlap <= 1e-18 {
                        continue;
                    }
                    let c = parallel_plate(overlap, gap, er)?;
                    matrix[i][i] += c;
                    matrix[j][j] += c;
                    matrix[i][j] -= c;
                    matrix[j][i] -= c;
                    cells.push(CapacitanceCell {
                        ports: [i, j],
                        layers: [a, b],
                        gap_m: gap,
                        area_m2: overlap,
                        capacitance_f: c,
                    });
                }
                if !shields[b].0.is_empty() {
                    visible = cut(&visible, &shields[b], Rule::Difference);
                }
            }
        }
    }
    Ok((matrix, cells))
}
