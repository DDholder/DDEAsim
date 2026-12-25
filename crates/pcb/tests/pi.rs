use ddea_pcb::pi::*;
use std::{f64::consts::TAU, sync::atomic::AtomicBool};
static RUN: AtomicBool = AtomicBool::new(false);
fn branch(name: &str, nodes: [usize; 2], r: f64, l: f64, c: f64) -> Branch {
    Branch::series(name, nodes, r, l, c, "解析试片")
}
fn fixture(branches: Vec<Branch>) -> PdnStudy {
    PdnStudy {
        schema_version: 1,
        rail: "测试电源".into(),
        reference_plane: "夹具端".into(),
        loop_state: "固定小信号源阻抗".into(),
        bias_v: Some(12.),
        temperature_c: 25.,
        temperature_range_c: [-40., 125.],
        model_frequency_hz: [0., 200e6],
        ports: vec![PdnPort {
            name: "端口甲".into(),
            nodes: [1, 0],
            pads: ["J4.2".into(), "J4.1".into()],
        }],
        branches,
        targets: vec![TargetBand {
            frequency_hz: [1e3, 100e6],
            allowed_v: 0.05,
            delta_a: 2.,
        }],
        points_per_decade: 2,
        interconnect: None,
        max_cost: None,
        step: None,
    }
}
#[test]
fn extracted_network_keeps_mutual_impedance_and_transient_modes() {
    let mut p = fixture(vec![
        branch("电源", [2, 3], 0.01, 5e-9, 0.),
        branch("旁路", [2, 3], 0.003, 1e-9, 22e-6),
        branch("输出", [1, 0], 0.01, 1e-9, 10e-6),
    ]);
    let network = ddea_pcb::parasitics::Network {
        port_names: vec!["送".into(), "回".into()],
        frequency_hz: [0., 200e6],
        resistance_ohm: vec![vec![0.002, 0.], vec![0., 0.002]],
        inductance_h: vec![vec![8e-9, -1e-9], vec![-1e-9, 6e-9]],
        capacitance_f: vec![vec![100e-12, -10e-12], vec![-10e-12, 90e-12]],
        loss_tangent: 0.01,
        skin: vec![ddea_pcb::parasitics::FosterTerm {
            port: 0,
            pole_rad_s: 1e7,
            delta_ohm: 0.004,
        }],
    };
    p.interconnect = Some(Interconnect {
        source_digest: "a".repeat(64),
        temperature_c: p.temperature_c,
        network,
        nodes: vec![[1, 2], [3, 0]],
    });
    p.step = Some(LoadStep {
        linear_ramp: false,
        delta_a: 1.,
        rise_s: 4e-6,
        tick_s: 10e-9,
        samples: 4096,
        max_linear_a: 1.,
        recovery_band_v: 0.001,
    });
    let coarse = analyze(&p, &RUN).unwrap().step.unwrap();
    let step = p.step.as_mut().unwrap();
    step.tick_s *= 0.5;
    step.samples *= 2;
    let s = analyze(&p, &RUN).unwrap().step.unwrap();
    eprintln!(
        "10 ns 和 5 ns 对照的最大电压偏差分别为 {}、{} V",
        coarse.max_error_v, s.max_error_v
    );
    assert!(s.max_error_v < coarse.max_error_v);
    near(s.final_v, 0.014, 1e-9);
    assert!(
        s.peak_error < 0.03 && s.max_error_v < 2e-4,
        "峰值偏差 {}，最大电压偏差 {}",
        s.peak_error,
        s.max_error_v
    );
    p.temperature_c = 80.;
    assert!(p.validate().is_err());
}
#[test]
fn eka_physical_output_port_map() {
    let board = ddea_pcb::read_board(include_bytes!(
        "../../../tests/pcb/EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb"
    ))
    .unwrap();
    let p = eka_output(&board).unwrap();
    ddea_pcb::parasitics::preflight(&board, &p, &RUN).unwrap();
}
fn near(a: f64, b: f64, tol: f64) {
    assert!((a / b - 1.).abs() < tol, "得到 {a}，预期 {b}");
}
#[test]
fn v51_v53_bias_target_and_series_resonance() {
    let mut p = fixture(vec![branch("C1", [1, 0], 0.02, 10e-9, 100e-9)]);
    let r = analyze(&p, &RUN).unwrap();
    let f0 = 1. / (TAU * 1e-15_f64.sqrt());
    let minimum = r.extrema.iter().find(|x| x.min).unwrap();
    near(minimum.frequency_hz, f0, 1e-5);
    near(minimum.magnitude_ohm, 0.02, 1e-6);
    near(p.target_at(f0).unwrap(), 0.025, 1e-10);
    assert_eq!(r.violations_hz.len(), 2);
    p.branches[0].bias_curve = vec![[0., 1.], [12., 0.25], [16., 0.2]];
    let derated = analyze(&p, &RUN).unwrap();
    near(
        derated.extrema.iter().find(|x| x.min).unwrap().frequency_hz,
        2. * f0,
        1e-5,
    );
    p.bias_v = None;
    assert!(p.validate().is_err());
    p.bias_v = Some(18.);
    assert!(p.validate().is_err());
    p.bias_v = Some(10.);
    p.branches[0].mounting_h = 1e-9;
    p.branches[0].includes_mounting = true;
    assert!(p.validate().is_err());
    p.branches[0].includes_mounting = false;
    p.targets[0].frequency_hz[1] = 5e6;
    p.targets.push(TargetBand {
        frequency_hz: [5e6, 50e6],
        allowed_v: 0.1,
        delta_a: 2.,
    });
    near(p.target_at(5e6).unwrap(), 0.05, 1e-9);
    p.validate().unwrap();
    p.targets[0].delta_a = 0.;
    assert!(p.validate().is_err());
}
#[test]
fn v52_transfer_impedance_swaps_and_termination() {
    let mut p = fixture(vec![
        branch("甲", [1, 3], 0.01, 0., 0.),
        branch("乙", [2, 3], 0.01, 0., 0.),
        branch("回流", [3, 0], 0.005, 0., 0.),
    ]);
    p.ports.push(PdnPort {
        name: "端口乙".into(),
        nodes: [2, 0],
        pads: ["乙".into(), "地".into()],
    });
    let r = p.response(1e4, &RUN).unwrap();
    for (i, row) in r.z_ohm.iter().enumerate() {
        for (j, v) in row.iter().enumerate() {
            near(v.re, if i == j { 0.015 } else { 0.005 }, 1e-10);
        }
    }
    p.branches.push(branch("负载", [2, 0], 0.035, 0., 0.));
    let r = p.response(1e4, &RUN).unwrap();
    near(r.z_ohm[0][0].re, 0.0145, 1e-10);
    near(r.z_ohm[0][1].re, 0.0035, 1e-10);
    p.ports.swap(0, 1);
    let r2 = p.response(1e4, &RUN).unwrap();
    near(r2.z_ohm[1][1].re, r.z_ohm[0][0].re, 1e-12);
    p.ports[0].nodes = [2, 2];
    assert!(p.validate().is_err());
}
#[test]
fn v54_ideal_pole_and_lossy_peak_compare_independent_dense_scan() {
    let mut p = fixture(vec![
        branch("甲", [1, 0], 0., 1e-9, 1e-5),
        branch("乙", [1, 0], 0., 1e-9, 1e-7),
    ]);
    let pole = ((1e5_f64 + 1e7) / 2e-9).sqrt() / TAU;
    let ideal = analyze(&p, &RUN).unwrap();
    assert!(
        ideal
            .unbounded_hz
            .iter()
            .any(|f| (f / pole - 1.).abs() < 1e-5)
    );
    for b in &mut p.branches {
        b.resistance_ohm = 0.001;
    }
    let result = analyze(&p, &RUN).unwrap();
    let peak = result
        .extrema
        .iter()
        .filter(|x| !x.min)
        .max_by(|a, b| a.magnitude_ohm.total_cmp(&b.magnitude_ohm))
        .unwrap();
    let mut max = (0., 0.);
    for i in 0..=20000 {
        let f = pole * (0.9 + i as f64 * 1e-5);
        let w = TAU * f;
        let a = w * 1e-9 - 1e5 / w;
        let b = w * 1e-9 - 1e7 / w;
        let mag = ((a * a + 1e-6) * (b * b + 1e-6) / ((a + b).powi(2) + 4e-6)).sqrt();
        if mag > max.1 {
            max = (f, mag);
        }
    }
    near(peak.frequency_hz, max.0, 0.001);
    near(peak.magnitude_ohm, max.1, 0.001);
    assert!(result.unbounded_hz.is_empty());
}
#[test]
fn v55_budget_tie_and_enumeration() {
    let mut p = fixture(vec![branch("基线", [1, 0], 0.05, 0., 0.)]);
    p.targets[0].frequency_hz = [1e6, 2e6];
    for name in ["甲", "乙", "丙"] {
        let mut b = branch(name, [1, 0], 0.01, 0., 1e-4);
        b.optional_cost = Some(1.);
        b.tolerance = 0.1;
        p.branches.push(b);
    }
    p.max_cost = Some(1.);
    let result = analyze(&p, &RUN).unwrap();
    assert_eq!(result.candidates.len(), 8);
    for (mask, c) in result.candidates.iter().enumerate() {
        assert_eq!(c.feasible, mask.count_ones() == 1);
        near(c.cost + 1., mask.count_ones() as f64 + 1., 1e-10);
    }
    assert_eq!(result.optimal_masks, [1, 2, 4]);
    p.max_cost = Some(0.);
    assert!(analyze(&p, &RUN).unwrap().optimal_masks.is_empty());
    assert_eq!(
        analyze(&p, &AtomicBool::new(true)).unwrap_err().code,
        "pcb.cancelled"
    );
}
#[test]
fn v56_parallel_rc_and_frequency_crosscheck() {
    let mut p = fixture(vec![
        branch("电阻", [1, 0], 0.1, 0., 0.),
        branch("电容", [1, 0], 0., 0., 100e-6),
    ]);
    p.step = Some(LoadStep {
        linear_ramp: false,
        delta_a: 1.,
        rise_s: 0.,
        tick_s: 50e-9,
        samples: 4096,
        max_linear_a: 1.,
        recovery_band_v: 0.001,
    });
    let r = analyze(&p, &RUN).unwrap().step.unwrap();
    near(r.drop_v[200], 0.1 * (1. - (-1.0_f64).exp()), 0.01);
    near(r.convolution_v[200], r.drop_v[200], 0.01);
    near(r.final_v, 0.1, 1e-10);
    assert!(r.settled && r.peak_error < 0.03 && r.recovery_error.unwrap() < 0.03);
    p.step.as_mut().unwrap().linear_ramp = true;
    p.step.as_mut().unwrap().rise_s = 2e-6;
    let r = analyze(&p, &RUN).unwrap().step.unwrap();
    assert!(r.max_error_v < 0.001 && r.peak_error < 0.03);
    p.step.as_mut().unwrap().delta_a = 2.;
    assert!(p.validate().is_err());
}
