use crate::*;
use geo::{Area, BooleanOps, BoundingRect, Centroid, Intersects, Polygon};
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Analysis {
    pub solution: dc::Solution,
    pub stats: MeshStats,
    pub probe_v: Vec<f64>,
    pub section_apm2: Vec<f64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshStats {
    pub max_edge_m: f64,
    pub min_quality: f64,
    pub area_m2: f64,
    pub triangles: usize,
    pub nodes: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Convergence {
    pub passed: bool,
    pub voltage_change: f64,
    pub loss_change: f64,
    pub via_changes: Vec<f64>,
    pub diagnostics: Vec<Diagnostic>,
}

fn cross(a: Point, b: Point) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}

impl Prepared {
    pub fn solve(
        &self,
        path: usize,
        mesh: &Mesh,
        cancel: &AtomicBool,
    ) -> Result<Analysis, Diagnostic> {
        let Some(p) = self.study.paths.get(path) else {
            return Err(invalid("paths", "激励路径不存在"));
        };
        let m = &self.study.mesh;
        let solution = dc::solve(
            mesh,
            self.study.material.resistivity_ohm_m,
            p.current_a,
            m.tolerance,
            m.max_iterations,
            cancel,
        )?;
        let mut stats = MeshStats {
            max_edge_m: 0.,
            min_quality: 1.,
            area_m2: 0.,
            triangles: mesh.triangles.len(),
            nodes: mesh.nodes.len(),
        };
        for (t, f) in mesh.triangles.iter().zip(&solution.fields) {
            let lengths = mesh::edge_lengths(t.nodes.map(|i| mesh.nodes[i]));
            let squared = lengths.iter().map(|x| x * x).sum::<f64>();
            stats.max_edge_m = lengths.into_iter().fold(stats.max_edge_m, f64::max);
            stats.min_quality = stats
                .min_quality
                .min(4. * 3f64.sqrt() * f.area_m2 / squared);
            stats.area_m2 += f.area_m2;
        }
        let g = &self.geometry[path];
        let mut probe_v = vec![];
        for &[a, b] in &g.probes {
            let read = |i: usize| {
                probe(
                    mesh,
                    &solution,
                    &g.sources[i].shape,
                    self.board.copper[i].layer,
                    cancel,
                )
            };
            probe_v.push(read(a)? - read(b)?);
        }
        let mut section_apm2 = vec![];
        for section in &p.sections {
            let layer = self
                .board
                .layers
                .iter()
                .position(|l| l.name == section.layer)
                .unwrap();
            section_apm2.push(section_mean(
                mesh,
                &solution,
                layer,
                section.start,
                section.end,
            )?);
        }
        poll(cancel)?;
        Ok(Analysis {
            solution,
            stats,
            probe_v,
            section_apm2,
        })
    }
}

// 对每个相交三角形裁剪测点，线性场在交集上的面积均值等于质心值。
fn probe(
    mesh: &Mesh,
    s: &dc::Solution,
    pad: &Polygon,
    layer: usize,
    cancel: &AtomicBool,
) -> Result<f64, Diagnostic> {
    let (mut sum, mut area) = (0., 0.);
    let bounds = pad.bounding_rect().unwrap();
    for (idx, t) in mesh.triangles.iter().enumerate() {
        if idx % 1024 == 0 {
            poll(cancel)?;
        }
        if t.layer != layer {
            continue;
        }
        let [a, b, c] = t.nodes.map(|i| mesh.nodes[i]);
        let tri = geo::Triangle::new(a.into(), b.into(), c.into()).to_polygon();
        if !tri.bounding_rect().unwrap().intersects(&bounds) {
            continue;
        }
        let part = tri.intersection(pad);
        let Some(center) = part.centroid() else {
            continue;
        };
        let d = part.unsigned_area();
        let [x, y, z] = t.nodes.map(|i| s.potential_v[i]);
        let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(center.into(), a));
        let value = x + ((y - x) * cross(ap, ac) + (z - x) * cross(ab, ap)) / cross(ab, ac);
        sum += value * d;
        area += d;
    }
    if area <= 0. {
        return Err(invalid("paths.probes", "测点没有实铜接触面积"));
    }
    Ok(sum / area)
}

/// 沿截面右法向取正，仅对实铜长度积分。截面与网格边重合时仅计一次。
pub fn section_mean(
    mesh: &Mesh,
    s: &dc::Solution,
    layer: usize,
    start: Point,
    end: Point,
) -> Result<f64, Diagnostic> {
    let v = sub(end, start);
    let len = v[0].hypot(v[1]);
    if len == 0. || !len.is_finite() {
        return Err(invalid("section", "截面长度无效"));
    }
    let mut intervals = vec![];
    for (t, f) in mesh.triangles.iter().zip(&s.fields) {
        if t.layer != layer {
            continue;
        }
        let a = t.nodes.map(|i| mesh.nodes[i]);
        let mut lo = 0f64;
        let mut hi = 1f64;
        // 三角形三个半平面依次截取参数区间，兼容顺时针节点序。
        let sign = cross(sub(a[1], a[0]), sub(a[2], a[0])).signum();
        for k in 0..3 {
            let e = sub(a[(k + 1) % 3], a[k]);
            let d = sign * cross(e, v);
            let b = sign * cross(e, sub(a[k], start));
            if d > 0. {
                lo = lo.max(b / d);
            } else if d < 0. {
                hi = hi.min(b / d);
            } else if b > 0. {
                hi = lo;
                break;
            }
        }
        if hi > lo {
            intervals.push((lo, hi, cross(f.current_density_apm2, v) / len));
        }
    }
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut last, mut width, mut sum) = (0f64, 0., 0.);
    for (a, b, j) in intervals {
        let dx = (b - a.max(last)).max(0.);
        last = last.max(b);
        width += dx;
        sum += j * dx;
    }
    if width <= 0. {
        return Err(invalid("paths.sections", "截面未穿过该层实铜"));
    }
    Ok(sum / width)
}

pub fn compare_levels(
    a: &Analysis,
    b: &Analysis,
    current_a: f64,
) -> Result<Convergence, Diagnostic> {
    let (x, y) = (&a.solution, &b.solution);
    if !current_a.is_finite()
        || current_a <= 0.
        || x.vias.len() != y.vias.len()
        || x.vias
            .iter()
            .zip(&y.vias)
            .any(|(u, v)| u.id != v.id || u.layers != v.layers)
    {
        return Err(invalid("mesh", "两档网格的孔筒拓扑或激励不同"));
    }
    let mut diagnostics = vec![];
    let issue = |message: &str| {
        Diagnostic::new(
            "pcb.mesh.unconverged",
            "checks",
            message,
            "请检查原始几何和接触区，继续加密后复算",
        )
    };
    if b.stats.triangles <= a.stats.triangles || b.stats.max_edge_m >= a.stats.max_edge_m {
        diagnostics.push(issue("单元数未增加或最大边长未缩小"));
    }
    let voltage_change = (x.voltage_drop_v - y.voltage_drop_v).abs();
    let loss_change = (x.copper_loss_w - y.copper_loss_w).abs();
    if voltage_change > 0.01 * y.voltage_drop_v.abs() {
        diagnostics.push(issue("端口压降变化超过 1%"));
    }
    if loss_change > 0.01 * y.copper_loss_w.abs() {
        diagnostics.push(issue("总铜损变化超过 1%"));
    }
    let mut via_changes = vec![];
    for (u, v) in x.vias.iter().zip(&y.vias) {
        let diff = (u.current_a - v.current_a).abs();
        via_changes.push(diff);
        if diff
            > if v.current_a.abs() < 1e-6 {
                1e-6
            } else {
                0.005 * current_a
            }
        {
            diagnostics.push(issue("过孔分段电流变化超限").at(&v.id));
        }
    }
    Ok(Convergence {
        passed: diagnostics.is_empty(),
        voltage_change,
        loss_change,
        via_changes,
        diagnostics,
    })
}
