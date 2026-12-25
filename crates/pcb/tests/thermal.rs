//! 定向验证 PCB-T08 至 T11 和 T16 至 T19。参考值不参与原板场解。
use ddea_pcb::{thermal::*, *};
use std::{fs, path::Path, sync::atomic::AtomicBool};

static RUN: AtomicBool = AtomicBool::new(false);
fn load(id: &str) -> (Study, Board) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pcb/studies");
    let s: Study =
        serde_json::from_slice(&fs::read(root.join(format!("{id}.json"))).unwrap()).unwrap();
    let b = read_board(&fs::read(root.join(&s.board_path)).unwrap()).unwrap();
    (s, b)
}
fn close(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "实测 {a}，预期 {b}，容差 {tol}");
}
fn node(initial_c: f64, power_w: f64, capacity_jpk: f64) -> Node {
    Node {
        initial_c,
        power_w,
        capacity_jpk,
    }
}
fn flow(node: usize, name: &str, temperature_c: f64, conductance_wpk: Option<f64>) -> Boundary {
    Boundary {
        name: name.into(),
        node,
        temperature_c,
        conductance_wpk,
    }
}
fn link(a: usize, b: usize, conductance_wpk: f64) -> Link {
    Link {
        nodes: [a, b],
        conductance_wpk,
    }
}

#[test]
fn t08_resistance_convection_and_package() {
    let mut net = Network {
        nodes: vec![node(25., 1., 1.), node(25., 0., 1.)],
        links: vec![link(0, 1, 1. / 10.)],
        boundaries: vec![flow(1, "冷端", 25., None)],
    };
    let s = net.steady(&RUN).unwrap();
    close(s.temperature_c[0], 35., 1e-10);
    close(s.boundary_w["冷端"], 1., 1e-10);
    net.nodes[0].power_w = 3.;
    net.links[0].conductance_wpk = 1. / 2.;
    net.boundaries[0].temperature_c = 40.;
    close(net.steady(&RUN).unwrap().temperature_c[0], 46., 1e-10);
    net.nodes.truncate(1);
    net.nodes[0].power_w = 1.;
    net.links.clear();
    for (h, expected) in [(10., 35.), (20., 30.)] {
        net.boundaries = vec![flow(0, "对流", 25., Some(h * 0.01))];
        close(net.steady(&RUN).unwrap().temperature_c[0], expected, 1e-10);
    }
    net.boundaries.push(net.boundaries[0].clone());
    assert!(net.steady(&RUN).unwrap_err().message.contains("冲突"));
    net.boundaries.clear();
    assert!(net.steady(&RUN).unwrap_err().message.contains("绝热"));
}
#[test]
fn t09_parallel_barrels() {
    let g = via_conductance(1.6e-3, 0.3e-3, 20e-6, 400.).unwrap();
    close(1. / g, 198.9437, 1e-4);
    let mut net = Network {
        nodes: vec![node(25., 1., 1.), node(25., 0., 1.)],
        links: vec![],
        boundaries: vec![flow(1, "下层", 25., None)],
    };
    for n in 1..=2 {
        net.links.push(link(0, 1, g));
        close(
            net.steady(&RUN).unwrap().temperature_c[0] - 25.,
            198.9437 / n as f64,
            1e-4,
        );
    }
    net.links.push(link(0, 1, 0.1));
    close(
        net.steady(&RUN).unwrap().temperature_c[0] - 25.,
        1. / (2. * g + 0.1),
        1e-8,
    );
    net.links.drain(0..2);
    close(net.steady(&RUN).unwrap().temperature_c[0] - 25., 10., 1e-8);
    assert!(via_conductance(0., 1., 1., 1.).is_err());
}

#[test]
fn t10_nafems_p18_t4() {
    // 节点控制体，边界节点侧长减半，E 点坐标 (0.6, 0.2) m。
    let mut temps = vec![];
    for d in [50usize, 100, 200] {
        let (nx, ny) = (d * 3 / 5, d);
        let mut net = Network::default();
        let idx = |x: usize, y: usize| y * (nx + 1) + x;
        let step = 1. / d as f64;
        for y in 0..=ny {
            for x in 0..=nx {
                let i = idx(x, y);
                let ax = if x == 0 || x == nx { 0.5 } else { 1. };
                let ay = if y == 0 || y == ny { 0.5 } else { 1. };
                net.nodes.push(node(0., 0., 1.));
                if x > 0 {
                    net.links.push(link(i, i - 1, 52. * 0.05 * ay))
                }
                if y > 0 {
                    net.links.push(link(i, i - nx - 1, 52. * 0.05 * ax))
                }
                if x == nx {
                    net.boundaries
                        .push(flow(i, "右边", 0., Some(750. * 0.05 * ay * step)))
                }
                if y == ny {
                    net.boundaries
                        .push(flow(i, "上边", 0., Some(750. * 0.05 * ax * step)))
                }
                if y == 0 {
                    net.boundaries.push(flow(i, "下边", 100., None))
                }
            }
        }
        let s = net.steady(&RUN).unwrap();
        let t = s.temperature_c[idx(nx, d / 5)];
        println!(
            "T4 网格 {nx}×{ny}，E 点 {t:.6} ℃，热流残差 {:.6e} W",
            s.residual_w
        );
        assert!(s.boundary_w["下边"] < 0. && s.residual_w.abs() <= 1e-4);
        temps.push(t);
    }
    close(temps[2], 18.3, 0.5);
    close(temps[1], temps[2], 0.5);
}

#[test]
fn t10_mismatched_mesh_conservation_and_rejection() {
    let (s, b) = load("t01");
    let p = prepare(&s, &b, &RUN).unwrap();
    let mut mesh = p.mesh(0, 1, &RUN).unwrap();
    let solution = p.solve(0, &mesh, &RUN).unwrap().solution;
    let t = ThermalStudy {
        edge_m: 0.00373,
        copper: ThermalMaterial {
            range_c: [-50., 250.],
            ..ThermalStudy::default().copper
        },
        ..ThermalStudy::default()
    };
    let run = |m: &Mesh| {
        solve_board(
            &b,
            &s,
            &[CopperLoss {
                path: 0,
                mesh: m,
                solution: &solution,
            }],
            &t,
            &RUN,
        )
        .map_err(Box::new)
    };
    let field = run(&mesh).unwrap();
    for level in &field.levels {
        close(level.input_w, 0.4914285714, 1e-8);
        close(level.boundary_w.values().sum(), level.input_w, 1e-8);
        close(
            level.mean_c,
            25. + level.input_w / (20. * 0.05 * 0.005),
            1e-6,
        );
        close(level.hot_area_m2[0], 0.05 * 0.005, 1e-10);
    }
    assert!(field.converged);
    let src = || CopperLoss {
        path: 0,
        mesh: &mesh,
        solution: &solution,
    };
    assert!(
        solve_board(&b, &s, &[src(), src()], &t, &RUN)
            .unwrap_err()
            .message
            .contains("重复")
    );
    mesh.nodes[0] = [1., 1.];
    assert!(run(&mesh).is_err());
}

#[test]
fn v19_validation_and_controls() {
    let (s, b) = load("v09");
    let mut t = ThermalStudy {
        edge_m: 0.002,
        levels: 1,
        ..ThermalStudy::default()
    };
    let r = |v: &ThermalStudy| solve_board(&b, &s, &[], v, &RUN).map_err(Box::new);
    let mut input = serde_json::to_value(&t).unwrap();
    input["copper"]["throughWpmk"] = serde_json::json!(-1);
    let bad = serde_json::from_value(input).unwrap();
    assert_eq!(
        r(&bad).unwrap_err().object.as_deref(),
        Some("copper.throughWpmk")
    );
    let value = serde_json::to_string(&t).unwrap();
    assert_eq!(serde_json::from_str::<ThermalStudy>(&value).unwrap(), t);
    assert!(serde_json::from_str::<ThermalStudy>(&value.replace("edgeM", "edgeMm")).is_err());
    let solved = r(&t).unwrap();
    assert!(solved.levels[0].material_volume_m3["barrel"] > 0.);
    assert!(
        solved
            .cells
            .iter()
            .any(|c| c.layer == 3 && c.copper_area_m2 > 0.)
    );
    assert_eq!(
        solve_board(&b, &s, &[], &t, &AtomicBool::new(true))
            .unwrap_err()
            .code,
        "pcb.cancelled"
    );
    t.contacts.push(Contact {
        name: "支撑".into(),
        layer: "F.Cu".into(),
        min_m: [0.5, 0.5],
        max_m: [0.51, 0.51],
        boundary: ContactBoundary::Sink {
            contact_kpw: 1.,
            ambient_kpw: 10.,
            capacity_jpk: 1.,
        },
    });
    assert!(r(&t).unwrap_err().message.contains("悬空"));
}

#[test]
fn t11_eka_real_board_and_thermal_paths() {
    let (s, b) = load("t04-gnd-a");
    let mut t = ThermalStudy::eka(false, false);
    let first = solve_board(&b, &s, &[], &t, &RUN).unwrap();
    assert_eq!(first.layers.len(), 4);
    assert_eq!(first.levels.len(), 3);
    let a = first.levels.last().unwrap();
    assert!(
        a.devices
            .iter()
            .any(|p| p.reference == "Q101" && p.junction_c.unwrap() > p.case_c.unwrap())
    );
    for x in &first.levels {
        println!(
            "EKA，{} 节点，最高板温 {:.6} ℃，平均 {:.6} ℃，变化 {:?} K，残差 {:.4e} W",
            x.nodes, x.max_c, x.mean_c, x.max_change_k, x.residual_w
        );
        close(x.input_w, 2.92, 1e-9);
        close(x.boundary_w.values().sum(), x.input_w, 1e-6);
    }
    t.top_h_wpm2k = 20.;
    t.bottom_h_wpm2k = 20.;
    let second = solve_board(&b, &s, &[], &t, &RUN).unwrap();
    assert!(second.levels.last().unwrap().max_c < a.max_c);
    assert_ne!(first.input_digest, second.input_digest);
    t.devices[0].package = None;
    t.levels = 1;
    let c = solve_board(&b, &s, &[], &t, &RUN).unwrap();
    assert!(c.levels[0].devices[0].case_c.is_none() && c.levels[0].devices[0].junction_c.is_none());
}

#[test]
fn t11_real_eka_copper_transfer() {
    let (s, b) = load("t04-gnd-a");
    // 使用带孔铜的实际电气网格验证三角面与孔段的全部能量。始终从原板独立求解。
    let p = prepare(&s, &b, &RUN).unwrap();
    let m = p.mesh(0, 0, &RUN).unwrap();
    let sol = p.solve(0, &m, &RUN).unwrap().solution;
    let mut t = ThermalStudy::eka(true, true);
    let profile = t.transient.as_mut().unwrap();
    profile.windows = vec![LoadWindow {
        start_s: 0.,
        end_s: 0.02,
        load_a: 8.,
        ambient_c: Some(25.),
    }];
    profile.frame_times_s = vec![0., 0.02];
    profile.max_step_s = 0.01;
    let src = [CopperLoss {
        path: 0,
        mesh: &m,
        solution: &sol,
    }];
    let field = solve_board(&b, &s, &src, &t, &RUN).unwrap();
    let row = field.transient.as_ref().unwrap().history.last().unwrap();
    let electrical = row.electrical.as_ref().unwrap();
    let r = electrical.resistance_ohm[&s.paths[0].name];
    assert!(r > sol.resistance_ohm);
    close(row.device_w["copper"], 64. * r, 1e-9);
    let amps = electrical.phase_current_a.unwrap();
    close(amps[0] + amps[1], 8., 1e-9);
    for level in field.levels {
        println!(
            "EKA 含回流路径，单元 {}，板温峰值 {:.5} ℃，末档变化 {:?} K",
            level.nodes, level.max_c, level.max_change_k
        );
        close(level.input_w, 2.92 + sol.copper_loss_w, 1e-9);
    }
    assert!(field.converged);
}

#[test]
fn t16_heat_capacity_single_pole_and_cooling() {
    let isolated = Network {
        nodes: vec![node(25., 1., 2.), node(25., 1., 2.)],
        links: vec![link(0, 1, 1.)],
        boundaries: vec![],
    };
    for t in isolated.step(&[25., 25.], 10., &RUN).unwrap().temperature_c {
        close(t, 30., 0.05)
    }
    let mut net = Network {
        nodes: vec![node(25., 2., 4.)],
        links: vec![],
        boundaries: vec![flow(0, "对流", 25., Some(0.2))],
    };
    let mut t = net.initial();
    for i in 1..=200 {
        t = net.step(&t, 0.1, &RUN).unwrap().temperature_c;
        let z = (t[0] - 25.) / 2.;
        let exact = 5. * (1. - (-(i as f64) * 0.1 / 20.).exp());
        assert!((z / exact - 1.).abs() <= 0.01);
    }
    close(t[0], 31.3212, 0.1);
    close(net.steady(&RUN).unwrap().temperature_c[0], 35., 0.01);
    net.nodes[0].power_w = 0.;
    let hot = t[0];
    for _ in 0..200 {
        t = net.step(&t, 0.1, &RUN).unwrap().temperature_c;
    }
    close((t[0] - 25.) / (hot - 25.), (-1f64).exp(), 0.01);
    net.nodes[0].capacity_jpk = 0.;
    assert!(net.step(&t, 1., &RUN).is_err());
}

#[test]
fn t17_nafems_p18_t3() {
    // 逐一加密空间、时间。固定横截面积不影响温度。
    let run = |n: usize, steps: usize| {
        let (dx, dt) = (0.1 / n as f64, 32. / steps as f64);
        let mut net = Network::default();
        for i in 0..=n {
            let weight = if i == 0 || i == n { 0.5 } else { 1. };
            net.nodes.push(node(0., 0., weight * dx * 7200. * 440.5));
            if i > 0 {
                net.links.push(link(i - 1, i, 35. / dx))
            }
        }
        net.boundaries = vec![flow(0, "A", 0., None), flow(n, "B", 0., None)];
        let mut t = net.initial();
        for j in 1..=steps {
            net.boundaries[1].temperature_c =
                100. * (std::f64::consts::PI * (j as f64 * dt) / 40.).sin();
            t = net.step(&t, dt, &RUN).unwrap().temperature_c;
        }
        println!(
            "T3，{n} 段，{steps} 步，第 32 s 温度为 {:.6} ℃",
            t[n * 4 / 5]
        );
        t[n * 4 / 5]
    };
    let space = [25, 50, 100].map(|n| run(n, 800));
    let time = [400, 800, 1600].map(|m| run(100, m));
    close(space[2], space[1], 0.2);
    close(time[2], time[1], 0.2);
    close(time[2], 36.60, 0.5);
}

#[test]
fn v43_window_edges_and_v44_interpolation() {
    let mut p = [
        ContinuousLoss {
            start_s: 0.,
            end_s: 0.007,
            power_w: 2.,
        },
        ContinuousLoss {
            start_s: 0.007,
            end_s: 0.01,
            power_w: 2.,
        },
    ];
    let events = [SwitchingEvent {
        sequence: 15,
        time_s: 0.005,
        energy_j: 0.001,
    }];
    let cuts = [0., 0.005, 0.01];
    let bins = bin_losses(&p, &events, &cuts, false).unwrap();
    close(bins[0].energy_j + bins[1].energy_j, 0.021, 1e-12);
    assert_eq!(bins[0].events, vec![15]);
    assert!(bins[1].events.is_empty());
    assert!(bin_losses(&p, &events, &cuts, true).is_err());
    p[1].start_s = 0.006;
    assert!(bin_losses(&p, &events, &cuts, false).is_err());
    p[1].start_s = 0.008;
    assert!(bin_losses(&p, &events, &cuts, false).is_err());
    let table = LossTable {
        temperature_c: vec![25., 75.],
        current_a: vec![5., 10.],
        power_w: vec![vec![0.25, 1.], vec![0.30, 1.2]],
    };
    close(table.interpolate(50., 10.).unwrap() / 100., 0.011, 1e-12);
    close(table.interpolate(50., 7.5).unwrap(), 0.6875, 1e-12);
    close(table.interpolate(75., 10.).unwrap(), 1.2, 1e-12);
    assert!(table.interpolate(20., 5.).is_err());
}

struct Resistor {
    alpha: f64,
}
impl ElectricalDriver for Resistor {
    fn identity(&self) -> &str {
        "试片：10 mΩ，参考温度 25 ℃"
    }
    fn initial(&self) -> serde_json::Value {
        serde_json::json!(0)
    }
    fn trial(&self, trial: ThermalTrial<'_>, _: &AtomicBool) -> Result<TrialPower, Diagnostic> {
        let t = trial.temperature_c.map_or(25., |v| v[0]);
        let power = trial.load_a.powi(2) * 0.01 * (1. + self.alpha * (t - 25.));
        Ok(TrialPower {
            node_w: vec![power],
            device_w: std::collections::BTreeMap::from([("R".into(), power)]),
            candidate: serde_json::json!(trial.committed.as_u64().unwrap() + 1),
        })
    }
}

#[test]
fn t18_iteration_rollback_checkpoint_and_runaway() {
    let driver = Resistor { alpha: 0.004 };
    let mut profile = TransientStudy::eka(true);
    profile.windows = vec![LoadWindow {
        start_s: 0.,
        end_s: 300.,
        load_a: 10.,
        ambient_c: None,
    }];
    let net = Network {
        nodes: vec![node(25., 0., 1.)],
        links: vec![],
        boundaries: vec![flow(0, "对流", 25., Some(0.1))],
    };
    let mut sim = Electrothermal::new(&net, &profile, &driver, 30., &RUN).unwrap();
    let init = sim.checkpoint().clone();
    let full = sim.run_until(300., &RUN, |_, _, _| {}).unwrap();
    close(full.peak_c - 25., 10.4166667, 0.05);
    close(
        current_driven_rise(10., 0.01, 10., 0.004).unwrap(),
        10.4166667,
        1e-6,
    );
    assert!(current_driven_rise(50., 0.01, 10., 0.004).is_err());
    assert_eq!(
        full.checkpoint.committed.as_u64(),
        Some(full.history.len() as u64)
    );
    assert!(full.rejected_steps > 0);
    sim.restore(&init).unwrap();
    let first = sim.run_until(60., &RUN, |_, _, _| {}).unwrap();
    let saved = serde_json::to_vec(&first.checkpoint).unwrap();
    let mut resumed = Electrothermal::new(&net, &profile, &driver, 30., &RUN).unwrap();
    resumed
        .restore(&serde_json::from_slice(&saved).unwrap())
        .unwrap();
    let again = resumed.run_until(300., &RUN, |_, _, _| {}).unwrap();
    assert_eq!(full.checkpoint.checksum, again.checkpoint.checksum);
    let mut bad = first.checkpoint.clone();
    bad.temperature_c[0] += 1.;
    assert!(resumed.restore(&bad).is_err());
    let mut changed = profile.clone();
    changed.windows[0].load_a = 11.;
    assert!(
        Electrothermal::new(&net, &changed, &driver, 30., &RUN)
            .unwrap()
            .restore(&first.checkpoint)
            .is_err()
    );
    changed.max_iterations = 1;
    let mut failed = Electrothermal::new(&net, &changed, &driver, 30., &RUN).unwrap();
    assert!(failed.run_until(300., &RUN, |_, _, _| {}).is_err());
    assert_eq!(failed.checkpoint().sequence, 0);
    assert_eq!(failed.checkpoint().committed, serde_json::json!(0));
}

#[test]
fn t19_eka_cycle_feedback_and_zero_coefficients() {
    let (s, b) = load("t04-gnd-a");
    let mut t = ThermalStudy::eka(true, false);
    t.levels = 1;
    t.edge_m = 0.005;
    let sample = |t: &ThermalStudy| {
        solve_board(&b, &s, &[], t, &RUN)
            .unwrap()
            .transient
            .unwrap()
    };
    let one = sample(&t);
    t.transient.as_mut().unwrap().feedback = true;
    let coupled = sample(&t);
    assert!(coupled.peak_c > one.peak_c);
    assert_eq!(coupled.frames.len(), 7);
    for row in &coupled.history {
        assert!(row.residual_j.abs() <= 1e-6 + row.energy_j * 1e-3)
    }
    let mut finer = t.clone();
    finer.transient.as_mut().unwrap().max_step_s *= 0.5;
    let fine = sample(&finer);
    println!(
        "EKA 瞬态单向 {:.4} ℃，反馈 {:.4} ℃，减半步长 {:.4} ℃，{} 次提交，{} 次拒步，能量 {:.4} J",
        one.peak_c,
        coupled.peak_c,
        fine.peak_c,
        coupled.history.len(),
        coupled.rejected_steps,
        coupled.checkpoint.energy_j
    );
    close(fine.peak_c, coupled.peak_c, 0.5);
    close(
        fine.checkpoint.energy_j / coupled.checkpoint.energy_j,
        1.,
        0.01,
    );
    for d in &mut t.devices {
        d.coefficient_per_k = Some(0.);
    }
    let no = sample(&t);
    close(no.peak_c, one.peak_c, 0.05);
    assert_eq!(no.checkpoint.temperature_c, one.checkpoint.temperature_c);
    t.devices[0].coefficient_per_k = None;
    assert!(solve_board(&b, &s, &[], &t, &RUN).is_err());
}

#[test]
fn t19_eka_full_profile() {
    let (s, b) = load("t04-gnd-a");
    let thermal = ThermalStudy::eka(true, true);
    let mut percent = 0;
    let field = solve_board_with(&b, &s, &[], &thermal, &RUN, |phase, done, total| {
        if phase == "transient" && done * 10 / total > percent {
            percent = done * 10 / total;
            println!("T19 全板热循环进度 {}%", percent * 10);
        }
    })
    .unwrap();
    assert!(field.converged);
    let trace = field.transient.unwrap();
    assert_eq!(trace.frames.len(), 7);
    for frame in trace.frames {
        assert_eq!(frame.temperature_c.len(), field.cells.len());
        let peak = frame
            .temperature_c
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        println!(
            "T19 完整热场，时刻 {} s，板温峰值 {peak:.6} ℃",
            frame.time_s
        );
    }
    let last = trace.checkpoint;
    println!(
        "T19 最高温度 {:.6} ℃，时刻 {} s，热量 {:.6} J，储热 {:.6} J，散热 {:.6} J，{} 步",
        trace.peak_c, trace.peak_s, last.energy_j, last.stored_j, last.out_j, last.sequence
    );
    assert!(trace.peak_s <= 180. && trace.peak_s > 60.);
    close(last.time_s, 300., 1e-9);
    close(
        last.energy_j,
        last.stored_j + last.out_j,
        last.energy_j * 0.001,
    );
}

#[test]
fn v26_hot_area_and_window_contacts() {
    let (s, b) = load("t01");
    let mut t = ThermalStudy {
        levels: 1,
        edge_m: 0.005,
        top_h_wpm2k: 0.,
        bottom_h_wpm2k: 0.,
        ..ThermalStudy::default()
    };
    for (i, c) in [30., 50.].into_iter().enumerate() {
        t.contacts.push(Contact {
            name: format!("定温区{i}"),
            layer: "F.Cu".into(),
            min_m: [0.025 * i as f64, 0.],
            max_m: [0.025 * (i + 1) as f64, 0.005],
            boundary: ContactBoundary::Fixed { temperature_c: c },
        })
    }
    let r = solve_board(&b, &s, &[], &t, &RUN).unwrap();
    close(r.levels[0].hot_area_m2[0] / (0.05 * 0.005), 0.5, 1e-6);
    close(r.levels[0].mean_c, 40., 1e-8);
    assert_eq!(r.cells.len(), 10);
    t.contacts[1].min_m[0] = 0.02;
    assert!(
        solve_board(&b, &s, &[], &t, &RUN)
            .unwrap_err()
            .message
            .contains("重叠")
    );
}

#[test]
fn v47_board_resume_rejects_modified_assumptions() {
    let (s, b) = load("t04-gnd-a");
    let mut t = ThermalStudy::eka(true, true);
    t.levels = 1;
    t.edge_m = 0.008;
    let full = solve_board(&b, &s, &[], &t, &RUN).unwrap();
    t.continuation = Some(Continuation {
        resume: None,
        stop_s: Some(60.),
    });
    let prefix = solve_board(&b, &s, &[], &t, &RUN).unwrap();
    assert_eq!(full.input_digest, prefix.input_digest);
    let cold = prefix.transient.unwrap();
    assert!(!cold.finished);
    t.continuation = Some(Continuation {
        resume: Some(cold.checkpoint),
        stop_s: None,
    });
    let tail = solve_board(&b, &s, &[], &t, &RUN)
        .unwrap()
        .transient
        .unwrap();
    assert!(tail.finished);
    assert_eq!(
        tail.checkpoint.checksum,
        full.transient.unwrap().checkpoint.checksum
    );
    t.devices[0].power_w += 0.01;
    assert_eq!(
        solve_board(&b, &s, &[], &t, &RUN)
            .unwrap_err()
            .object
            .as_deref(),
        Some("checkpoint")
    );
}

#[test]
fn v43_board_committed_energy_and_switching_indices() {
    let (s, b) = load("t04-gnd-a");
    let mut t = ThermalStudy::eka(true, false);
    t.levels = 1;
    t.edge_m = 0.007;
    t.devices.truncate(1);
    t.transient.as_mut().unwrap().phase_drive = None;
    let p = t.transient.as_mut().unwrap();
    p.windows = vec![LoadWindow {
        start_s: 0.,
        end_s: 0.01,
        load_a: 1.,
        ambient_c: None,
    }];
    p.frame_times_s = vec![0., 0.005, 0.01];
    p.max_step_s = 0.003;
    p.tolerance_k = 0.5;
    p.committed_losses.insert(
        "Q101".into(),
        CommittedTrace {
            run_id: "已提交电气试片".into(),
            input_digest: digest(b"t14"),
            includes_switching: false,
            continuous: vec![ContinuousLoss {
                start_s: 0.,
                end_s: 0.01,
                power_w: 2.,
            }],
            events: vec![SwitchingEvent {
                time_s: 0.005,
                energy_j: 0.001,
                sequence: 5,
            }],
        },
    );
    let result = solve_board(&b, &s, &[], &t, &RUN)
        .unwrap()
        .transient
        .unwrap();
    close(result.checkpoint.energy_j, 0.021, 1e-10);
    let pulses: Vec<_> = result
        .history
        .iter()
        .flat_map(|h| h.events.values().flatten())
        .copied()
        .collect();
    assert_eq!(pulses, vec![5]);
    t.transient.as_mut().unwrap().feedback = true;
    assert!(solve_board(&b, &s, &[], &t, &RUN).is_err());
}

#[test]
fn v48_event_peaks_and_overshoot_duration() {
    let driver = Resistor { alpha: 0. };
    let mut profile = TransientStudy::eka(false);
    let hits = [
        (0., 0.05, 0.),
        (0.05, 0.055, 10.),
        (0.055, 0.09, 0.),
        (0.09, 0.105, 10.),
        (0.105, 0.13, 0.),
    ];
    profile.windows = hits
        .into_iter()
        .map(|(start_s, end_s, load_a)| LoadWindow {
            start_s,
            end_s,
            load_a,
            ambient_c: None,
        })
        .collect();
    profile.max_step_s = 0.0002;
    profile.min_step_s = 1e-8;
    profile.frame_times_s = vec![0., 0.13];
    profile.tolerance_k = 0.005;
    let net = Network {
        nodes: vec![node(25., 0., 0.001)],
        links: vec![],
        boundaries: vec![flow(0, "对流", 25., Some(1.))],
    };
    let mut sim = Electrothermal::new(&net, &profile, &driver, 25.5, &RUN).unwrap();
    let tr = sim.run_until(0.13, &RUN, |_, _, _| {}).unwrap();
    let segments = tr
        .history
        .windows(2)
        .filter(|w| w[0].max_c <= 25.5 && w[1].max_c > 25.5)
        .count();
    assert_eq!(segments, 2);
    close(tr.peak_c, 26., 1e-4);
    close(tr.peak_s, 0.105, 1e-8);
    close(tr.overshoot_s, 0.020, profile.max_step_s);
    assert!(tr.frames.iter().all(|f| f.temperature_c[0] < 25.5));
}
#[test]
fn demo_settings_match_committed_fixtures() {
    for (bytes, on) in [
        (include_str!("../../../tests/pcb/thermal/t11.json"), false),
        (include_str!("../../../tests/pcb/thermal/t19.json"), true),
    ] {
        let json: serde_json::Value = serde_json::from_str(bytes).unwrap();
        assert_eq!(json["kind"], "thermal");
        let settings: ThermalStudy = serde_json::from_value(json["settings"].clone()).unwrap();
        assert_eq!(settings, ThermalStudy::eka(on, on));
    }
}

#[test]
fn t18_copper_current_redistribution() {
    // 分成等宽冷、热两道的长铜条。沿宽度各一半等温，由并联解析式核对新电流和总热量。
    let (s, b) = load("t01");
    let job = prepare(&s, &b, &RUN).unwrap();
    let mesh = job.mesh(0, 0, &RUN).unwrap();
    let sol = job.solve(0, &mesh, &RUN).unwrap().solution;
    let source = CopperLoss {
        path: 0,
        mesh: &mesh,
        solution: &sol,
    };
    let mut profile = TransientStudy::eka(true);
    profile.phase_drive = None;
    profile.copper_coefficient_per_k = Some(0.004);
    profile.initial_c = 20.;
    profile.windows = vec![LoadWindow {
        start_s: 0.,
        end_s: 1.,
        load_a: 10.,
        ambient_c: None,
    }];
    profile.frame_times_s = vec![0., 1.];
    let mut t = ThermalStudy {
        levels: 1,
        edge_m: 0.0025,
        transient: Some(profile),
        ..ThermalStudy::default()
    };
    for (i, deg_c) in [20., 45.].into_iter().enumerate() {
        t.contacts.push(Contact {
            name: format!("热端{i}"),
            layer: "F.Cu".into(),
            min_m: [0., 0.0025 * i as f64],
            max_m: [0.05, 0.0025 * (i + 1) as f64],
            boundary: ContactBoundary::Fixed {
                temperature_c: deg_c,
            },
        })
    }
    let run = solve_board(&b, &s, &[source], &t, &RUN)
        .unwrap()
        .transient
        .unwrap();
    let hot = run.history[0].electrical.as_ref().unwrap().resistance_ohm[&s.paths[0].name];
    let analytic = sol.resistance_ohm * 2. / (1. + 1. / 1.1);
    close(hot, analytic, 1e-10);
    close(run.checkpoint.energy_j, analytic * 100., 1e-8);
}

#[test]
fn v46_asymmetric_legs_solve_from_same_committed_state() {
    let (s, b) = load("t04-gnd-a");
    let mut t = ThermalStudy::eka(true, false);
    t.levels = 1;
    t.edge_m = 0.008;
    let profile = t.transient.as_mut().unwrap();
    for part in &mut profile.phase_drive.as_mut().unwrap().legs[0] {
        part.resistance_ohm *= 2.;
    }
    profile.windows.truncate(1);
    profile.frame_times_s = vec![0., 60.];
    let trace = solve_board(&b, &s, &[], &t, &RUN)
        .unwrap()
        .transient
        .unwrap();
    let cell = trace.history.last().unwrap().electrical.as_ref().unwrap();
    let currents = cell.phase_current_a.unwrap();
    close(currents[0], 2. / 3., 1e-9);
    close(currents[1], 4. / 3., 1e-9);
    assert_eq!(cell.cycles, 15_000_000);
    assert_eq!(trace.checkpoint.committed["cycles"], 15_000_000);
}
