use crate::{
    overlay::{Rule, cut, merge},
    *,
};
use geo::{
    Area, BooleanOps, BoundingRect, Intersects, LineString, MultiPolygon, Polygon, Rect,
    orient::{Direction, Orient},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::AtomicBool,
};

pub(crate) type Shape = Polygon<f64>;
pub(crate) struct Source {
    pub index: usize,
    pub bounds: Rect<f64>,
    pub shape: Shape,
}
pub(crate) struct Region {
    pub layer: usize,
    pub copper: Shape,
    pub sources: Vec<usize>,
    pub holes: Vec<usize>,
}
pub(crate) struct PathGeometry {
    pub regions: Vec<Region>,
    pub sources: Vec<Source>,
    pub ports: [usize; 2],
    pub probes: Vec<[usize; 2]>,
    pub reversed: bool,
}
pub struct Prepared {
    pub(crate) board: Board,
    pub(crate) study: Study,
    pub(crate) geometry: Vec<PathGeometry>,
    pub diagnostics: Vec<Diagnostic>,
}

fn fault(code: &str, msg: impl Into<String>, id: &str) -> Diagnostic {
    Diagnostic::new(
        code,
        "geometry",
        msg,
        "请检查板框、覆铜、隔离间隙、过孔和焊盘编号",
    )
    .at(id)
}
pub(crate) fn shape(ring: &Ring) -> Shape {
    let points: Ring = ring
        .iter()
        .map(|p| p.map(|x| (x * 1e9).round() * 1e-9))
        .collect();
    let mut p = Polygon::new(LineString::from(points), vec![]);
    // 带切缝的填充区可能首段方向与整体相反，以有符号面积统一绕向。
    if p.signed_area() < 0. {
        p.exterior_mut(|l| l.0.reverse());
    }
    p
}
pub(crate) fn drill(h: &Hole) -> Shape {
    let points: Ring = (0..48)
        .map(|i| {
            let (s, c) = (i as f64 * std::f64::consts::TAU / 48.).sin_cos();
            [
                h.center[0] + c * h.diameter_m / 2.,
                h.center[1] + s * h.diameter_m / 2.,
            ]
        })
        .collect();
    shape(&points)
}

fn lookup(board: &Board, port: &Port) -> Result<usize, Diagnostic> {
    let mut items = board.copper.iter().enumerate().filter(|(_, c)| {
        board.layers[c.layer].name == port.layer
            && port.id.as_ref().is_none_or(|id| id == &c.id)
            && c.pad
                .as_ref()
                .is_some_and(|p| p.reference == port.reference && p.pin == port.pin)
    });
    let key = format!("{}.{} / {}", port.reference, port.pin, port.layer);
    let (i, _) = items
        .next()
        .ok_or_else(|| fault("pcb.pad.missing", "找不到指定焊盘，禁止按距离改绑", &key))?;
    if items.next().is_some() {
        return Err(fault(
            "pcb.pad.ambiguous",
            "存在多个候选焊盘，请选择原始 ID",
            &key,
        ));
    }
    Ok(i)
}

pub fn prepare(study: &Study, board: &Board, cancel: &AtomicBool) -> Result<Prepared, Diagnostic> {
    poll(cancel)?;
    study.validate(board)?;
    if board
        .copper
        .iter()
        .flat_map(|c| &c.polygon)
        .chain(board.outline.iter().flatten())
        .flatten()
        .any(|x| !x.is_finite() || x.abs() > 1.0)
        || board
            .holes
            .iter()
            .any(|h| h.center.iter().any(|x| x.abs() + h.diameter_m / 2. > 1.0))
    {
        return Err(invalid("boardPath", "板图坐标超出纳米整数运算的 ±1 m 范围"));
    }
    let mut result = Prepared {
        study: study.clone(),
        board: board.clone(),
        geometry: vec![],
        diagnostics: board
            .diagnostics
            .iter()
            .filter(|d| d.severity == "warning")
            .cloned()
            .collect(),
    };
    if let Some(d) = board
        .diagnostics
        .iter()
        .find(|d| d.severity == "error" && d.net.is_none())
    {
        return Err(d.clone());
    }
    if board.outline.is_empty() {
        return Err(fault("pcb.outline_missing", "缺少闭合板框", "Edge.Cuts"));
    }
    // 异或保留内框、开槽及板内孤立岛。此后只对实际填充形状做布尔运算。
    let mut outline = MultiPolygon::new(vec![shape(&board.outline[0])]);
    for ring in &board.outline[1..] {
        outline = cut(&outline, &shape(ring), Rule::Xor);
    }
    let mut used = BTreeSet::new();
    for path in &study.paths {
        let geom = path_geometry(board, path, &outline, &mut result.diagnostics, cancel)?;
        for r in &geom.regions {
            let layer = &board.layers[r.layer];
            if !study
                .material
                .thickness_m
                .get(&layer.name)
                .copied()
                .or(layer.thickness_m)
                .is_some_and(valid_thickness)
            {
                return Err(invalid(
                    &layer.name,
                    "该铜层缺少有效厚度，请补录以 m 为单位的数值",
                ));
            }
        }
        let ids: BTreeSet<_> = geom
            .regions
            .iter()
            .flat_map(|r| r.sources.iter().map(|idx| geom.sources[*idx].index))
            .collect();
        if !ids.is_disjoint(&used) {
            return Err(fault(
                "pcb.path.shared",
                "两段激励共用同一导电域，禁止叠加独立注流结果",
                &path.name,
            ));
        }
        used.extend(ids);
        result.geometry.push(geom);
    }
    Ok(result)
}

fn path_geometry(
    board: &Board,
    path: &Excitation,
    outline: &MultiPolygon<f64>,
    diagnostics: &mut Vec<Diagnostic>,
    cancel: &AtomicBool,
) -> Result<PathGeometry, Diagnostic> {
    if matches!(board.version.as_str(), "PCB-T01" | "PCB-V07") {
        if [&path.inlet, &path.outlet].iter().any(|p| {
            p.reference != "EDGE"
                || p.layer != "F.Cu"
                || !matches!(p.pin.as_str(), "1" | "2")
                || p.id.is_some()
        }) || path.inlet.pin == path.outlet.pin
            || !path.probes.is_empty()
        {
            return Err(invalid(
                "paths",
                "试片须选择 EDGE.1 和 EDGE.2 两条不同的整端边",
            ));
        }
        let p = shape(&board.copper[0].polygon);
        return Ok(PathGeometry {
            regions: vec![Region {
                layer: 0,
                copper: p.clone(),
                sources: vec![0],
                holes: vec![],
            }],
            sources: vec![Source {
                index: 0,
                bounds: p.bounding_rect().unwrap(),
                shape: p,
            }],
            ports: [0, 0],
            probes: vec![],
            reversed: path.inlet.pin == "2",
        });
    }
    let ports = [lookup(board, &path.inlet)?, lookup(board, &path.outlet)?];
    let probes = path
        .probes
        .iter()
        .map(|p| Ok([lookup(board, &p[0])?, lookup(board, &p[1])?]))
        .collect::<Result<Vec<_>, Diagnostic>>()?;
    let [a, b] = ports.map(|i| &board.copper[i]);
    if a.layer == b.layer && shape(&a.polygon).intersects(&shape(&b.polygon)) {
        return Err(fault("pcb.port.overlap", "两个激励接触面重叠或相触", &a.id));
    }
    // 网络名只用来缩小检查范围，电位自由度及连通性来自实体。
    let mut nets = BTreeSet::from([a.net.as_str(), b.net.as_str()]);
    let tie_nets: Vec<BTreeSet<_>> = board
        .ties
        .iter()
        .map(|ids| {
            board
                .copper
                .iter()
                .filter(|c| ids.contains(&c.id))
                .map(|c| c.net.as_str())
                .collect()
        })
        .collect();
    loop {
        let count = nets.len();
        for set in &tie_nets {
            if !nets.is_disjoint(set) {
                nets.extend(set);
            }
        }
        if nets.len() == count {
            break;
        }
    }
    if let Some(d) = board
        .diagnostics
        .iter()
        .find(|d| d.severity == "error" && d.net.as_deref().is_some_and(|n| nets.contains(n)))
    {
        return Err(d.clone());
    }
    let mut sources = Vec::new();
    for (index, c) in board.copper.iter().enumerate() {
        let p = shape(&c.polygon);
        let Some(bounds) = p.bounding_rect() else {
            return Err(fault("pcb.copper.empty", "空铜面", &c.id));
        };
        sources.push(Source {
            index,
            bounds,
            shape: p,
        });
    }
    let selected = |i: usize| nets.contains(board.copper[i].net.as_str());
    let mut regions = vec![];
    let drills: Vec<_> = board.holes.iter().map(drill).collect();
    for layer in 0..board.layers.len() {
        poll(cancel)?;
        let all: Vec<_> = sources
            .iter()
            .filter(|s| board.copper[s.index].layer == layer)
            .collect();
        let active: Vec<_> = all.iter().copied().filter(|s| selected(s.index)).collect();
        if active.is_empty() {
            continue;
        }
        for s in &active {
            poll(cancel)?;
            let c = &board.copper[s.index];
            for t in &all {
                let other = &board.copper[t.index];
                if c.net == other.net
                    || !s.bounds.intersects(&t.bounds)
                    || !s.shape.intersects(&t.shape)
                {
                    continue;
                }
                let permitted = board.ties.iter().zip(&tie_nets).any(|(ids, netset)| {
                    (ids.contains(&c.id) && ids.contains(&other.id))
                        || (c.kind == "bridge"
                            && ids.contains(&c.id)
                            && netset.contains(other.net.as_str()))
                        || (other.kind == "bridge"
                            && ids.contains(&other.id)
                            && netset.contains(c.net.as_str()))
                });
                if !permitted && s.shape.intersection(outline).intersects(&t.shape) {
                    return Err(fault(
                        "pcb.net_conflict",
                        format!(
                            "{} 与 {} 的铜面接触，另一对象为 {}",
                            c.net, other.net, other.id
                        ),
                        &c.id,
                    )
                    .on_net(&c.net));
                }
            }
        }
        let merged = cut(
            &merge(active.iter().map(|s| &s.shape)),
            outline,
            Rule::Intersect,
        );
        let holes = merge(
            drills
                .iter()
                .enumerate()
                .filter(|(i, _)| {
                    let [first, last] = board.holes[*i].layers;
                    (first..=last).contains(&layer)
                })
                .map(|(_, d)| d),
        );
        let copper = if holes.0.is_empty() {
            merged
        } else {
            cut(&merged, &holes, Rule::Difference)
        };
        for p in copper.0 {
            let bounds = p
                .bounding_rect()
                .ok_or_else(|| fault("pcb.geometry.empty", "铜面布尔运算产生空面", &path.name))?;
            let mut members = vec![];
            for s in &active {
                if s.bounds.intersects(&bounds) && p.intersects(&s.shape) {
                    members.push(s.index);
                }
            }
            let holes = board
                .holes
                .iter()
                .enumerate()
                .filter_map(|(i, h)| {
                    (h.plated && members.iter().any(|idx| board.copper[*idx].id == h.id))
                        .then_some(i)
                })
                .collect();
            regions.push(Region {
                layer,
                copper: p.orient(Direction::Default),
                sources: members,
                holes,
            });
        }
    }
    // 正面积重叠/共边已由布尔库连为一个面。孤立的点接触不能传递电流。
    for (i, r) in regions.iter().enumerate() {
        for t in &regions[i + 1..] {
            if r.layer == t.layer && r.copper.intersects(&t.copper) {
                return Err(fault(
                    "pcb.contact.point",
                    "铜面仅在一点接触，无法可靠离散",
                    &path.name,
                ));
            }
        }
    }
    let find = |port: usize| -> Result<usize, Diagnostic> {
        let mut hits = regions.iter().enumerate().filter(|(_, r)| {
            r.sources.contains(&port)
                && r.copper.intersection(&sources[port].shape).unsigned_area() > 1e-18
        });
        let (idx, _) = hits.next().ok_or_else(|| {
            fault(
                "pcb.port.floating",
                "焊盘未落在选中实铜面",
                &board.copper[port].id,
            )
        })?;
        if hits.next().is_some() {
            return Err(fault(
                "pcb.port.split",
                "焊盘被隔离槽分割",
                &board.copper[port].id,
            ));
        }
        Ok(idx)
    };
    let mut links = BTreeMap::<usize, Vec<usize>>::new();
    for (i, r) in regions.iter().enumerate() {
        for h in &r.holes {
            links.entry(*h).or_default().push(i);
        }
    }
    let mut connected = BTreeSet::new();
    let mut queue = vec![find(ports[0])?];
    while let Some(i) = queue.pop() {
        if connected.insert(i) {
            for h in &regions[i].holes {
                queue.extend(links[h].iter().copied());
            }
        }
    }
    if !connected.contains(&find(ports[1])?) {
        return Err(fault(
            "pcb.path.open",
            format!("{} 与 {} 分属不同物理连通域", a.id, b.id),
            &path.name,
        ));
    }
    for idx in probes.iter().flatten() {
        if !find(*idx).is_ok_and(|i| connected.contains(&i)) {
            return Err(fault(
                "pcb.probe.domain",
                "测点跨越独立参考域",
                &board.copper[*idx].id,
            ));
        }
    }
    let regions = regions
        .into_iter()
        .enumerate()
        .filter_map(|(i, r)| {
            if connected.contains(&i) {
                return Some(r);
            }
            let id = r.sources.first().map_or("", |&j| &board.copper[j].id);
            diagnostics.push(fault("pcb.island", "已排除无激励的孤岛", id).warning());
            None
        })
        .collect();
    Ok(PathGeometry {
        regions,
        sources,
        ports,
        probes,
        reversed: false,
    })
}
