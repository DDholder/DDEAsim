//! 分层有限体积模型。内层面内热导按铜与树脂体积分数并联，
//! 厚度方向各介质串联，镀铜孔壁与相同位置的介质只计其一。
use super::raster::Grid;
use super::*;
use crate::{
    geometry::{drill, shape},
    overlay::{Rule, cut, merge},
};
use geo::{MultiPolygon, Polygon};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Plane {
    pub z: f64,
    pub thickness: f64,
    pub copper: MultiPolygon,
    pub pads: MultiPolygon,
}

pub(super) struct Hole {
    pub id: String,
    pub area: f64,
    pub wall: MultiPolygon,
}

pub(super) struct Layout {
    pub outline: MultiPolygon,
    pub solid: MultiPolygon,
    pub planes: Vec<Plane>,
    pub holes: Vec<Hole>,
}

fn outline(board: &Board) -> Result<MultiPolygon> {
    if board.outline.is_empty()
        || board.layers.is_empty()
        || board
            .outline
            .iter()
            .chain(board.copper.iter().map(|x| &x.polygon))
            .any(|r| r.len() < 3 || r.iter().flatten().any(|x| !x.is_finite() || x.abs() > 1.))
    {
        return Err(err(
            "board",
            "缺少板框或层定义，或板图超出 1 nm 整数坐标范围",
        ));
    }
    let mut result = MultiPolygon::new(vec![shape(&board.outline[0])]);
    for ring in &board.outline[1..] {
        result = cut(&result, &shape(ring), Rule::Xor)
    }
    Ok(result)
}

pub(super) fn preview(board: &Board, t: &ThermalStudy) -> Result<Vec<Estimate>> {
    if t.schema_version != 1 {
        return Err(err("schemaVersion", "不支持的热分析版本"));
    }
    if !matches!(t.levels, 1 | 3) || !positive(t.edge_m) || !(1..=500_000).contains(&t.max_nodes) {
        return Err(err(
            "edgeM",
            "热网格尺寸须为有限正数，限一档或三档，节点预算上限 50 万",
        ));
    }
    if !legal_temp(t.threshold_c) {
        return Err(err("thresholdC", "热点阈值无效"));
    }
    if !nonnegative(t.mask_thickness_m) || t.mask_thickness_m > 1e-3 {
        return Err(err("maskThicknessM", "阻焊层厚度应在 0 至 1 mm 之间"));
    }
    for (key, v) in [
        ("topHWpm2k", t.top_h_wpm2k),
        ("bottomHWpm2k", t.bottom_h_wpm2k),
        ("sideHWpm2k", t.side_h_wpm2k),
    ] {
        if !nonnegative(v) {
            return Err(err(key, "换热系数须为非负有限值"));
        }
    }
    t.copper.check("copper", t.ambient_c)?;
    t.dielectric.check("dielectric", t.ambient_c)?;
    t.mask.check("mask", t.ambient_c)?;
    if t.contacts.len() > 4096 || t.devices.len() > 4096 {
        return Err(err("devices", "器件或边界数量超过预算"));
    }
    let frame = outline(board)?;
    let mut out = vec![];
    for level in 0..t.levels {
        let g = Grid::new(&frame, t.edge_m / (1 << level) as f64)?;
        let count =
            g.nx.saturating_mul(g.ny)
                .saturating_mul(board.layers.len())
                .saturating_add(t.devices.len() * 2 + t.contacts.len());
        if count > t.max_nodes {
            return Err(err(
                "maxNodes",
                format!("热网格预估 {count} 个节点，超出预算，请增大目标边长"),
            ));
        }
        let frame_count = t.transient.as_ref().map_or(0, |s| s.frame_times_s.len());
        let estimated_bytes =
            count.saturating_mul(1456usize.saturating_add(frame_count.saturating_mul(8)));
        if estimated_bytes > 1024 * 1024 * 1024 {
            return Err(err("maxNodes", "估计热场内存超过 1 GiB"));
        }
        out.push(Estimate {
            rows: g.ny,
            columns: g.nx,
            layers: board.layers.len(),
            max_nodes: count,
            estimated_bytes,
        });
    }
    Ok(out)
}

impl Layout {
    pub fn new(board: &Board, study: &Study, cancel: &AtomicBool) -> Result<Self> {
        poll(cancel)?;
        let outline = outline(board)?;
        let mut holes = vec![];
        let mut bores = vec![];
        let mut ids = BTreeSet::new();
        for h in &board.holes {
            if !positive(h.diameter_m)
                || h.center
                    .iter()
                    .any(|x| !x.is_finite() || x.abs() + h.diameter_m * 0.5 > 1.)
                || h.layers != [0, board.layers.len() - 1]
                || !ids.insert(&h.id)
            {
                return Err(err(&h.id, "钻孔位置、孔径、贯穿层或孔编号无效"));
            }
            let inner = drill(h);
            if h.plated {
                if study.material.diameter_kind.as_deref() != Some("finished") {
                    return Err(err(&h.id, "镀铜孔须确认成品内径"));
                }
                let p = study
                    .material
                    .via_plating_m
                    .get(&h.id)
                    .copied()
                    .or(study.material.plating_m)
                    .ok_or_else(|| err(&h.id, "整板热模型须提供所有金属化孔的镀铜厚度"))?;
                let mut wall = h.clone();
                wall.diameter_m += 2. * p;
                let poly = cut(
                    &MultiPolygon::new(vec![drill(&wall)]),
                    &inner,
                    Rule::Difference,
                );
                holes.push(Hole {
                    id: h.id.clone(),
                    area: via_conductance(1., h.diameter_m, p, 1.)?,
                    wall: poly,
                });
            }
            bores.push(inner);
        }
        let solid = cut(&outline, &merge(bores.iter()), Rule::Difference);
        let mut planes: Vec<Plane> = vec![];
        for (layer, l) in board.layers.iter().enumerate() {
            poll(cancel)?;
            let z = study
                .material
                .z_m
                .get(&l.name)
                .copied()
                .or(l.z_m)
                .filter(|x| x.is_finite())
                .ok_or_else(|| err(&l.name, "缺少层中心高度"))?;
            let thickness = study
                .material
                .thickness_m
                .get(&l.name)
                .copied()
                .or(l.thickness_m)
                .filter(|v| crate::study::valid_thickness(*v))
                .ok_or_else(|| err(&l.name, "缺少铜厚或铜厚超出范围"))?;
            if planes
                .last()
                .is_some_and(|p| z - p.z <= 0.5 * (p.thickness + thickness))
            {
                return Err(err(&l.name, "层序高度重叠或缺少正厚度的介质"));
            }
            let union = |pads_only: bool| {
                let shapes: Vec<Polygon> = board
                    .copper
                    .iter()
                    .filter(|c| c.layer == layer && (!pads_only || c.pad.is_some()))
                    .map(|c| shape(&c.polygon))
                    .collect();
                cut(&solid, &merge(shapes.iter()), Rule::Intersect)
            };
            planes.push(Plane {
                z,
                thickness,
                copper: union(false),
                pads: union(true),
            });
        }
        Ok(Self {
            outline,
            solid,
            planes,
            holes,
        })
    }
}

pub(super) struct DeviceNodes {
    pub layer: usize,
    pub center: Point,
    pub board: Vec<(usize, f64)>,
    pub case: Option<usize>,
    pub junction: Option<usize>,
}
impl DeviceNodes {
    pub fn board_temp(&self, temp: &[f64]) -> f64 {
        self.board.iter().map(|&(i, w)| temp[i] * w).sum()
    }
    pub fn source(&self) -> Option<usize> {
        self.junction.or(self.case)
    }
}

pub(super) struct Model {
    pub grid: Grid,
    pub net: Network,
    pub cells: Vec<Cell>,
    pub volumes: BTreeMap<String, f64>,
    pub via: BTreeMap<String, Vec<(usize, f64)>>,
    pub index: Vec<usize>,
    pub devices: Vec<DeviceNodes>,
    pub mappings: Vec<Mapping>,
    pub conductors: Vec<reduced::Conductor>,
    pub z: Vec<f64>,
    pub in_plane_k: Vec<f64>,
}

pub(super) const ABSENT: usize = usize::MAX;

impl Model {
    pub fn build(
        layout: &Layout,
        board: &Board,
        t: &ThermalStudy,
        level: usize,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        let grid = Grid::new(&layout.outline, t.edge_m / (1 << level) as f64)?;
        let n = grid.len();
        let nl = layout.planes.len();
        let mut net = Network::default();
        let areas = grid.areas(&layout.solid, cancel)?;
        let edges = [
            grid.edges(&layout.solid, 0, cancel)?,
            grid.edges(&layout.solid, 1, cancel)?,
        ];
        let perimeter = grid.perimeter(&layout.outline);
        let mut cells = vec![];
        let mut lengths = vec![];
        let mut volume = BTreeMap::from([
            ("dielectric".into(), 0.),
            ("foil".into(), 0.),
            ("mask".into(), 0.),
            ("barrel".into(), 0.),
        ]);
        let mut wall_area = vec![0.; n];
        let mut via = BTreeMap::new();
        for h in &layout.holes {
            let a = grid.areas(&h.wall, cancel)?;
            let total = a.iter().sum::<f64>();
            if !positive(total) || (total / h.area - 1.).abs() > 0.01 {
                return Err(err(&h.id, "孔壁几何投影退化"));
            }
            let mut weights = vec![];
            for (i, x) in a.into_iter().enumerate() {
                if x < 1e-10 * total {
                    continue;
                }
                if areas[i] < x * 0.98 {
                    return Err(err(&h.id, "孔壁超出有效板域"));
                }
                let fraction = x / total;
                wall_area[i] += fraction * h.area;
                weights.push((i, fraction));
            }
            via.insert(h.id.clone(), weights);
        }
        let mut index = vec![ABSENT; n * nl];
        let mut sheet = vec![0.; n * nl];
        let mut masks = vec![0.; n * nl];
        let mut thickness = vec![];
        for (l, plane) in layout.planes.iter().enumerate() {
            let copper = grid.areas(&plane.copper, cancel)?;
            let opening = grid.areas(&plane.pads, cancel)?;
            let gap =
                |b: &Plane| ((plane.z - b.z).abs() - 0.5 * (plane.thickness + b.thickness)) * 0.5;
            let dielectric = (if l > 0 {
                gap(&layout.planes[l - 1])
            } else {
                0.
            }) + layout.planes.get(l + 1).map_or(0., gap);
            let h = plane.thickness + dielectric;
            thickness.push(h);
            for i in 0..n {
                let area = areas[i];
                if area <= grid.area() * 1e-11 {
                    continue;
                }
                let k = l * n + i;
                let foil = copper[i].min(area);
                let v_foil = foil * plane.thickness;
                // 孔壁在层间取代树脂，焊盘金属本身在平面并集中已计入。
                let v_wall = wall_area[i].min(area) * dielectric;
                let v_dielectric =
                    ((area - foil) * plane.thickness + area * dielectric - v_wall).max(0.);
                let sides = (l == 0) as usize + (l + 1 == nl) as usize;
                let mask_fraction = (1. - opening[i] / area).clamp(0., 1.);
                masks[k] = mask_fraction;
                let v_mask = mask_fraction * area * t.mask_thickness_m * sides as f64;
                for (key, x) in [
                    ("foil", v_foil),
                    ("barrel", v_wall),
                    ("dielectric", v_dielectric),
                    ("mask", v_mask),
                ] {
                    *volume.get_mut(key).unwrap() += x;
                }
                let c = t.copper.capacity(v_foil + v_wall)
                    + t.dielectric.capacity(v_dielectric)
                    + t.mask.capacity(v_mask);
                let node = net.node(c, t.ambient_c);
                index[k] = node;
                sheet[k] = (t.copper.in_plane_wpmk * v_foil
                    + t.dielectric.in_plane_wpmk * (v_dielectric + v_wall)
                    + t.mask.in_plane_wpmk * v_mask)
                    / area;
                lengths.push(h);
                cells.push(Cell {
                    layer: l,
                    center_m: grid.center(i),
                    area_m2: area,
                    copper_area_m2: foil,
                    temperature_c: t.ambient_c,
                    rise_k: 0.,
                    gradient_kpm: [0.; 2],
                    flux_wpm2: [0.; 2],
                    through_w: 0.,
                    source_w: 0.,
                });
                if t.side_h_wpm2k > 0. && perimeter[i] > 0. {
                    net.boundary(
                        "环境/板边",
                        node,
                        t.ambient_c,
                        Some(h * t.side_h_wpm2k * perimeter[i]),
                    );
                }
                if l > 0 {
                    let prev = &layout.planes[l - 1];
                    let len = plane.z - prev.z;
                    let through = wall_area[i].min(area);
                    let resistance = (len - 0.5 * (plane.thickness + prev.thickness))
                        / t.dielectric.through_wpmk
                        + 0.5 * (plane.thickness + prev.thickness) / t.copper.through_wpmk;
                    let g = (area - through) / resistance + t.copper.through_wpmk * through / len;
                    net.link(index[k - n], node, g);
                }
            }
        }
        if cells.is_empty() {
            return Err(err("outline", "未发现有效热域"));
        }
        let mut plane_k = vec![0.; cells.len()];
        for (k, &node) in index.iter().enumerate() {
            if node == ABSENT {
                continue;
            }
            let i = k % n;
            plane_k[node] = sheet[k] / lengths[node];
            for (axis, offset) in [(0, 1), (1, grid.nx)] {
                let width = edges[axis][i];
                if width <= grid.size[1 - axis] * 1e-10 || k + offset >= index.len() {
                    continue;
                }
                let next = index[k + offset];
                if next == ABSENT {
                    continue;
                }
                let g = 2. * width / grid.size[axis] / (1. / sheet[k] + 1. / sheet[k + offset]);
                net.link(node, next, g);
            }
        }
        let mut model = Self {
            grid,
            net,
            cells,
            volumes: volume,
            via,
            index,
            devices: vec![],
            mappings: vec![],
            conductors: vec![],
            z: layout.planes.iter().map(|l| l.z).collect(),
            in_plane_k: plane_k,
        };
        model.contacts(t, board, layout, &masks, cancel)?;
        model.attach(t, board, layout, cancel)?;

        Ok(model)
    }

    fn contacts(
        &mut self,
        t: &ThermalStudy,
        board: &Board,
        layout: &Layout,
        masks: &[f64],
        cancel: &AtomicBool,
    ) -> Result<()> {
        let n = self.grid.len();
        let nl = board.layers.len();
        let mut covered = vec![0.; n * nl];
        let mut names = BTreeSet::new();
        for (u, c) in t.contacts.iter().enumerate() {
            poll(cancel)?;
            let key = format!("contacts[{u}]");
            let l = board
                .layers
                .iter()
                .position(|v| v.name == c.layer)
                .filter(|&k| k == 0 || k + 1 == nl)
                .ok_or_else(|| err(&key, "接触面须位于表层"))?;
            if c.name.trim().is_empty()
                || !names.insert(&c.name)
                || c.name.starts_with("环境/")
                || (0..2).any(|i| {
                    c.min_m[i] >= c.max_m[i]
                        || !c.min_m[i].is_finite()
                        || !c.max_m[i].is_finite()
                        || c.min_m[i].abs() > 1.
                        || c.max_m[i].abs() > 1.
                })
            {
                return Err(err(&key, "接触面名称重复或坐标无效"));
            }
            if t.contacts[..u].iter().any(|d| {
                d.layer == c.layer
                    && (0..2).all(|i| d.min_m[i] < c.max_m[i] && c.min_m[i] < d.max_m[i])
            }) {
                return Err(err(&key, "同一表面不能重叠指定多个热边界"));
            }
            let rect = shape(&vec![
                c.min_m,
                [c.max_m[0], c.min_m[1]],
                c.max_m,
                [c.min_m[0], c.max_m[1]],
            ]);
            let part = cut(&layout.solid, &rect, Rule::Intersect);
            let areas = self.grid.areas(&part, cancel)?;
            let total = areas.iter().sum::<f64>();
            if !positive(total) {
                return Err(err(&key, "散热器或接触面悬空，没有与板材接触"));
            }
            let sink = if let ContactBoundary::Sink {
                contact_kpw,
                ambient_kpw,
                capacity_jpk,
            } = c.boundary
            {
                if ![contact_kpw, ambient_kpw, capacity_jpk]
                    .into_iter()
                    .all(positive)
                {
                    return Err(err(&key, "散热器需要正的接触热阻、环境热阻和热容"));
                }
                let id = self.net.node(capacity_jpk, t.ambient_c);
                self.net.boundary(
                    &format!("环境/散热器/{}", c.name),
                    id,
                    t.ambient_c,
                    Some(1. / ambient_kpw),
                );
                Some((id, contact_kpw))
            } else {
                None
            };
            for (i, a) in areas.into_iter().enumerate() {
                let k = l * n + i;
                if a <= 1e-10 * total || self.index[k] == ABSENT {
                    continue;
                }
                covered[k] += a;
                let node = self.index[k];
                match c.boundary {
                    ContactBoundary::Insulated => {}
                    ContactBoundary::Fixed { temperature_c } => {
                        self.net.boundary(&c.name, node, temperature_c, None)
                    }
                    ContactBoundary::Convection {
                        h_wpm2k,
                        temperature_c,
                    } => self
                        .net
                        .boundary(&c.name, node, temperature_c, Some(h_wpm2k * a)),
                    ContactBoundary::Sink { .. } => {
                        if let Some((s, r)) = sink {
                            self.net.link(node, s, a / (total * r))
                        }
                    }
                }
            }
        }
        for (l, h, name) in [
            (0, t.top_h_wpm2k, "环境/正面"),
            (nl - 1, t.bottom_h_wpm2k, "环境/背面"),
        ] {
            if h == 0. {
                continue;
            }
            for i in l * n..(l + 1) * n {
                let u = self.index[i];
                if u == ABSENT {
                    continue;
                }
                let area = self.cells[u].area_m2;
                let remainder = if nl == 1 && name == "环境/背面" {
                    area
                } else {
                    area - covered[i]
                };
                if remainder <= 1e-10 * area {
                    continue;
                }
                let gc = h / (1. + h * t.mask_thickness_m / t.mask.through_wpmk);
                let g = remainder * ((1. - masks[i]) * h + masks[i] * gc);
                self.net.boundary(name, u, t.ambient_c, Some(g));
            }
        }
        Ok(())
    }

    fn attach(
        &mut self,
        t: &ThermalStudy,
        board: &Board,
        layout: &Layout,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let mut refs = BTreeSet::new();
        for (k, d) in t.devices.iter().enumerate() {
            let key = format!("devices[{k}]");
            if d.reference.trim().is_empty()
                || d.source.trim().is_empty()
                || !refs.insert(&d.reference)
                || !nonnegative(d.power_w)
                || d.coefficient_per_k.is_some_and(|a| !a.is_finite())
                || d.loss_table.is_some() && d.coefficient_per_k.is_some()
            {
                return Err(err(
                    &key,
                    "器件功率、热源来源或温度系数无效，位号不能重复，损耗表和线性系数只能选择一个",
                ));
            }
            if let Some(table) = &d.loss_table {
                table.check().map_err(|e| e.at(&key))?
            }
            let layer = board
                .layers
                .iter()
                .position(|l| l.name == d.layer)
                .ok_or_else(|| err(&key, "器件绑定的铜层不存在"))?;
            let mut pins = BTreeSet::new();
            let pads: Vec<_> = board
                .copper
                .iter()
                .filter_map(|c| {
                    let pad = c.pad.as_ref()?;
                    (c.layer == layer
                        && pad.reference == d.reference
                        && (d.pins.is_empty() || d.pins.contains(&pad.pin)))
                    .then(|| {
                        pins.insert(pad.pin.clone());
                        shape(&c.polygon)
                    })
                })
                .collect();
            if pads.is_empty() || (!d.pins.is_empty() && pins.len() != d.pins.len()) {
                return Err(err(&key, format!("{} 的焊盘不存在或引脚重复", d.reference)));
            }
            let pads = cut(
                &layout.planes[layer].copper,
                &merge(pads.iter()),
                Rule::Intersect,
            );
            let parts = self.grid.areas(&pads, cancel)?;
            let total = parts.iter().sum::<f64>();
            if !positive(total) {
                return Err(err(&key, "器件热源没有有效焊盘接触区"));
            }
            let mut map = vec![];
            let mut center = [0.; 2];
            for (i, a) in parts.into_iter().enumerate() {
                if a <= 1e-11 * total {
                    continue;
                }
                let u = self.index[layer * self.grid.len() + i];
                if u == ABSENT {
                    return Err(err(&key, "器件热源跨越未覆盖热网格"));
                }
                let w = a / total;
                map.push((u, w));
                for (v, x) in center.iter_mut().zip(self.cells[u].center_m) {
                    *v += x * w;
                }
            }
            if (map.iter().map(|e| e.1).sum::<f64>() - 1.).abs() > 1e-6 {
                return Err(err(&key, "器件损耗映射不完整"));
            }
            let mut item = DeviceNodes {
                layer,
                center,
                board: map,
                case: None,
                junction: None,
            };
            if let Some(pkg) = &d.package {
                if !positive(pkg.case_board_kpw)
                    || !positive(pkg.case_jpk)
                    || pkg.junction_case_kpw.is_some() != pkg.junction_jpk.is_some()
                    || [
                        pkg.junction_case_kpw,
                        pkg.junction_jpk,
                        pkg.case_ambient_kpw,
                    ]
                    .into_iter()
                    .flatten()
                    .any(|x| !positive(x))
                    || pkg.fixed_case_c.is_some_and(|x| !legal_temp(x))
                    || pkg.fixed_case_c.is_some() && pkg.case_ambient_kpw.is_some()
                {
                    return Err(err(
                        format!("{key}.package"),
                        "封装热路缺少正热容、热阻或壳温约束冲突",
                    ));
                }
                let c = self
                    .net
                    .node(pkg.case_jpk, pkg.fixed_case_c.unwrap_or(t.ambient_c));
                item.case = Some(c);
                for &(u, w) in &item.board {
                    self.net.link(u, c, w / pkg.case_board_kpw)
                }
                if let (Some(r), Some(v)) = (pkg.junction_case_kpw, pkg.junction_jpk) {
                    let j = self.net.node(v, t.ambient_c);
                    item.junction = Some(j);
                    self.net.link(c, j, 1. / r);
                }
                if let Some(temp) = pkg.fixed_case_c {
                    self.net
                        .boundary(&format!("壳温/{}", d.reference), c, temp, None)
                }
                if let Some(r) = pkg.case_ambient_kpw {
                    self.net.boundary(
                        &format!("环境/器件/{}", d.reference),
                        c,
                        t.ambient_c,
                        Some(1. / r),
                    )
                }
            }
            if let Some(u) = item.source() {
                self.net.nodes[u].power_w += d.power_w
            } else {
                for &(u, w) in &item.board {
                    self.net.nodes[u].power_w += d.power_w * w
                }
            }
            self.mappings.push(Mapping {
                source: d.reference.clone(),
                input_w: d.power_w,
                projected_w: d.power_w,
                weights: item.board.clone(),
            });
            self.devices.push(item);
        }
        Ok(())
    }

    pub fn update(&mut self, state: &ThermalState, t: &ThermalStudy) {
        let temps = &state.temperature_c;
        for (i, cell) in self.cells.iter_mut().enumerate() {
            cell.temperature_c = temps[i];
            cell.rise_k = temps[i] - t.ambient_c;
            cell.source_w = self.net.nodes[i].power_w;
        }
        let mut counts = vec![[0.; 2]; self.cells.len()];
        for e in &self.net.links {
            let [i, j] = e.nodes;
            if i >= self.cells.len() || j >= self.cells.len() {
                continue;
            }
            let delta = temps[j] - temps[i];
            if self.cells[i].layer != self.cells[j].layer {
                self.cells[i].through_w -= delta * e.conductance_wpk;
            } else {
                let axis = usize::from(
                    (self.cells[j].center_m[1] - self.cells[i].center_m[1]).abs()
                        > 0.5 * self.grid.size[1],
                );
                for u in [i, j] {
                    counts[u][axis] += 1.;
                    self.cells[u].gradient_kpm[axis] += delta / self.grid.size[axis];
                }
            }
        }
        for (i, c) in self.cells.iter_mut().enumerate() {
            for (a, count) in counts[i].iter().enumerate() {
                if *count > 0. {
                    c.gradient_kpm[a] /= *count
                }
                c.flux_wpm2[a] = -self.in_plane_k[i] * c.gradient_kpm[a];
            }
        }
    }
}
