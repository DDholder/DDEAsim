use ddea_pcb::{
    Barrel, Mesh,
    dc::{Solution, rectangular_mesh, solve, unknown_count},
};
use std::sync::atomic::AtomicBool;

const RHO: f64 = 1.72e-8;
const THICKNESS: f64 = 35e-6;

fn strip(nx: usize, ny: usize) -> Mesh {
    rectangular_mesh(0.05, 0.005, THICKNESS, nx, ny, &AtomicBool::new(false)).unwrap()
}

fn run(m: &Mesh, current: f64) -> Solution {
    let s = solve(m, RHO, current, 1e-10, 20_000, &AtomicBool::new(false)).unwrap();
    assert!(s.current_error <= 1e-6 && s.residual <= 1e-10 && s.power_error <= 1e-4);
    assert!((s.inlet_current_a - current).abs() <= 1e-6 * current);
    assert!((s.outlet_current_a + current).abs() <= 1e-6 * current);
    assert_eq!(s.fields.len(), m.triangles.len());
    assert_eq!(
        s.unknowns,
        unknown_count(m, &AtomicBool::new(false)).unwrap()
    );
    assert_eq!(s.potential_v.len(), m.nodes.len());
    assert_eq!(s.vias.len(), m.barrels.len());
    s
}

fn near(value: f64, expected: f64) {
    assert!(
        (value - expected).abs() <= 1e-6 * expected.abs() + 1e-14,
        "实测 {value:e}，期望 {expected:e}"
    );
}

fn strip_resistance() -> f64 {
    RHO * 0.05 / (THICKNESS * 0.005)
}

fn check_uniform(s: &Solution, current: f64) {
    let r = strip_resistance();
    near(s.resistance_ohm, r);
    near(s.voltage_drop_v, r * current.abs());
    near(s.copper_loss_w, r * current * current);
    near(s.layer_losses_w[&0], s.copper_loss_w);
    let j = current / (THICKNESS * 0.005);
    for f in &s.fields {
        near(f.current_density_apm2[0], j);
        assert!(f.current_density_apm2[1].abs() < 1e-6 * j.abs());
        near(f.loss_density_wpm2, THICKNESS * RHO * j * j);
    }
}

#[test]
fn v06_t01_uniform_scaling_winding_and_reversal() {
    for n in [1, 2, 4] {
        let mut m = strip(10 * n, n);
        for t in m.triangles.iter_mut().step_by(2) {
            t.nodes.swap(0, 1);
        }
        let a = run(&m, 10.0);
        check_uniform(&a, 10.0);
        check_uniform(&run(&m, 5.0), 5.0);
        std::mem::swap(&mut m.inlet, &mut m.outlet);
        let b = run(&m, 10.0);
        check_uniform(&b, -10.0);
        for (v, w) in a.potential_v.iter().zip(&b.potential_v) {
            near(v + w, a.voltage_drop_v);
        }
        for t in &mut m.triangles {
            t.thickness_m *= 2.0;
        }
        near(run(&m, 10.0).resistance_ohm, strip_resistance() * 0.5);
    }
}

#[test]
fn nonuniform_obtuse_mesh_preserves_linear_field_and_reproducibility() {
    // 每行向相反方向错位，形成钝角三角形和狭长单元。外边界、端口不动。
    let mut mesh = strip(80, 8);
    let h = 0.005 / 8.0;
    for (i, p) in mesh.nodes.iter_mut().enumerate() {
        let (col, row) = (i % 81, i / 81);
        if col != 0 && col != 80 {
            p[0] += if (col + row) % 2 == 0 {
                0.38 * h
            } else {
                -0.38 * h
            };
        }
        if row != 0 && row != 8 {
            p[1] += if row % 2 == 0 { 0.28 * h } else { -0.28 * h };
        }
    }
    let solution = run(&mesh, 10.0);
    check_uniform(&solution, 10.0);
    assert_eq!(
        serde_json::to_vec(&solution).unwrap(),
        serde_json::to_vec(&run(&mesh, 10.0)).unwrap()
    );
}

#[test]
fn v07_neck_flux_and_spreading_resistance() {
    // 0.5 mm 方格，中央 20 列只保留 4 行。在缩颈中央的格内截面独立积分。
    let mut mesh = strip(100, 10);
    mesh.triangles.retain(|t| {
        let min = *t.nodes.iter().min().unwrap();
        !(40..60).contains(&(min % 101)) || (3..7).contains(&(min / 101))
    });
    let mut used = vec![false; mesh.nodes.len()];
    for t in &mesh.triangles {
        for &i in &t.nodes {
            used[i] = true;
        }
    }
    let mut remap = vec![0; mesh.nodes.len()];
    let mut nodes = Vec::new();
    for (i, &p) in mesh.nodes.iter().enumerate() {
        if used[i] {
            remap[i] = nodes.len();
            nodes.push(p);
        }
    }
    for t in &mut mesh.triangles {
        t.nodes = t.nodes.map(|i| remap[i]);
    }
    for i in mesh.inlet.iter_mut().chain(&mut mesh.outlet) {
        *i = remap[*i];
    }
    mesh.nodes = nodes;
    let s = run(&mesh, 10.0);
    let mut count = 0;
    let mut sum = 0.0;
    for (t, f) in mesh.triangles.iter().zip(&s.fields) {
        let left = t
            .nodes
            .into_iter()
            .map(|i| mesh.nodes[i][0])
            .fold(f64::INFINITY, f64::min);
        if (left - 0.025).abs() < 1e-10 {
            count += 1;
            sum += f.current_density_apm2[0];
        }
    }
    assert_eq!(count, 8);
    let reference = 10.0 / (THICKNESS * 0.002);
    assert!((sum / 8.0 / reference - 1.0).abs() < 0.01);
    let lower_bound = RHO / THICKNESS * (0.04 / 0.005 + 0.01 / 0.002);
    assert!(s.resistance_ohm > lower_bound && s.copper_loss_w > 100.0 * strip_resistance());
}

fn barrel(id: &str, nodes: [usize; 2], diameter_m: f64) -> Barrel {
    Barrel {
        id: id.into(),
        nodes,
        layers: [0, 1],
        length_m: 1.6e-3,
        diameter_m,
        plating_m: 20e-6,
    }
}

fn via_resistance() -> f64 {
    // 由外径和内径独立计算金属横截面积。
    RHO * 1.6e-3 / (std::f64::consts::PI * ((170e-6_f64).powi(2) - (150e-6_f64).powi(2)))
}

#[test]
fn v08_identical_and_unequal_parallel_barrels() {
    let mut m = Mesh {
        nodes: vec![[0.0, 0.0]; 2],
        inlet: vec![0],
        outlet: vec![1],
        barrels: vec![barrel("V1", [0, 1], 0.3e-3), barrel("V2", [0, 1], 0.3e-3)],
        ..Mesh::default()
    };
    let r = via_resistance();
    let eq = run(&m, 10.0);
    near(eq.resistance_ohm, r / 2.0);
    near(eq.voltage_drop_v, 5.0 * r);
    near(eq.copper_loss_w, 50.0 * r);
    for via in &eq.vias {
        near(via.current_a, 5.0);
        near(via.resistance_ohm, r);
        near(via.loss_w, 25.0 * r);
    }
    m.barrels[1].diameter_m = 0.14e-3;
    let un = run(&m, 10.0);
    near(un.vias[0].current_a, 20.0 / 3.0);
    near(un.vias[1].current_a, 10.0 / 3.0);
    std::mem::swap(&mut m.inlet, &mut m.outlet);
    near(run(&m, 10.0).vias[0].current_a, -20.0 / 3.0);
}

#[test]
fn v09_two_copper_layers_and_parallel_barrels() {
    for n in [1, 2, 4] {
        let mut m = strip(10 * n, n);
        let count = m.nodes.len();
        m.nodes.extend_from_within(..);
        m.triangles.extend_from_within(..);
        let half = m.triangles.len() / 2;
        for t in &mut m.triangles[half..] {
            t.layer = 1;
            t.nodes = t.nodes.map(|j| j + count);
        }
        let end = m.outlet[0];
        m.equipotential.push(m.outlet.clone());
        m.equipotential
            .push(m.outlet.iter().map(|i| i + count).collect());
        m.outlet = m.inlet.iter().map(|i| i + count).collect();
        m.barrels = vec![
            barrel("V1", [end, end + count], 0.3e-3),
            barrel("V2", [end, end + count], 0.3e-3),
        ];
        let s = run(&m, 10.0);
        let r = 2.0 * strip_resistance() + via_resistance() / 2.0;
        near(s.resistance_ohm, r);
        near(s.voltage_drop_v, r * 10.0);
        near(s.copper_loss_w, r * 100.0);
        near(s.layer_losses_w[&0], 100.0 * strip_resistance());
        near(s.layer_losses_w[&1], 100.0 * strip_resistance());
        near(s.vias[0].current_a, 5.0);
        near(s.vias[1].current_a, 5.0);
    }
}

#[test]
fn v09_inner_clearance_and_unloaded_barrel() {
    let mut m = Mesh {
        nodes: vec![[0.0, 0.0]; 3],
        inlet: vec![0],
        outlet: vec![1],
        barrels: vec![barrel("V1", [0, 1], 0.3e-3), barrel("V1", [1, 2], 0.3e-3)],
        ..Mesh::default()
    };
    m.barrels[0].length_m = 0.2e-3;
    m.barrels[1].length_m = 1.4e-3;
    m.barrels[1].layers = [1, 3];
    let s = run(&m, 10.0);
    near(s.vias[0].current_a, 10.0);
    assert!(s.vias[1].current_a.abs() <= 1e-6);
    near(s.vias[0].resistance_ohm, via_resistance() / 8.0);
    near(s.vias[1].resistance_ohm, via_resistance() * 7.0 / 8.0);
}

#[test]
fn v11_rejects_floating_islands_early_stop_bad_contacts_and_bad_geometry() {
    let mut m = strip(30, 3);
    let cancel = AtomicBool::new(false);
    let code = |m: &Mesh| solve(m, RHO, 10.0, 1e-10, 100, &cancel).unwrap_err().code;
    assert_eq!(
        solve(&m, RHO, 10.0, 1e-10, 1, &cancel).unwrap_err().code,
        "pcb.dc.residual"
    );
    assert_eq!(
        solve(&m, RHO, 10.0, 1e-10, 100, &AtomicBool::new(true))
            .unwrap_err()
            .code,
        "pcb.cancelled"
    );
    for a in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            solve(&m, RHO, a, 1e-10, 100, &cancel).unwrap_err().code,
            "pcb.dc.invalid_input"
        );
    }
    m.nodes.push([1.0, 2.0]);
    assert_eq!(code(&m), "pcb.dc.singular");
    m.nodes.pop();
    m.equipotential.push(vec![m.inlet[0], m.outlet[0]]);
    assert_eq!(code(&m), "pcb.dc.overlap");
    m.equipotential.clear();
    m.triangles[0].nodes = [0, 0, 0];
    assert_eq!(code(&m), "pcb.dc.invalid_mesh");
    m.triangles[0].nodes = [0, 1, usize::MAX];
    assert_eq!(code(&m), "pcb.dc.invalid_mesh");
    assert!(rectangular_mesh(1.0, 1.0, 1.0, usize::MAX, 2, &cancel).is_err());
}

#[test]
#[ignore = "仅在 Release 下显式运行 20 万三角形求解与结果写出测试"]
fn v15_large_strip() {
    let mesh = strip(1000, 100);
    let dir = tempfile::tempdir().unwrap();
    let start = std::time::Instant::now();
    let solution = run(&mesh, 10.0);
    let path = dir.path().join("solution.json");
    let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    serde_json::to_writer(&mut file, &solution).unwrap();
    std::io::Write::flush(&mut file).unwrap();
    let elapsed = start.elapsed();
    println!(
        "三角形数 {}，自由度 {}，迭代 {} 次，残差 {:.6e}，电流误差 {:.6e}，功率误差 {:.6e}，写出 {} 字节，耗时 {:.3} s",
        mesh.triangles.len(),
        solution.unknowns,
        solution.iterations,
        solution.residual,
        solution.current_error,
        solution.power_error,
        std::fs::metadata(&path).unwrap().len(),
        elapsed.as_secs_f64()
    );
    check_uniform(&solution, 10.0);
    assert!(elapsed.as_secs_f64() <= 60.0);
}

#[test]
#[ignore = "仅在 Release 下显式运行 20 万三角形中途取消测试"]
fn v15_running_cancel() {
    use std::{
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };
    let mesh = strip(1000, 100);
    let cancel = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let signal = scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(150));
            let mark = Instant::now();
            cancel.store(true, Ordering::Relaxed);
            mark
        });
        let result = solve(&mesh, RHO, 10.0, 1e-10, 20_000, &cancel);
        let stopped = Instant::now();
        let mark = signal.join().unwrap();
        assert_eq!(result.unwrap_err().code, "pcb.cancelled");
        let elapsed = stopped.duration_since(mark);
        println!("取消响应耗时 {:.3} ms", elapsed.as_secs_f64() * 1000.0);
        assert!(elapsed <= Duration::from_secs(5));
    });
}
