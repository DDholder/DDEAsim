use crate::{
    geometry::{PathGeometry, Region, Shape, drill},
    overlay::{Rule, cut},
    *,
};
use geo::{Area, BoundingRect, Distance, Euclidean, Intersects, LineString, Point as XY};
use spade::{
    AngleLimit, ConstrainedDelaunayTriangulation as Cdt, Point2, RefinementParameters,
    Triangulation,
};
use std::{
    collections::{BTreeMap, HashSet},
    sync::atomic::AtomicBool,
};

fn error(code: &str, msg: &str) -> Diagnostic {
    Diagnostic::new(code, "mesh", msg, "请复核图层、端口、几何间隙和网格尺寸")
}
fn limit() -> Diagnostic {
    error("pcb.mesh.limit", "网格超出单档资源上限，请增大目标边长").at("mesh.maxTriangles")
}
fn distance(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

impl Prepared {
    pub fn mesh(&self, path: usize, level: usize, cancel: &AtomicBool) -> Result<Mesh, Diagnostic> {
        let Some(g) = self.geometry.get(path) else {
            return Err(invalid("paths", "激励路径不存在"));
        };
        self.mesh_contacts(
            path,
            level,
            g.ports.each_ref().map(std::slice::from_ref),
            cancel,
        )
    }

    /// 联合提取保留原始焊盘身份，只在明确声明的接触组内约束等势。
    pub(crate) fn mesh_contacts(
        &self,
        path: usize,
        level: usize,
        groups: [&[usize]; 2],
        cancel: &AtomicBool,
    ) -> Result<Mesh, Diagnostic> {
        poll(cancel)?;
        let settings = &self.study.mesh;
        let Some(geom) = self.geometry.get(path) else {
            return Err(invalid("paths", "激励路径不存在"));
        };
        if level >= settings.levels {
            return Err(invalid("mesh.levels", "网格档位不存在"));
        }
        let edge = settings.edge_m / (1 << level) as f64;
        let budget = settings.max_triangles;
        let board = &self.board;
        let thickness = |layer: usize| {
            let l = &board.layers[layer];
            self.study
                .material
                .thickness_m
                .get(&l.name)
                .copied()
                .or(l.thickness_m)
                .unwrap()
        };
        if board.version == "PCB-T01" {
            let [l, w] = board.copper[0].polygon[2];
            let nx = (l / edge).ceil() as usize;
            let ny = (w / edge).ceil() as usize;
            if nx.saturating_mul(ny) > budget / 2 {
                return Err(limit());
            }
            let mut mesh = dc::rectangular_mesh(l, w, thickness(0), nx, ny, cancel)?;
            if geom.reversed {
                std::mem::swap(&mut mesh.inlet, &mut mesh.outlet);
            }
            return Ok(mesh);
        }
        let mut mesh = Mesh::default();
        let mut contacts: [Vec<usize>; 2] = [vec![], vec![]];
        let mut vias: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
        let index = Coverage::new(geom);
        for r in &geom.regions {
            poll(cancel)?;
            let mut sheets = geo::MultiPolygon::new(vec![r.copper.clone()]);
            let start = mesh.nodes.len();
            let mesher = Mesher {
                geometry: geom,
                index: &index,
                region: r,
                thickness_m: thickness(r.layer),
                edge,
                budget,
                cancel,
            };
            let strip = board.version == "PCB-V07";
            // 接触实铜面单独剖分并约束为等势，外圈相接节点同样消元。
            // 这样孔洞面积不会注流，接触区内部也不会生成虚构的电场。
            let mut boundaries: [Vec<LineString<f64>>; 2] = [vec![], vec![]];
            if !strip {
                for (k, group) in groups.iter().enumerate() {
                    let mut selected = group.iter().copied().filter(|p| r.sources.contains(p));
                    let Some(p) = selected.next() else {
                        continue;
                    };
                    // 同号多焊盘可能有正面积重合。先取并集，以免在重叠区重复剖分。
                    let pads = if group.len() == 1 {
                        geo::MultiPolygon::new(vec![geom.sources[p].shape.clone()])
                    } else {
                        overlay::merge(
                            std::iter::once(p)
                                .chain(selected)
                                .map(|idx| &geom.sources[idx].shape),
                        )
                    };
                    for shape in &pads.0 {
                        let pad = &contact_boundary(shape, &sheets);
                        let face = cut(&sheets, pad, Rule::Intersect);
                        if face.unsigned_area() <= 1e-18 {
                            return Err(error("pcb.contact.empty", "端口接触面为空")
                                .at(&board.copper[p].id));
                        }
                        sheets = cut(&sheets, pad, Rule::Difference);
                        let from = mesh.nodes.len();
                        for part in &face.0 {
                            mesher.append(part, &mut mesh)?;
                        }
                        contacts[k].extend(from..mesh.nodes.len());
                        boundaries[k].push(shape.exterior().clone());
                        boundaries[k].extend_from_slice(shape.interiors());
                    }
                }
            }
            let from = mesh.nodes.len();
            for part in &sheets.0 {
                mesher.append(part, &mut mesh)?;
            }
            let end = mesh.nodes.len();
            if strip {
                let bounds = r.copper.bounding_rect().unwrap();
                for (k, x) in [bounds.min().x, bounds.max().x].into_iter().enumerate() {
                    contacts[k]
                        .extend((from..end).filter(|&i| (mesh.nodes[i][0] - x).abs() < 1e-12));
                }
            } else {
                for (k, rings) in boundaries.iter().enumerate() {
                    for ring in rings {
                        contacts[k].extend(boundary_nodes(&mesh, from..end, ring));
                    }
                }
            }
            for &h in &r.holes {
                let hole = &board.holes[h];
                let nodes = boundary_nodes(&mesh, start..end, drill(hole).exterior());
                if nodes.len() < 3 {
                    return Err(error("pcb.via.contact", "孔壁接触周界缺失").at(&hole.id));
                }
                vias.entry(h).or_default().push((r.layer, nodes[0]));
                mesh.equipotential.push(nodes);
            }
        }
        if geom.reversed {
            contacts.swap(0, 1);
        }
        [mesh.inlet, mesh.outlet] = contacts;
        if mesh.inlet.len() < 2 || mesh.outlet.len() < 2 {
            return Err(error("pcb.contact.point", "端口不能退化为点注流"));
        }
        for (h, ends) in vias {
            self.add_barrels(h, &ends, &mut mesh)?;
        }
        Ok(mesh)
    }

    fn add_barrels(
        &self,
        index: usize,
        ends: &[(usize, usize)],
        mesh: &mut Mesh,
    ) -> Result<(), Diagnostic> {
        let m = &self.study.material;
        let hole = &self.board.holes[index];
        let z = |layer: usize| {
            let l = &self.board.layers[layer];
            m.z_m
                .get(&l.name)
                .copied()
                .or(l.z_m)
                .ok_or_else(|| invalid(&l.name, "须提供接入层的铜中心面高度"))
        };
        for pair in ends.windows(2) {
            let [(a, i), (b, j)] = [pair[0], pair[1]];
            let plating = m
                .via_plating_m
                .get(&hole.id)
                .copied()
                .or(m.plating_m)
                .ok_or_else(|| invalid("material.platingM", "缺少单侧孔铜厚度").at(&hole.id))?;
            if m.diameter_kind.as_deref() != Some("finished") {
                return Err(
                    invalid("material.diameterKind", "须确认孔径为成品内径后才能求解").at(&hole.id),
                );
            }
            let length_m = z(b)? - z(a)?;
            if !(length_m > 0. && length_m.is_finite()) {
                return Err(invalid("material.zM", "铜层中心高度须从顶层向底层严格递增"));
            }
            mesh.barrels.push(Barrel {
                id: hole.id.clone(),
                nodes: [i, j],
                layers: [a, b],
                length_m,
                diameter_m: hole.diameter_m,
                plating_m: plating,
            });
        }
        Ok(())
    }
}

// 仅在同一已连通铜面内匹配布尔裁剪生成的边界节点，容差小于 KiCad 的 1 nm 坐标格。
fn boundary_nodes(
    mesh: &Mesh,
    range: std::ops::Range<usize>,
    boundary: &LineString<f64>,
) -> Vec<usize> {
    const EPS: f64 = 0.75e-9;
    let bounds = boundary.bounding_rect().unwrap();
    range
        .filter(|&i| {
            let [x, y] = mesh.nodes[i];
            x >= bounds.min().x - EPS
                && x <= bounds.max().x + EPS
                && y >= bounds.min().y - EPS
                && y <= bounds.max().y + EPS
                && Euclidean.distance(&XY::new(x, y), boundary) <= EPS
        })
        .collect()
}

// 大型铺铜可能包含数万个拐点。按纵坐标分桶后，只检查与该扫描带相交的边。
struct Coverage(Vec<Option<Bands>>);
struct Bands {
    y0: f64,
    step: f64,
    rows: Vec<Vec<geo::Line<f64>>>,
}
impl Coverage {
    fn new(g: &PathGeometry) -> Self {
        Self(
            g.sources
                .iter()
                .map(|s| {
                    let ring = s.shape.exterior();
                    if ring.0.len() < 100 {
                        return None;
                    }
                    let y0 = s.bounds.min().y;
                    let step = (s.bounds.height() / 256.).max(1e-9);
                    let mut rows = vec![vec![]; 257];
                    for line in ring.lines() {
                        let [a, b] = [line.start.y, line.end.y]
                            .map(|y| (((y - y0) / step) as usize).min(256));
                        for row in &mut rows[a.min(b)..=a.max(b)] {
                            row.push(line);
                        }
                    }
                    Some(Bands { y0, step, rows })
                })
                .collect(),
        )
    }
    fn inside(&self, s: &geometry::Source, p: XY) -> bool {
        if !s.bounds.intersects(&p) {
            return false;
        }
        if let Some(b) = &self.0[s.index] {
            let row = (((p.y() - b.y0) / b.step) as usize).min(256);
            b.rows[row]
                .iter()
                .filter(|l| {
                    let (a, c) = (l.start, l.end);
                    (a.y > p.y()) != (c.y > p.y())
                        && p.x() < a.x + (p.y() - a.y) * (c.x - a.x) / (c.y - a.y)
                })
                .count()
                % 2
                == 1
        } else {
            s.shape.intersects(&p)
        }
    }
}

struct Mesher<'a> {
    geometry: &'a PathGeometry,
    index: &'a Coverage,
    region: &'a Region,
    thickness_m: f64,
    edge: f64,
    budget: usize,
    cancel: &'a AtomicBool,
}
impl Mesher<'_> {
    fn append(&self, shape: &Shape, mesh: &mut Mesh) -> Result<(), Diagnostic> {
        poll(self.cancel)?;
        let allowed = self.budget - mesh.triangles.len();
        let area = shape.unsigned_area();
        let max_area = 0.5 * self.edge * self.edge;
        if area / max_area > allowed as f64 {
            return Err(limit());
        }
        let mut vertices = vec![];
        let mut edges = vec![];
        for ring in std::iter::once(shape.exterior()).chain(shape.interiors()) {
            let start = vertices.len();
            for line in ring.lines() {
                let a = line.start;
                let n = (line.dx().hypot(line.dy()) / self.edge).ceil().max(1.) as usize;
                if n.saturating_add(vertices.len()) > allowed.saturating_add(2) {
                    return Err(limit());
                }
                for i in 0..n {
                    let u = i as f64 / n as f64;
                    vertices.push(Point2::new(a.x + u * line.dx(), a.y + u * line.dy()));
                }
            }
            if vertices.len() < start + 3 {
                return Err(error("pcb.mesh.boundary", "边界退化"));
            }
            for i in start..vertices.len() {
                edges.push([
                    i,
                    if i + 1 == vertices.len() {
                        start
                    } else {
                        i + 1
                    },
                ]);
            }
        }
        let mut conflict = false;
        let mut cdt = Cdt::<Point2<f64>>::try_bulk_load_cdt(vertices, edges, |_| conflict = true)
            .map_err(|_| error("pcb.mesh.invalid", "无法构建约束三角剖分"))?;
        if conflict {
            return Err(error("pcb.mesh.crossing", "三角剖分约束边相交"));
        }
        poll(self.cancel)?;
        let result = cdt.refine(
            RefinementParameters::new()
                .exclude_outer_faces(true)
                .with_angle_limit(AngleLimit::from_deg(22.))
                .with_max_allowed_area(max_area)
                .with_max_additional_vertices(allowed),
        );
        poll(self.cancel)?;
        if !result.refinement_complete {
            return Err(limit());
        }
        let outside: HashSet<_> = result.excluded_faces.into_iter().collect();
        let mut ids = vec![usize::MAX; cdt.num_vertices()];
        let mut sum = 0.;
        for (i, face) in cdt.inner_faces().enumerate() {
            if i % 1024 == 0 {
                poll(self.cancel)?;
            }
            if outside.contains(&face.fix()) {
                continue;
            }
            if mesh.triangles.len() >= self.budget {
                return Err(limit());
            }
            let nodes = face.vertices().map(|v| {
                let id = &mut ids[v.index()];
                if *id == usize::MAX {
                    *id = mesh.nodes.len();
                    let p = v.position();
                    mesh.nodes.push([p.x, p.y]);
                }
                *id
            });
            let [a, b, c] = nodes.map(|n| mesh.nodes[n]);
            let twice = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if !(twice > 0. && twice.is_finite()) {
                return Err(error("pcb.mesh.degenerate", "三角形面积无效"));
            }
            sum += twice / 2.;
            let center = XY::new((a[0] + b[0] + c[0]) / 3., (a[1] + b[1] + c[1]) / 3.);
            let mut sources: Vec<_> = self
                .region
                .sources
                .iter()
                .copied()
                .filter(|&idx| self.index.inside(&self.geometry.sources[idx], center))
                .collect();
            if sources.is_empty() {
                let triangle = geo::Triangle::new(a.into(), b.into(), c.into());
                sources.extend(
                    self.region
                        .sources
                        .iter()
                        .copied()
                        .filter(|&idx| self.geometry.sources[idx].shape.intersects(&triangle)),
                );
            }
            if sources.is_empty() {
                return Err(error("pcb.mesh.mapping", "单元丢失源铜面映射")
                    .at(format!("{a:?} {b:?} {c:?} 面积 {area}")));
            }
            mesh.triangles.push(Triangle {
                nodes,
                layer: self.region.layer,
                thickness_m: self.thickness_m,
                sources,
            });
        }
        if sum <= 0. || (sum - area).abs() > 1e-8 * area + 1e-20 {
            return Err(error("pcb.mesh.area", "三角剖分与扣孔后的面积不一致"));
        }
        Ok(())
    }
}

pub(crate) fn edge_lengths([a, b, c]: [Point; 3]) -> [f64; 3] {
    [distance(a, b), distance(b, c), distance(c, a)]
}

// 联集时交点按 1 nm 取整。再次分割端口时沿用这些共用顶点，避免沿圆焊盘
// 产生宽度不足一个坐标格的伪铜条。只处理当前已连通面的端口边界。
fn contact_boundary(pad: &Shape, sheets: &geo::MultiPolygon<f64>) -> Shape {
    const EPS: f64 = 0.75e-9;
    let bounds = pad.bounding_rect().unwrap();
    let mut edges: Vec<_> = pad
        .exterior()
        .lines()
        .map(|l| (l, vec![(0., l.start)]))
        .collect();
    for p in sheets
        .0
        .iter()
        .flat_map(|s| std::iter::once(s.exterior()).chain(s.interiors()))
        .flat_map(|r| r.0.iter())
    {
        if p.x < bounds.min().x - EPS
            || p.x > bounds.max().x + EPS
            || p.y < bounds.min().y - EPS
            || p.y > bounds.max().y + EPS
        {
            continue;
        }
        for (line, points) in &mut edges {
            if *p == line.start || *p == line.end {
                continue;
            }
            if Euclidean.distance(&XY::from(*p), line as &geo::Line<f64>) <= EPS {
                let t = (p.x - line.start.x) * line.dx() + (p.y - line.start.y) * line.dy();
                if t > 0. && t < line.dx().powi(2) + line.dy().powi(2) {
                    points.push((t, *p));
                }
            }
        }
    }
    let ring = edges
        .into_iter()
        .flat_map(|(_, mut points)| {
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
            points.dedup();
            points.into_iter().map(|(_, p)| p)
        })
        .collect::<LineString<f64>>();
    Shape::new(ring, pad.interiors().to_vec())
}
