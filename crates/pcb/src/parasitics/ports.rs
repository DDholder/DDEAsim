use super::*;
use crate::{Excitation, Prepared, Study, geometry::shape, prepare};
use geo::{Area, BooleanOps, Intersects};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub port: Port,
    pub net: String,
    pub schematic_path: Option<String>,
    pub center_m: [f64; 2],
    pub area_m2: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortMap {
    pub name: String,
    pub role: String,
    pub inlet: Vec<Contact>,
    pub outlet: Vec<Contact>,
    pub area_m2: f64,
    pub copper_ids: Vec<String>,
    pub via_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preflight {
    pub ports: Vec<PortMap>,
    pub max_frequency_hz: f64,
    pub grid_cells: usize,
    pub estimated_fft_bytes: usize,
    pub max_triangles_per_path: usize,
    pub diagnostics: Vec<Diagnostic>,
}

pub(super) struct Selection {
    pub prepared: Prepared,
    pub groups: [Vec<usize>; 2],
}
pub(super) struct Stack {
    pub z: Vec<f64>,
    pub thickness: Vec<f64>,
}
pub(super) struct Plan {
    pub summary: Preflight,
    pub paths: Vec<Selection>,
    pub layers: Stack,
    pub grids: Vec<super::magnetic::Grid>,
}

fn find(board: &Board, p: &Port, net: &str) -> Result<usize> {
    let mut ids = board.copper.iter().enumerate().filter(|(_, c)| {
        c.pad
            .as_ref()
            .is_some_and(|pad| pad.reference == p.reference && pad.pin == p.pin)
            && board.layers[c.layer].name == p.layer
            && p.id.as_ref().is_none_or(|id| *id == c.id)
    });
    let id = format!("{}.{} / {}", p.reference, p.pin, p.layer);
    let (index, c) = ids
        .next()
        .ok_or_else(|| problem(&id, "指定实例与铜层上没有此焊盘"))?;
    if ids.next().is_some() {
        return Err(problem(&id, "同号焊盘须逐个给出原始 ID 并声明接触组"));
    }
    if c.net != net || c.net.is_empty() {
        return Err(problem(&id, "接触端口与指定网络不匹配"));
    }
    Ok(index)
}

fn resolve(board: &Board, group: &[Port], net: &str) -> Result<Vec<usize>> {
    if group.is_empty() || group.len() > 128 {
        return Err(problem("contacts", "每端须有 1～128 个明确的接触焊盘"));
    }
    let mut unique = BTreeSet::new();
    let mut ids = vec![];
    let mut path = None;
    for p in group {
        let idx = find(board, p, net)?;
        if p.reference != group[0].reference || p.layer != group[0].layer || !unique.insert(idx) {
            return Err(problem(
                "contacts",
                "同一接触组须来自同一实例和接触面，且不得重复焊盘",
            ));
        }
        let instance = &board.copper[idx].pad.as_ref().unwrap().schematic_path;
        if path.is_some_and(|v| v != instance) {
            return Err(problem("schematicPath", "接触组混用了不同原理图实例"));
        }
        path = Some(instance);
        ids.push(idx);
    }
    for (idx, c) in board.copper.iter().enumerate() {
        if let Some(p) = &c.pad
            && p.reference == group[0].reference
            && board.layers[c.layer].name == group[0].layer
            && group.iter().any(|item| item.pin == p.pin)
            && !unique.contains(&idx)
        {
            return Err(problem(&c.id, "同号焊盘未完整纳入接触组"));
        }
    }
    Ok(ids)
}

fn selection(
    board: &Board,
    study: &ParasiticStudy,
    path: &Conductor,
    cancel: &AtomicBool,
) -> Result<(Selection, PortMap)> {
    let groups = [
        resolve(board, &path.inlet, &path.net)?,
        resolve(board, &path.outlet, &path.net)?,
    ];
    for &i in &groups[0] {
        for &j in &groups[1] {
            let (a, b) = (&board.copper[i], &board.copper[j]);
            if a.layer == b.layer && shape(&a.polygon).intersects(&shape(&b.polygon)) {
                return Err(problem(&a.id, "两组电极相交或相切"));
            }
        }
    }
    let excitation = Excitation {
        name: path.name.clone(),
        current_a: 1.,
        inlet: path.inlet[0].clone(),
        outlet: path.outlet[0].clone(),
        probes: vec![],
        sections: vec![],
    };
    let dc = Study {
        schema_version: 1,
        board_sha256: study.board_sha256.clone(),
        board_path: "board.bin".into(),
        material: study.material.clone(),
        temperature_c: study.material.temperature_c,
        paths: vec![excitation],
        mesh: study.mesh.clone(),
        schematic_path: None,
        research_variable: None,
    };
    let prepared = prepare(&dc, board, cancel)?;
    let g = &prepared.geometry[0];
    let coords = |set: &[usize]| -> Result<Vec<Contact>> {
        set.iter()
            .map(|&idx| {
                let c = &board.copper[idx];
                let p = c.pad.as_ref().unwrap();
                let regions: Vec<_> = g
                    .regions
                    .iter()
                    .filter(|r| r.sources.contains(&idx))
                    .collect();
                if regions.len() != 1 {
                    return Err(problem(&c.id, "接触组中的焊盘孤立或跨越分离的实铜面"));
                }
                let area = regions[0]
                    .copper
                    .intersection(&g.sources[idx].shape)
                    .unsigned_area();
                if area <= 1e-18 || !area.is_finite() {
                    return Err(problem(&c.id, "接触组内存在无铜焊盘"));
                }
                Ok(Contact {
                    port: Port {
                        reference: p.reference.clone(),
                        pin: p.pin.clone(),
                        layer: board.layers[c.layer].name.clone(),
                        id: Some(c.id.clone()),
                    },
                    net: c.net.clone(),
                    schematic_path: p.schematic_path.clone(),
                    center_m: p.center,
                    area_m2: area,
                })
            })
            .collect()
    };
    let copper_ids: BTreeSet<_> = g
        .regions
        .iter()
        .flat_map(|r| r.sources.iter())
        .map(|i| board.copper[*i].id.clone())
        .collect();
    let via_ids: BTreeSet<_> = g
        .regions
        .iter()
        .flat_map(|r| r.holes.iter())
        .map(|i| board.holes[*i].id.clone())
        .collect();
    if !via_ids.is_empty()
        && (study.material.diameter_kind.as_deref() != Some("finished")
            || via_ids.iter().any(|i| {
                study.material.plating_m.is_none() && !study.material.via_plating_m.contains_key(i)
            }))
    {
        return Err(problem(
            "material.platingM",
            "孔筒提取要求成品孔径和单侧孔铜厚度",
        ));
    }
    let output = PortMap {
        name: path.name.clone(),
        role: path.role.clone(),
        inlet: coords(&groups[0])?,
        outlet: coords(&groups[1])?,
        area_m2: g.regions.iter().map(|r| r.copper.unsigned_area()).sum(),
        copper_ids: copper_ids.into_iter().collect(),
        via_ids: via_ids.into_iter().collect(),
    };
    Ok((Selection { prepared, groups }, output))
}

pub(super) fn plan(board: &Board, study: &ParasiticStudy, cancel: &AtomicBool) -> Result<Plan> {
    poll(cancel)?;
    if study.schema_version != 1 {
        return Err(problem("schemaVersion", "未知寄生提取配置版本"));
    }
    if board.sha256 != study.board_sha256 || board.sha256.len() != 64 {
        return Err(problem("boardSha256", "板文件与端口配置摘要不同"));
    }
    if board.copper.iter().any(|c| c.layer >= board.layers.len())
        || board.layers.is_empty()
        || board.layers.len() > 8
    {
        return Err(problem("layers", "缺失图层、层序错误或超出 8 层计算预算"));
    }
    if study.dielectric_source.trim().is_empty()
        || !(1.0..=100.).contains(&study.relative_permittivity)
        || !(0.0..=0.05).contains(&study.loss_tangent)
    {
        return Err(problem(
            "relativePermittivity",
            "须标注介质来源、相对介电常数和介损，当前模型适用损耗角正切 0～0.05",
        ));
    }
    let n = study.conductors.len();
    let hz = &study.frequencies_hz;
    network::grid(hz, n, study.reference_ohm)?;
    if hz.len() < 5 {
        return Err(problem("frequenciesHz", "至少提供五个频点以独立验证降阶"));
    }
    if n < 2
        || study.reference_net.trim().is_empty()
        || study
            .conductors
            .iter()
            .filter(|p| p.role == "return" && p.net == study.reference_net)
            .count()
            != 1
    {
        return Err(problem(
            "referenceNet",
            "须选择独立正向导体并指定唯一物理回流导体",
        ));
    }
    let mut layers = Stack {
        z: vec![],
        thickness: vec![],
    };
    let mut lower = None;
    for layer in &board.layers {
        let t = study
            .material
            .thickness_m
            .get(&layer.name)
            .copied()
            .or(layer.thickness_m);
        let t = t
            .filter(|t| crate::valid_thickness(*t))
            .ok_or_else(|| problem(&layer.name, "缺少铜厚"))?;
        let z = study
            .material
            .z_m
            .get(&layer.name)
            .copied()
            .or(layer.z_m)
            .filter(|x| x.is_finite())
            .ok_or_else(|| problem(&layer.name, "缺少铜层中心高度"))?;
        if lower.is_some_and(|last| z - 0.5 * t <= last) {
            return Err(problem(&layer.name, "层间净间距必须为正"));
        }
        lower = Some(z + 0.5 * t);
        layers.z.push(z);
        layers.thickness.push(t);
    }
    study.mesh.validate()?;
    let mut paths = vec![];
    let mut ports = vec![];
    let mut owned = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut diagnostics = vec![];
    for p in &study.conductors {
        poll(cancel)?;
        if !matches!(
            p.role.as_str(),
            "positive" | "return" | "switch" | "source" | "gate" | "signal"
        ) || (p.role == "return") != (p.net == study.reference_net)
            || p.name.trim().is_empty()
            || !names.insert(&p.name)
        {
            return Err(problem(&p.name, "导体名称为空、重复、用途未知或回流未对齐"));
        }
        let (sel, port) = selection(board, study, p, cancel)?;
        if port.copper_ids.iter().any(|i| !owned.insert(i.clone())) {
            return Err(problem(
                &p.name,
                "独立端口含共用铜域，禁止重复积分，须改用同一端口",
            ));
        }
        for d in &sel.prepared.diagnostics {
            if !diagnostics
                .iter()
                .any(|x: &Diagnostic| x.code == d.code && x.object == d.object)
            {
                diagnostics.push(d.clone());
            }
        }
        paths.push(sel);
        ports.push(port);
    }
    let grids = (0..study.mesh.levels)
        .map(|idx| super::magnetic::Grid::new(&paths, study.mesh.edge_m / (1 << idx) as f64))
        .collect::<Result<Vec<_>>>()?;
    let fine = grids.last().unwrap();
    let max_frequency_hz = 299792458. / (10. * fine.extent_m * study.relative_permittivity.sqrt());
    if *hz.last().unwrap() > max_frequency_hz {
        return Err(problem(
            "frequenciesHz",
            "传播尺寸超过十分之一波长，准静态模型禁止外推",
        ));
    }
    diagnostics.push(
        problem(
            "magnetic",
            "准静态电流基函数按直流薄层场投影，未求解高频邻近效应、粗糙度和辐射",
        )
        .warning(),
    );
    diagnostics.push(
        problem(
            "capacitance",
            "电容按各层可见平行重叠面积与净间距计算，未含边缘场及未选浮置导体的再耦合",
        )
        .warning(),
    );
    if !study.skin_effect {
        diagnostics.push(problem("skinEffect", "趋肤修正未启用，铜电阻保持直流值").warning());
    }
    let summary = Preflight {
        ports,
        max_frequency_hz,
        grid_cells: fine.len(),
        estimated_fft_bytes: fine.estimated_bytes,
        max_triangles_per_path: study.mesh.max_triangles,
        diagnostics,
    };
    Ok(Plan {
        summary,
        paths,
        layers,
        grids,
    })
}

pub fn preflight(board: &Board, study: &ParasiticStudy, cancel: &AtomicBool) -> Result<Preflight> {
    Ok(plan(board, study, cancel)?.summary)
}

/// 仅零频导体试片可独立使用，补接参考和回流前不得据此计算回路电感。
pub fn dc_limit(board: &Board, study: &Study, cancel: &AtomicBool) -> Result<Vec<f64>> {
    let p = prepare(study, board, cancel)?;
    let level = study.mesh.levels - 1;
    (0..study.paths.len())
        .map(|i| {
            let mesh = p.mesh(i, level, cancel)?;
            Ok(p.solve(i, &mesh, cancel)?.solution.resistance_ohm)
        })
        .collect()
}
