//! 将稳定的直流场量与器件热路投影到分层热网络。
use super::geometry::{ABSENT, Layout, Model, preview};
use super::*;
use std::collections::BTreeSet;

pub fn estimate(board: &Board, thermal: &ThermalStudy) -> Result<Vec<Estimate>> {
    preview(board, thermal)
}

impl Model {
    fn project(
        &mut self,
        board: &Board,
        study: &Study,
        sources: &[CopperLoss<'_>],
        cancel: &AtomicBool,
    ) -> Result<()> {
        let mut paths = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let mut holes = BTreeSet::new();
        let n = self.grid.len();
        for s in sources {
            if !paths.insert(s.path) || s.path >= study.paths.len() {
                return Err(err("sources", "直流路径重复或不存在"));
            }
            let path = &study.paths[s.path];
            let mesh = s.mesh;
            let sol = s.solution;
            if mesh.triangles.is_empty()
                || mesh.triangles.len() != sol.fields.len()
                || mesh.barrels.len() != sol.vias.len()
                || !positive(sol.copper_loss_w)
                || !positive(sol.voltage_drop_v)
                || (path.current_a * sol.voltage_drop_v / sol.copper_loss_w - 1.).abs() > 1.01e-4
            {
                return Err(err(&path.name, "冻结直流场与网格或注流参数不匹配"));
            }
            let mut used = BTreeSet::new();
            let mut by_layer = vec![0.; self.z.len()];
            let mut watts = vec![0.; self.cells.len()];
            for (k, (tri, f)) in mesh.triangles.iter().zip(&sol.fields).enumerate() {
                if k % 2048 == 0 {
                    poll(cancel)?
                }
                if tri.layer >= self.z.len()
                    || tri.nodes.iter().any(|i| *i >= mesh.nodes.len())
                    || tri.sources.is_empty()
                    || !positive(f.area_m2)
                    || !nonnegative(f.loss_density_wpm2)
                {
                    return Err(err(
                        format!("fields[{k}]"),
                        "直流单元索引、面损耗或面积无效",
                    ));
                }
                for &id in &tri.sources {
                    if board.copper.get(id).is_none_or(|c| c.layer != tri.layer) {
                        return Err(err(format!("triangles[{k}]"), "导体来源或铜层与原板不符"));
                    }
                    used.insert(id);
                }
                let points = tri.nodes.map(|j| mesh.nodes[j]);
                if !points.iter().flatten().all(|x| x.is_finite()) {
                    return Err(err("mesh.nodes", "直流网格含无效坐标"));
                }
                let mut area = 0.;
                self.grid.triangle(points, |i, a| {
                    let u = self.index[i + n * tri.layer];
                    if u != ABSENT && self.cells[u].copper_area_m2 > 1e-12 * self.grid.area() {
                        watts[u] += a * f.loss_density_wpm2;
                        area += a;
                    }
                    Ok(())
                })?;
                if (area - f.area_m2).abs() > f.area_m2 * 1e-6 + 1e-20 {
                    return Err(err(
                        format!("triangles[{k}]"),
                        format!(
                            "铜损投影没有完全覆盖源单元，原面积 {:.6e} m²，覆盖 {:.6e} m²",
                            f.area_m2, area
                        ),
                    ));
                }
                by_layer[tri.layer] += area * f.loss_density_wpm2;
            }
            if !used.is_disjoint(&ids) {
                return Err(err(&path.name, "独立激励使用同一铜面，不能相加铜损"));
            }
            ids.extend(used);
            let mut received = 0.;
            for (l, &loss) in by_layer.iter().enumerate() {
                let expected = sol.layer_losses_w.get(&l).copied().unwrap_or(0.);
                if !nonnegative(expected) || (loss - expected).abs() > expected * 1e-6 + 1e-16 {
                    return Err(err(format!("layerLossesW.{l}"), "铜层积分与冻结损耗不一致"));
                }
                if loss > 0. {
                    let weights = watts
                        .iter()
                        .enumerate()
                        .filter(|&(k, &v)| v > 0. && self.cells[k].layer == l)
                        .map(|(k, &v)| (k, v / loss))
                        .collect();
                    self.mappings.push(Mapping {
                        source: format!("{}/{}", path.name, board.layers[l].name),
                        input_w: expected,
                        projected_w: loss,
                        weights,
                    });
                    received += loss;
                }
            }
            for (v, wall) in sol.vias.iter().zip(&mesh.barrels) {
                let [a, b] = v.layers;
                let positions = self
                    .via
                    .get(&v.id)
                    .ok_or_else(|| err(&v.id, "孔段热源未绑定到金属化孔"))?;
                if wall.id != v.id
                    || wall.layers != v.layers
                    || b >= self.z.len()
                    || a >= b
                    || !nonnegative(v.loss_w)
                    || (wall.length_m - (self.z[b] - self.z[a])).abs() > 1e-10
                {
                    return Err(err(&v.id, "孔段损耗、层或长度不匹配"));
                }
                let mut projected = 0.;
                let mut weights = BTreeMap::new();
                for l in a..b {
                    if !holes.insert((&v.id, l)) {
                        return Err(err(&v.id, "同一孔段的铜损不可重复输入"));
                    }
                    let ratio = (self.z[l + 1] - self.z[l]) / (self.z[b] - self.z[a]);
                    for &(i, w) in positions {
                        for offset in [l, l + 1] {
                            let node = self.index[offset * n + i];
                            if node == ABSENT {
                                return Err(err(&v.id, "孔段损耗缺少热网格覆盖"));
                            }
                            let fraction = 0.5 * w * ratio;
                            *weights.entry(node).or_insert(0.) += fraction;
                            watts[node] += fraction * v.loss_w;
                            projected += fraction * v.loss_w;
                        }
                    }
                }
                if (projected - v.loss_w).abs() > v.loss_w * 1e-6 {
                    return Err(err(&v.id, "孔段损耗投影不守恒"));
                }
                received += projected;
                self.mappings.push(Mapping {
                    source: format!("{}/孔/{}/{a}-{b}", path.name, v.id),
                    input_w: v.loss_w,
                    projected_w: projected,
                    weights: weights.into_iter().collect(),
                });
            }
            if (received / sol.copper_loss_w - 1.).abs() > 1e-6 {
                return Err(err(&path.name, "投影后的热源与直流总损耗不守恒"));
            }
            for (u, x) in watts.into_iter().enumerate() {
                self.net.nodes[u].power_w += x;
            }
        }
        Ok(())
    }

    fn summary(
        &self,
        grid: Estimate,
        s: ThermalState,
        t: &ThermalStudy,
        previous: Option<&Level>,
    ) -> Level {
        let mut hot_area_m2 = vec![0.; grid.layers];
        let (mut temp, mut area) = (0., 0.);
        let mut min_c = f64::INFINITY;
        let mut max_c = f64::NEG_INFINITY;
        for c in &self.cells {
            temp += c.temperature_c * c.area_m2;
            area += c.area_m2;
            min_c = min_c.min(c.temperature_c);
            max_c = max_c.max(c.temperature_c);
            if c.temperature_c >= t.threshold_c {
                hot_area_m2[c.layer] += c.area_m2;
            }
        }
        let mean_c = temp / area;
        let devices: Vec<_> = self
            .devices
            .iter()
            .zip(&t.devices)
            .map(|(p, d)| DeviceTemperature {
                reference: d.reference.clone(),
                center_m: p.center,
                layer: p.layer,
                board_c: p.board_temp(&s.temperature_c),
                case_c: p.case.map(|i| s.temperature_c[i]),
                junction_c: p.junction.map(|i| s.temperature_c[i]),
                loss_w: d.power_w,
            })
            .collect();
        let max_change_k = previous.map(|q| {
            let mut change = (mean_c - q.mean_c).abs().max((max_c - q.max_c).abs());
            for (a, b) in devices.iter().zip(&q.devices) {
                change = change.max((a.board_c - b.board_c).abs());
                for (x, y) in [(a.case_c, b.case_c), (a.junction_c, b.junction_c)] {
                    if let (Some(x), Some(y)) = (x, y) {
                        change = change.max((x - y).abs())
                    }
                }
            }
            change
        });
        Level {
            grid,
            cell_size_m: self.grid.size,
            nodes: self.net.nodes.len(),
            links: self.net.links.len(),
            material_volume_m3: self.volumes.clone(),
            iterations: s.iterations,
            input_w: s.input_w,
            boundary_w: s.boundary_w,
            residual_w: s.residual_w,
            min_c,
            max_c,
            mean_c,
            devices,
            hot_area_m2,
            max_change_k,
        }
    }
}

impl ThermalStudy {
    pub(super) fn check_temperature(&self, temp: &[f64]) -> Result<()> {
        if let Some(i) = temp.iter().position(|&x| {
            !self.copper.accepts(x)
                || !self.dielectric.accepts(x)
                || self.mask_thickness_m > 0. && !self.mask.accepts(x)
        }) {
            return Err(err(
                format!("temperatureC[{i}]"),
                format!("节点温度 {:.3} ℃ 超出材料适用区间", temp[i]),
            ));
        }
        Ok(())
    }
}

pub fn solve_board(
    board: &Board,
    study: &Study,
    sources: &[CopperLoss<'_>],
    thermal: &ThermalStudy,
    cancel: &AtomicBool,
) -> Result<ThermalResult> {
    solve_board_with(board, study, sources, thermal, cancel, |_, _, _| {})
}

pub fn solve_board_with(
    board: &Board,
    study: &Study,
    sources: &[CopperLoss<'_>],
    thermal: &ThermalStudy,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&str, usize, usize),
) -> Result<ThermalResult> {
    poll(cancel)?;
    study.validate(board)?;
    if let Some(e) = board.diagnostics.iter().find(|e| e.severity == "error") {
        return Err(e.clone());
    }
    let estimates = preview(board, thermal)?;
    if thermal.continuation.is_some() && thermal.transient.is_none() {
        return Err(err("continuation", "稳态分析不支持时间检查点"));
    }
    let mut diagnostics = vec![
        Diagnostic::new(
            "pcb.thermal.assumptions",
            "thermal",
            "采用分层等效导热与给定换热系数，阻焊开窗按焊盘并集估算，未经同板实测校准",
            "请复核热材料、封装热路、损耗来源及安装环境",
        )
        .warning(),
    ];
    if thermal.devices.iter().any(|d| {
        d.package
            .as_ref()
            .and_then(|p| p.junction_case_kpw)
            .is_none()
    }) {
        diagnostics.push(
            Diagnostic::new(
                "pcb.thermal.no_junction",
                "thermal",
                "部分器件无结壳热路，仅显示可用测点",
                "请提供对应封装热阻和热容",
            )
            .warning(),
        )
    }
    progress("geometry", 0, thermal.levels);
    let layout = Layout::new(board, study, cancel)?;
    let mut levels = vec![];
    let mut final_model = None;
    for (i, estimate) in estimates.into_iter().enumerate() {
        poll(cancel)?;
        progress("mesh", i, thermal.levels);
        let mut model = Model::build(&layout, board, thermal, i, cancel)?;
        progress("projection", i, thermal.levels);
        model.project(board, study, sources, cancel)?;
        if thermal.transient.is_some() && i + 1 == thermal.levels {
            for source in sources {
                model
                    .conductors
                    .push(reduced::Conductor::build(&model, source, study, cancel)?);
            }
        }
        progress("steady", i, thermal.levels);
        let solved = model.net.steady(cancel)?;
        thermal.check_temperature(&solved.temperature_c)?;
        model.update(&solved, thermal);
        let summary = model.summary(estimate, solved, thermal, levels.last());
        if levels
            .last()
            .is_some_and(|prev| prev.nodes >= summary.nodes)
        {
            return Err(err("edgeM", "热网格未实际加密，无法进行收敛比较"));
        }
        levels.push(summary);
        if i + 1 == thermal.levels {
            final_model = Some(model);
        }
    }
    let model = final_model.ok_or_else(|| err("levels", "缺少热网格"))?;
    let mut converged = levels
        .last()
        .and_then(|l| l.max_change_k)
        .is_some_and(|x| x <= 0.5);
    if !converged {
        diagnostics.push(
            Diagnostic::new(
                "pcb.thermal.unconverged",
                "thermal",
                "热场仅有单档或末档变化超过 0.5 K，禁用优劣排序",
                "请加密热网格并复核接触面积",
            )
            .warning(),
        );
    }
    poll(cancel)?;
    let frozen = ThermalStudy {
        continuation: None,
        ..thermal.clone()
    };
    let input_digest = crate::digest(
        &serde_json::to_vec(&(study.input_digest()?, frozen, &model.mappings))
            .map_err(|_| err("thermal", "无法生成热分析输入摘要"))?,
    );
    let transient = if let Some(profile) = &thermal.transient {
        diagnostics.push(
            Diagnostic::new(
                "pcb.thermal.drive",
                "thermal",
                if profile.feedback {
                    "双向模式按热窗迭代器件损耗和电阻，板铜采用冻结直流等电位分段降阶模型"
                } else {
                    "单向模式冻结电参数，温度不反馈到损耗和控制"
                },
                "与开关级闭环结果对比前请核对模型适用范围",
            )
            .warning(),
        );
        Some(run_profile(
            &model,
            thermal,
            study,
            profile,
            &input_digest,
            cancel,
            &mut progress,
        )?)
    } else {
        None
    };
    poll(cancel)?;
    if transient.as_ref().is_some_and(|r| !r.finished) {
        converged = false;
        diagnostics.push(
            Diagnostic::new(
                "pcb.thermal.partial",
                "thermal",
                "热循环暂停于已提交时间窗，当前仅为部分记录",
                "保留同一物理输入和检查点继续计算",
            )
            .warning(),
        )
    }
    Ok(ThermalResult {
        schema_version: 1,
        board_sha256: board.sha256.clone(),
        input_digest,
        layers: board.layers.iter().map(|l| l.name.clone()).collect(),
        levels,
        converged,
        cells: model.cells,
        mappings: model.mappings,
        transient,
        diagnostics,
    })
}
