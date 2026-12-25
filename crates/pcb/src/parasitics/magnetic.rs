use super::ports::Selection;
use super::*;
use geo::BoundingRect;

pub(super) struct Grid {
    pub origin: [f64; 2],
    pub nx: usize,
    pub ny: usize,
    pub h: f64,
    pub extent_m: f64,
    pub estimated_bytes: usize,
}

impl Grid {
    pub fn len(&self) -> usize {
        self.nx * self.ny
    }
    pub fn new(paths: &[Selection], edge: f64) -> Result<Self> {
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];
        let mut layers = 0;
        for sel in paths {
            let mut used = std::collections::BTreeSet::new();
            for r in &sel.prepared.geometry[0].regions {
                used.insert(r.layer);
                let b = r
                    .copper
                    .bounding_rect()
                    .ok_or_else(|| problem("copper", "空导体无法投影"))?;
                lo[0] = lo[0].min(b.min().x);
                lo[1] = lo[1].min(b.min().y);
                hi[0] = hi[0].max(b.max().x);
                hi[1] = hi[1].max(b.max().y);
            }
            layers += used.len();
        }
        Self::bounds(lo, hi, layers, edge * 0.25)
    }
    fn bounds(lo: [f64; 2], hi: [f64; 2], layers: usize, h: f64) -> Result<Self> {
        let dims = [hi[0] - lo[0], hi[1] - lo[1]];
        let extent_m = dims[0].hypot(dims[1]);
        let overflow = || {
            problem(
                "mesh.edgeM",
                "电磁卷积网格超出内存预算，请调大边长或缩小提取域",
            )
        };
        if h <= 0. || dims.iter().any(|d| !(d / h <= 4094. && *d > 0.)) {
            return Err(overflow());
        }
        let [nx, ny] = dims.map(|d| {
            let mut n = 2 * ((d / h).ceil() as usize + 1);
            loop {
                let mut k = n;
                for prime in [2, 3, 5, 7] {
                    while k.is_multiple_of(prime) {
                        k /= prime;
                    }
                }
                if k == 1 {
                    break n;
                }
                n += 2;
            }
        });
        let estimated_bytes = nx.saturating_mul(ny).saturating_mul(16 * (layers + 3));
        if estimated_bytes > 768 * 1024 * 1024 {
            return Err(overflow());
        }
        Ok(Grid {
            origin: lo,
            nx,
            ny,
            h,
            extent_m,
            estimated_bytes,
        })
    }
}

use super::ports::Stack;
use crate::{Analysis, Mesh};
use std::collections::BTreeMap;

struct Wire {
    center: [f64; 2],
    radius: f64,
    start: f64,
    end: f64,
    ampere: f64,
}

pub(super) struct Basis {
    // 正交方向打包为 Jx + j Jy，内积取共轭乘积实部。
    fields: BTreeMap<usize, Vec<Complex>>,
    wires: Vec<Wire>,
}

fn clip(poly: &[[f64; 2]], axis: usize, edge: f64, sense: f64, out: &mut [[f64; 2]; 8]) -> usize {
    let mut n = 0;
    let Some(&mut_prev) = poly.last() else {
        return n;
    };
    let mut prev = mut_prev;
    for &p in poly {
        let a = (prev[axis] - edge) * sense;
        let b = (p[axis] - edge) * sense;
        if (a > 0. && b < 0.) || (a < 0. && b > 0.) {
            out[n][axis] = edge;
            out[n][1 - axis] = prev[1 - axis] + a / (a - b) * (p[1 - axis] - prev[1 - axis]);
            n += 1;
        }
        if b >= 0. {
            out[n] = p;
            n += 1;
        }
        prev = p;
    }
    n
}

fn overlap(triangle: [[f64; 2]; 3], x: usize, y: usize) -> f64 {
    let mut a = [[0.; 2]; 8];
    let mut b = a;
    let n = clip(&triangle, 0, x as f64, 1., &mut a);
    let n = clip(&a[..n], 0, (x + 1) as f64, -1., &mut b);
    let n = clip(&b[..n], 1, y as f64, 1., &mut a);
    let n = clip(&a[..n], 1, (y + 1) as f64, -1., &mut b);
    let mut sum = 0.;
    for i in 2..n {
        sum += (b[i - 1][0] - b[0][0]) * (b[i][1] - b[0][1])
            - (b[i][0] - b[0][0]) * (b[i - 1][1] - b[0][1]);
    }
    0.5 * sum.abs()
}

impl Grid {
    // 两次一维 FFT，中间转置一次。各层与卷积核保持相同的转置域顺序。
    fn transform(&self, data: &mut [Complex], cancel: &AtomicBool) -> Result<()> {
        let mut planner = rustfft::FftPlanner::<f64>::new();
        let row = planner.plan_fft_forward(self.nx);
        let col = planner.plan_fft_forward(self.ny);
        let mut temp = vec![Complex::default(); self.len()];
        let mut scratch = vec![
            Complex::default();
            row.get_inplace_scratch_len()
                .max(col.get_inplace_scratch_len())
        ];
        for (i, line) in data.chunks_exact_mut(self.nx).enumerate() {
            poll(cancel)?;
            row.process_with_scratch(line, &mut scratch);
            for (j, z) in line.iter().enumerate() {
                temp[j * self.ny + i] = *z;
            }
        }
        for (row, col_data) in data
            .chunks_exact_mut(self.ny)
            .zip(temp.chunks_exact_mut(self.ny))
        {
            poll(cancel)?;
            col.process_with_scratch(col_data, &mut scratch);
            row.copy_from_slice(col_data);
        }
        Ok(())
    }

    pub fn project(
        &self,
        board: &Board,
        stack: &Stack,
        mesh: &Mesh,
        field: &Analysis,
        cancel: &AtomicBool,
    ) -> Result<Basis> {
        let mut fields: BTreeMap<usize, Vec<Complex>> = BTreeMap::new();
        for (i, (t, f)) in mesh
            .triangles
            .iter()
            .zip(&field.solution.fields)
            .enumerate()
        {
            if i % 512 == 0 {
                poll(cancel)?;
            }
            let sheet = fields
                .entry(t.layer)
                .or_insert_with(|| vec![Complex::default(); self.len()]);
            let xy = t.nodes.map(|j| {
                [
                    (mesh.nodes[j][0] - self.origin[0]) / self.h,
                    (mesh.nodes[j][1] - self.origin[1]) / self.h,
                ]
            });
            let [xs, ys] = [0, 1].map(|axis| {
                let min = xy
                    .iter()
                    .map(|p| p[axis])
                    .fold(f64::INFINITY, f64::min)
                    .floor() as usize;
                let max = xy.iter().map(|p| p[axis]).fold(0., f64::max).floor() as usize;
                min..=max
            });
            if *xs.end() >= self.nx / 2 || *ys.end() >= self.ny / 2 {
                return Err(problem("grid", "电流基函数超出投影网格"));
            }
            let j =
                Complex::new(f.current_density_apm2[0], f.current_density_apm2[1]) * t.thickness_m;
            if xs.start() == xs.end() && ys.start() == ys.end() {
                sheet[ys.start() * self.nx + xs.start()] += j * f.area_m2;
            } else {
                let mut area = 0.;
                for y in ys {
                    for x in xs.clone() {
                        let part = overlap(xy, x, y) * self.h * self.h;
                        sheet[y * self.nx + x] += j * part;
                        area += part;
                    }
                }
                if (area - f.area_m2).abs() > f.area_m2 * 1e-6 + 1e-19 {
                    return Err(problem("grid", "投影前后三角形面积不一致"));
                }
            }
        }
        for field in fields.values_mut() {
            self.transform(field, cancel)?;
        }
        let mut wires = vec![];
        for (b, v) in mesh.barrels.iter().zip(&field.solution.vias) {
            let hole = board
                .holes
                .iter()
                .find(|x| x.id == b.id)
                .ok_or_else(|| problem(&b.id, "孔筒与原对象不一致"))?;
            wires.push(Wire {
                center: hole.center,
                radius: 0.5 * (b.diameter_m + b.plating_m),
                start: stack.z[b.layers[0]],
                end: stack.z[b.layers[1]],
                ampere: v.current_a,
            });
        }
        Ok(Basis { fields, wires })
    }

    pub fn inductance(
        &self,
        stack: &Stack,
        paths: &[Basis],
        cancel: &AtomicBool,
    ) -> Result<Matrix> {
        let n = paths.len();
        let mut l = vec![vec![0.; n]; n];
        let mut kernel = vec![Complex::default(); self.len()];
        for a in 0..stack.z.len() {
            if !paths.iter().any(|p| p.fields.contains_key(&a)) {
                continue;
            }
            for b in 0..=a {
                if !paths.iter().any(|p| p.fields.contains_key(&b)) {
                    continue;
                }
                poll(cancel)?;
                let dz = (stack.z[a] - stack.z[b]) / self.h;
                let ta = stack.thickness[a] / self.h;
                let tb = stack.thickness[b] / self.h;
                for y in 0..self.ny {
                    if y % 32 == 0 {
                        poll(cancel)?;
                    }
                    for x in 0..self.nx {
                        let dx = x.min(self.nx - x) as f64;
                        let dy = y.min(self.ny - y) as f64;
                        kernel[y * self.nx + x] =
                            Complex::new(green(dx, dy, dz, ta, tb) * 1e-7 / self.h, 0.);
                    }
                }
                self.transform(&mut kernel, cancel)?;
                for (i, p) in paths.iter().enumerate() {
                    let Some(u) = p.fields.get(&a) else {
                        continue;
                    };
                    for (j, q) in paths.iter().enumerate() {
                        let Some(v) = q.fields.get(&b) else {
                            continue;
                        };
                        if a == b && j > i {
                            continue;
                        }
                        poll(cancel)?;
                        let dot = kernel
                            .iter()
                            .zip(u)
                            .zip(v)
                            .map(|((g, x), y)| g.re * (x.re * y.re + x.im * y.im))
                            .sum::<f64>()
                            / self.len() as f64;
                        l[i.max(j)][i.min(j)] += if a != b && i == j { 2. * dot } else { dot };
                    }
                }
            }
        }
        for i in 0..n {
            for j in 0..=i {
                // 垂直孔段与面内基函数正交，只有孔段相互之间产生非零点积。
                for u in &paths[i].wires {
                    poll(cancel)?;
                    for v in &paths[j].wires {
                        let d = (u.center[0] - v.center[0]).hypot(u.center[1] - v.center[1]);
                        let r = d.max((u.radius * v.radius).sqrt());
                        let primitive = |z: f64| z * (z / r).asinh() - z.hypot(r);
                        let integral = primitive(u.end - v.start)
                            - primitive(u.start - v.start)
                            - primitive(u.end - v.end)
                            + primitive(u.start - v.end);
                        l[i][j] += 1e-7 * u.ampere * v.ampere * integral;
                    }
                }
                l[j][i] = l[i][j];
            }
        }
        Ok(l)
    }
}

// 单元的双体积分转为位移概率密度 (1−|x|)(1−|y|)。近场按象限沿对角线分片，
// 令 x=u, y=uv 消去重合单元的可积奇性。远场保留二阶距矩修正。
// G 以网格间距为长度单位，铜厚方向各用三点 Gauss 积分。
fn green(dx: f64, dy: f64, dz: f64, ta: f64, tb: f64) -> f64 {
    let rr = dx * dx + dy * dy + dz * dz;
    if rr > 25. && rr > 16. * (ta + tb).powi(2) {
        let correction =
            (rr - 3. * dz * dz) * (1. / 6. - (ta * ta + tb * tb) / 12.) / (2. * rr * rr);
        return (1. + correction) / rr.sqrt();
    }
    const G: [(f64, f64); 6] = [
        (0.033765242898424, 0.085662246189585),
        (0.169395306766868, 0.180380786524069),
        (0.380690406958402, 0.233956967286346),
        (0.619309593041598, 0.233956967286346),
        (0.830604693233132, 0.180380786524069),
        (0.966234757101576, 0.085662246189585),
    ];
    const Z: [(f64, f64); 3] = [
        (-0.3872983346207417, 5. / 18.),
        (0., 4. / 9.),
        (0.3872983346207417, 5. / 18.),
    ];
    let mut sum = 0.;
    for (x, wx) in G {
        for (v, wv) in G {
            let y = x * v;
            let weight = (1. - x) * (1. - y) * wx * wv * x;
            for [a, b] in [[x, y], [y, x]] {
                for sx in [-a, a] {
                    for sy in [-b, b] {
                        let r2 = (dx + sx).powi(2) + (dy + sy).powi(2);
                        for (u, wu) in Z {
                            for (w, ww) in Z {
                                sum +=
                                    weight * wu * ww / (r2 + (dz + ta * u - tb * w).powi(2)).sqrt();
                            }
                        }
                    }
                }
            }
        }
    }
    sum
}

/// 解析试件的独立直段，轴线端点与截面均采用 m。相接的线段通过外部节点约束
/// 电流连续，并不将转角处几何重叠的矩形自动并成同一片铜。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RectangularBar {
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    pub width_m: f64,
    pub thickness_m: f64,
    pub center_z_m: f64,
}

impl RectangularBar {
    fn bounds(&self) -> Result<([f64; 2], [f64; 2])> {
        let a = self.start_m;
        let b = self.end_m;
        if !(a
            .into_iter()
            .chain(b)
            .chain([self.center_z_m])
            .all(|x| x.is_finite() && x.abs() <= 1.)
            && self.width_m > 0.
            && self.width_m <= 0.1
            && crate::valid_thickness(self.thickness_m))
            || (a[0] == b[0]) == (a[1] == b[1])
        {
            return Err(problem("bar", "均流试片限于长度和截面有效的正交直段"));
        }
        let d = [0, 1].map(|i| if a[i] == b[i] { self.width_m / 2. } else { 0. });
        Ok((
            [0, 1].map(|i| a[i].min(b[i]) - d[i]),
            [0, 1].map(|i| a[i].max(b[i]) + d[i]),
        ))
    }
}

/// 单丝均匀电流模型，与 FastHenry 每段 nhinc=1、nwinc=1 进行同等假设下的对照。
pub fn uniform_bars(
    bars: &[RectangularBar],
    rho: f64,
    cell_m: f64,
    max_hz: f64,
    cancel: &AtomicBool,
) -> Result<Network> {
    poll(cancel)?;
    if !((1..=16).contains(&bars.len())
        && rho > 0.
        && rho.is_finite()
        && max_hz > 0.
        && max_hz.is_finite())
    {
        return Err(problem("bars", "须提供 1～16 根直段及有效的材料和频带"));
    }
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    let mut stack = Stack {
        z: vec![],
        thickness: vec![],
    };
    let mut layers = vec![];
    for b in bars {
        let (min, max) = b.bounds()?;
        for i in 0..2 {
            lo[i] = lo[i].min(min[i]);
            hi[i] = hi[i].max(max[i]);
        }
        let index = stack
            .z
            .iter()
            .zip(&stack.thickness)
            .position(|(z, t)| *z == b.center_z_m && *t == b.thickness_m)
            .unwrap_or_else(|| {
                stack.z.push(b.center_z_m);
                stack.thickness.push(b.thickness_m);
                stack.z.len() - 1
            });
        layers.push(index);
    }
    let grid = Grid::bounds(lo, hi, bars.len(), cell_m)?;
    if grid.extent_m * max_hz > 29979245.8 {
        return Err(problem("frequencyHz", "直段超出准静态适用范围"));
    }
    let mut r = vec![vec![0.; bars.len()]; bars.len()];
    let mut bases = vec![];
    for (i, b) in bars.iter().enumerate() {
        let (min, max) = b.bounds()?;
        let vector = Complex::new(b.end_m[0] - b.start_m[0], b.end_m[1] - b.start_m[1]);
        r[i][i] = rho * vector.norm() / (b.width_m * b.thickness_m);
        let direction = vector / (vector.norm() * b.width_m);
        let mut field = vec![Complex::default(); grid.len()];
        let overlap = |axis: usize, k: usize| {
            let x = lo[axis] + cell_m * k as f64;
            ((x + cell_m).min(max[axis]) - x.max(min[axis])).max(0.)
        };
        for y in 0..grid.ny / 2 {
            poll(cancel)?;
            let h = overlap(1, y);
            if h == 0. {
                continue;
            }
            for x in 0..grid.nx / 2 {
                field[y * grid.nx + x] = direction * (h * overlap(0, x));
            }
        }
        grid.transform(&mut field, cancel)?;
        bases.push(Basis {
            fields: BTreeMap::from([(layers[i], field)]),
            wires: vec![],
        });
    }
    let model = Network {
        port_names: (1..=bars.len()).map(|i| format!("直段 {i}")).collect(),
        frequency_hz: [0., max_hz],
        resistance_ohm: r,
        inductance_h: grid.inductance(&stack, &bases, cancel)?,
        capacitance_f: vec![vec![0.; bars.len()]; bars.len()],
        skin: vec![],
        loss_tangent: 0.,
    };
    model.validate()?;
    Ok(model)
}
