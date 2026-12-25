//! 单连通域直流求解。一阶三角形薄层单元与分段孔筒共用一套自由度。
//! 接触区各自等势，流出口为零电位。所有输入和输出均使用 SI 单位。

mod sparse;

use crate::poll;
use crate::{Barrel, Diagnostic, Mesh, Point, Triangle};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Solution {
    pub voltage_drop_v: f64,
    pub resistance_ohm: f64,
    pub copper_loss_w: f64,
    pub layer_losses_w: BTreeMap<usize, f64>,
    pub inlet_current_a: f64,
    pub outlet_current_a: f64,
    /// 与原始节点逐一对应，保留等势区内的节点。
    pub potential_v: Vec<f64>,
    /// 顺序与网格三角形一致。
    pub fields: Vec<Field>,
    /// 顺序与网格孔筒分段一致，按上层至下层为正。
    pub vias: Vec<ViaResult>,
    pub residual: f64,
    pub current_error: f64,
    pub power_error: f64,
    pub port_power_w: f64,
    pub iterations: usize,
    pub unknowns: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    pub current_density_apm2: Point,
    pub loss_density_wpm2: f64,
    pub area_m2: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViaResult {
    pub id: String,
    pub layers: [usize; 2],
    pub resistance_ohm: f64,
    pub current_a: f64,
    pub loss_w: f64,
}

fn failure(code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(
        code,
        "dc",
        message,
        "请检查材料与尺寸、网格质量、端口及跨层连通性",
    )
}

fn positive(x: f64) -> bool {
    x.is_finite() && x > 0.0
}

/// 建立用于均匀铜条解析验证和资源测试的结构网格。按行存放物理节点，
/// 每格沿左上至右下的对角线剖分，整条左右端边分别注流、流出。
pub fn rectangular_mesh(
    length_m: f64,
    width_m: f64,
    thickness_m: f64,
    nx: usize,
    ny: usize,
    cancel: &AtomicBool,
) -> Result<Mesh, Diagnostic> {
    poll(cancel)?;
    let cells = nx.saturating_mul(ny);
    if !(1..=1_000_000).contains(&cells) {
        return Err(Diagnostic::new(
            "pcb.mesh.limit",
            "mesh",
            "试片网格须有 1 至 100 万个矩形单元",
            "请复核网格行列数或增大目标边长",
        )
        .at("mesh"));
    }
    let dx = length_m / nx as f64;
    let dy = width_m / ny as f64;
    if ![dx, dy, thickness_m, dx * dy].into_iter().all(positive) {
        return Err(Diagnostic::new(
            "pcb.mesh.dimensions",
            "mesh",
            "铜条尺寸或单元面积非法",
            "请使用有限正值，以 m 为长度单位",
        )
        .at("mesh"));
    }
    let stride = nx + 1;
    let mut mesh = Mesh {
        nodes: Vec::with_capacity(stride * (ny + 1)),
        triangles: Vec::with_capacity(2 * cells),
        ..Mesh::default()
    };
    for row in 0..=ny {
        mesh.inlet.push(row * stride);
        mesh.outlet.push(row * stride + nx);
        for col in 0..=nx {
            if col % 4096 == 0 {
                poll(cancel)?;
            }
            mesh.nodes.push([col as f64 * dx, row as f64 * dy]);
            if col == nx || row == ny {
                continue;
            }
            let a = row * stride + col;
            let b = a + stride;
            for nodes in [[a, a + 1, b + 1], [a, b + 1, b]] {
                mesh.triangles.push(Triangle {
                    nodes,
                    layer: 0,
                    thickness_m,
                    sources: vec![0],
                });
            }
        }
    }
    Ok(mesh)
}

struct Groups(Vec<usize>);

impl Groups {
    fn new(n: usize) -> Self {
        Self((0..n).collect())
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }

    fn join(&mut self, a: usize, b: usize) {
        let a = self.find(a);
        let b = self.find(b);
        self.0[b] = a;
    }
}

struct Dofs {
    node: Vec<usize>,
    inlet: usize,
    outlet: usize,
}

impl Dofs {
    fn new(mesh: &Mesh, cancel: &AtomicBool) -> Result<Self, Diagnostic> {
        poll(cancel)?;
        let n = mesh.nodes.len();
        if let Some(i) = mesh
            .nodes
            .iter()
            .position(|p| !p[0].is_finite() || !p[1].is_finite())
        {
            return Err(failure("pcb.dc.invalid_mesh", "网格节点坐标必须为有限值")
                .at(format!("nodes[{i}]")));
        }
        let mut sets = Groups::new(n);
        for (k, group) in [&mesh.inlet, &mesh.outlet]
            .into_iter()
            .chain(&mesh.equipotential)
            .enumerate()
        {
            if k % 2048 == 0 {
                poll(cancel)?;
            }
            if group.is_empty() || group.iter().any(|&i| i >= n) {
                let name = match k {
                    0 => "inlet".into(),
                    1 => "outlet".into(),
                    _ => format!("equipotential[{}]", k - 2),
                };
                return Err(failure("pcb.dc.invalid_mesh", "等势区为空或节点越界").at(name));
            }
            for &i in &group[1..] {
                sets.join(group[0], i);
            }
        }
        let high = sets.find(mesh.inlet[0]);
        let low = sets.find(mesh.outlet[0]);
        if high == low {
            return Err(failure("pcb.dc.overlap", "两个激励端口在同一等势区内重叠").at("inlet"));
        }
        // 把高度连接的端口排到最后，出口直接消元。
        let mut count = 0;
        let mut indices = vec![usize::MAX; n];
        for (i, idx) in indices.iter_mut().enumerate() {
            if i % 4096 == 0 {
                poll(cancel)?;
            }
            if sets.find(i) == i && i != high && i != low {
                *idx = count;
                count += 1;
            }
        }
        indices[high] = count;
        indices[low] = count + 1;
        let node = (0..n).map(|i| indices[sets.find(i)]).collect();
        Ok(Self {
            node,
            inlet: count,
            outlet: count + 1,
        })
    }
}

/// 预览与实际求解共用等势约束和参考自由度消元规则。
pub fn unknown_count(mesh: &Mesh, cancel: &AtomicBool) -> Result<usize, Diagnostic> {
    Ok(Dofs::new(mesh, cancel)?.outlet)
}

struct Shape {
    gradient: [Point; 3],
    area: f64,
}

impl Shape {
    fn new(mesh: &Mesh, t: &Triangle, i: usize) -> Result<Self, Diagnostic> {
        let invalid = || {
            failure("pcb.dc.invalid_mesh", "三角形退化、节点越界或铜厚非法")
                .at(format!("triangles[{i}]"))
        };
        if !positive(t.thickness_m) || t.nodes.iter().any(|&j| j >= mesh.nodes.len()) {
            return Err(invalid());
        }
        let [a, b, c] = t.nodes.map(|j| mesh.nodes[j]);
        let (x1, y1, x2, y2) = (b[0] - a[0], b[1] - a[1], c[0] - a[0], c[1] - a[1]);
        let det = x1 * y2 - x2 * y1;
        let area = det.abs() * 0.5;
        if !positive(area) || area <= f64::EPSILON * (x1 * x1 + y1 * y1 + x2 * x2 + y2 * y2) {
            return Err(invalid());
        }
        // 面积取正，形函数梯度仍保留行列式符号，兼容两种顶点方向。
        let gradient = [
            [(y1 - y2) / det, (x2 - x1) / det],
            [y2 / det, -x2 / det],
            [-y1 / det, x1 / det],
        ];
        Ok(Self { gradient, area })
    }
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn barrel_resistance(b: &Barrel, rho: f64) -> f64 {
    rho * b.length_m / (std::f64::consts::PI * b.plating_m * (b.diameter_m + b.plating_m))
}

fn assemble(
    mesh: &Mesh,
    d: &Dofs,
    rho: f64,
    cancel: &AtomicBool,
) -> Result<sparse::System, Diagnostic> {
    let mut assembly = sparse::Assembly::new(d.outlet);
    let mut connected = Groups::new(d.outlet + 1);
    for (i, t) in mesh.triangles.iter().enumerate() {
        if i % 2048 == 0 {
            poll(cancel)?;
        }
        let s = Shape::new(mesh, t, i)?;
        let nodes = t.nodes.map(|j| d.node[j]);
        for (a, b) in [(0, 1), (1, 2), (2, 0)] {
            let g = -dot(s.gradient[a], s.gradient[b]) * s.area * t.thickness_m / rho;
            if !g.is_finite() {
                return Err(
                    failure("pcb.dc.invalid_mesh", "铜层电导溢出").at(format!("triangles[{i}]"))
                );
            }
            connected.join(nodes[a], nodes[b]);
            assembly.connect(nodes[a], nodes[b], g);
        }
    }
    for (i, b) in mesh.barrels.iter().enumerate() {
        if i % 2048 == 0 {
            poll(cancel)?;
        }
        let r = barrel_resistance(b, rho);
        if ![b.length_m, b.diameter_m, b.plating_m, r, r.recip()]
            .into_iter()
            .all(positive)
            || b.layers[0] >= b.layers[1]
            || b.nodes.iter().any(|&j| j >= d.node.len())
        {
            return Err(failure("pcb.dc.invalid_mesh", "孔筒尺寸、层序、电阻或节点非法").at(&b.id));
        }
        let [a, c] = b.nodes.map(|j| d.node[j]);
        connected.join(a, c);
        assembly.connect(a, c, r.recip());
    }
    // 即使孤岛右端项恰为零，也必须在迭代前指出参考缺失。
    let reference = connected.find(d.outlet);
    if let Some(i) = d.node.iter().position(|&j| connected.find(j) != reference) {
        return Err(failure(
            "pcb.dc.singular",
            "网格中存在与基准端口断开的自由度，系统欠约束",
        )
        .at(format!("nodes[{i}]")));
    }
    assembly.finish(cancel)
}

fn validate_balance(s: &mut Solution, current: f64) -> Result<(), Diagnostic> {
    let a = s.inlet_current_a;
    let b = s.outlet_current_a;
    s.current_error = (a - current)
        .abs()
        .max((b + current).abs())
        .max((a + b).abs())
        / current;
    if !a.is_finite() || !b.is_finite() || s.current_error > 1e-6 {
        return Err(failure(
            "pcb.dc.current_balance",
            format!(
                "端口反力电流为 {a:.9e} A、{b:.9e} A，相对误差 {:.6e}，要求不超过 1e-6",
                s.current_error
            ),
        )
        .at("ports"));
    }
    s.port_power_w = s.voltage_drop_v * a;
    s.copper_loss_w =
        s.layer_losses_w.values().sum::<f64>() + s.vias.iter().map(|v| v.loss_w).sum::<f64>();
    s.power_error = (s.port_power_w - s.copper_loss_w).abs() / s.port_power_w;
    if !positive(s.port_power_w)
        || !positive(s.copper_loss_w)
        || !positive(s.resistance_ohm)
        || s.power_error > 1e-4
    {
        return Err(failure(
            "pcb.dc.power_balance",
            format!(
                "端口功率 {:.9e} W、积分铜损 {:.9e} W，相对误差 {:.6e}，要求不超过 1e-4",
                s.port_power_w, s.copper_loss_w, s.power_error
            ),
        )
        .at("copperLossW"));
    }
    Ok(())
}

fn integrate(
    mesh: &Mesh,
    d: &Dofs,
    rho: f64,
    s: &mut Solution,
    cancel: &AtomicBool,
) -> Result<(), Diagnostic> {
    // 由局部场量按弱式重建原始节点反力，不回读注流右端项或已消元的矩阵行。
    let mut reactions = vec![0.0; d.outlet + 1];
    for (i, t) in mesh.triangles.iter().enumerate() {
        if i % 2048 == 0 {
            poll(cancel)?;
        }
        let shape = Shape::new(mesh, t, i)?;
        let [a, b, c] = t.nodes.map(|j| s.potential_v[j]);
        let j = [0, 1]
            .map(|k| -((b - a) * shape.gradient[1][k] + (c - a) * shape.gradient[2][k]) / rho);
        let q = t.thickness_m * rho * dot(j, j);
        if !q.is_finite() {
            return Err(failure("pcb.dc.invalid_mesh", "电流密度或面损耗非有限")
                .at(format!("triangles[{i}]")));
        }
        for (node, grad) in t.nodes.into_iter().zip(shape.gradient) {
            reactions[d.node[node]] -= dot(grad, j) * shape.area * t.thickness_m;
        }
        *s.layer_losses_w.entry(t.layer).or_default() += q * shape.area;
        s.fields.push(Field {
            current_density_apm2: j,
            loss_density_wpm2: q,
            area_m2: shape.area,
        });
    }
    for (i, b) in mesh.barrels.iter().enumerate() {
        if i % 2048 == 0 {
            poll(cancel)?;
        }
        let resistance_ohm = barrel_resistance(b, rho);
        let [a, c] = b.nodes;
        let current_a = (s.potential_v[a] - s.potential_v[c]) / resistance_ohm;
        let loss_w = current_a * current_a * resistance_ohm;
        if !loss_w.is_finite() {
            return Err(failure("pcb.dc.invalid_mesh", "孔筒电流或损耗非有限").at(&b.id));
        }
        reactions[d.node[a]] += current_a;
        reactions[d.node[c]] -= current_a;
        s.vias.push(ViaResult {
            id: b.id.clone(),
            layers: b.layers,
            resistance_ohm,
            current_a,
            loss_w,
        });
    }
    s.inlet_current_a = reactions[d.inlet];
    s.outlet_current_a = reactions[d.outlet];
    Ok(())
}

/// 求解一个已排除未激励孤岛的物理域。端口接触面积由网格生成器校验。
/// 电流必须为正，反向试验通过交换端口完成。相对残差要求不能宽于 1e-8。
pub fn solve(
    mesh: &Mesh,
    resistivity_ohm_m: f64,
    current_a: f64,
    tolerance: f64,
    max_iterations: usize,
    cancel: &AtomicBool,
) -> Result<Solution, Diagnostic> {
    poll(cancel)?;
    for (name, valid) in [
        (
            "resistivityOhmM",
            positive(resistivity_ohm_m) && positive(resistivity_ohm_m.recip()),
        ),
        ("currentA", positive(current_a)),
        ("tolerance", positive(tolerance) && tolerance <= 1e-8),
        ("maxIterations", max_iterations > 0),
    ] {
        if !valid {
            return Err(Diagnostic::new(
                "pcb.dc.invalid_input",
                "dc",
                "直流求解参数超出允许范围",
                "电阻率、电流、迭代上限与容差须为有限正值，容差不得超过 1e-8",
            )
            .at(name));
        }
    }
    let dofs = Dofs::new(mesh, cancel)?;
    let system = assemble(mesh, &dofs, resistivity_ohm_m, cancel)?;
    let (mut x, iterations, residual) =
        system.solve(current_a, tolerance, max_iterations, cancel)?;
    drop(system);
    x.push(0.0);
    let mut s = Solution {
        voltage_drop_v: x[dofs.inlet],
        resistance_ohm: x[dofs.inlet] / current_a,
        copper_loss_w: 0.0,
        layer_losses_w: BTreeMap::new(),
        inlet_current_a: 0.0,
        outlet_current_a: 0.0,
        potential_v: dofs.node.iter().map(|&i| x[i]).collect(),
        fields: Vec::with_capacity(mesh.triangles.len()),
        vias: Vec::with_capacity(mesh.barrels.len()),
        residual,
        current_error: 0.0,
        power_error: 0.0,
        port_power_w: 0.0,
        iterations,
        unknowns: dofs.outlet,
    };
    integrate(mesh, &dofs, resistivity_ohm_m, &mut s, cancel)?;
    poll(cancel)?;
    validate_balance(&mut s, current_a)?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_omitted_barrel_loss_and_bad_reactions() {
        let mesh = Mesh {
            nodes: vec![[0.0, 0.0]; 2],
            inlet: vec![0],
            outlet: vec![1],
            barrels: vec![Barrel {
                id: "V1".into(),
                nodes: [0, 1],
                layers: [0, 1],
                length_m: 0.0016,
                diameter_m: 0.0003,
                plating_m: 0.00002,
            }],
            ..Mesh::default()
        };
        let mut s = solve(&mesh, 1.72e-8, 10.0, 1e-10, 100, &AtomicBool::new(false)).unwrap();
        s.vias.clear();
        assert_eq!(
            validate_balance(&mut s, 10.0).unwrap_err().code,
            "pcb.dc.power_balance"
        );
        s.outlet_current_a = -9.5;
        assert_eq!(
            validate_balance(&mut s, 10.0).unwrap_err().code,
            "pcb.dc.current_balance"
        );
    }
}
