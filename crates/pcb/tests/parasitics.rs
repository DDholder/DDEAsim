use ddea_pcb::{parasitics::*, *};
use std::{f64::consts::TAU, fs, path::Path, sync::atomic::AtomicBool};
static RUN: AtomicBool = AtomicBool::new(false);

#[test]
fn t12_return_plane() {
    let (mut board, mut study) = plate();
    let mil = 25.4e-6;
    let mm = |x: f64| x * mil;
    let rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
        vec![
            [mm(x0), mm(y0)],
            [mm(x1), mm(y0)],
            [mm(x1), mm(y1)],
            [mm(x0), mm(y1)],
        ]
    };
    board.layers[0].thickness_m = Some(mil);
    board.layers[1].thickness_m = Some(1.2 * mil);
    board.layers[1].z_m = Some(1.5 * mil);
    board.outline = vec![rect(-10., -10., 1010., 1010.)];
    board.copper[0].polygon = [
        [0., 196.],
        [804., 196.],
        [804., 800.],
        [796., 800.],
        [796., 204.],
        [0., 204.],
    ]
    .map(|p| p.map(mm))
    .to_vec();
    board.copper[3].polygon = rect(0., 0., 1000., 1000.);
    // 原始线端与网格节点用同中心的有限电极表示，底面接点取参考平面网格间距的一半。
    for (i, poly) in [
        (1, rect(0., 196., 0.1, 204.)),
        (2, rect(796., 799.9, 804., 800.)),
        (4, rect(0., 187.5, 12.5, 212.5)),
        (5, rect(787.5, 787.5, 812.5, 812.5)),
    ] {
        board.copper[i].pad.as_mut().unwrap().center =
            [0, 1].map(|k| (poly[0][k] + poly[2][k]) / 2.);
        board.copper[i].polygon = poly;
    }
    study.material.resistivity_ohm_m = 1. / 5.8e7;
    study.mesh.edge_m = 1.5e-3;
    study.frequencies_hz = vec![0., 0.1, 1e3, 1e4, 1e5, 1e6];
    study.skin_effect = false;
    let result = extract(&board, &study, &RUN).unwrap();
    let fh = serde_json::from_str::<serde_json::Value>(include_str!(
        "../../../tests/pcb/parasitics/fasthenry.json"
    ))
    .unwrap();
    let reference = &fh["plane"][0];
    let f = reference[0].as_f64().unwrap();
    let actual: Complex = result
        .model
        .impedance(f)
        .unwrap()
        .into_iter()
        .flatten()
        .sum();
    let target_l = reference[2].as_f64().unwrap() / (TAU * f);
    println!(
        "带平面试件 R={} Ω L={} nH，参考 {} nH",
        actual.re,
        actual.im / (TAU * f) * 1e9,
        target_l * 1e9
    );
    assert!((actual.re / reference[1].as_f64().unwrap() - 1.).abs() <= 0.05);
    assert!((actual.im / (TAU * f) / target_l - 1.).abs() <= 0.05);
    assert!(result.model.impedance(1e19).is_err());
}

fn twin() -> Network {
    Network {
        port_names: vec!["供端".into(), "回端".into()],
        frequency_hz: [0., 1e8],
        resistance_ohm: vec![vec![5e-3, 0.], vec![0., 8e-3]],
        inductance_h: vec![vec![10e-9, 4e-9], vec![4e-9, 15e-9]],
        capacitance_f: vec![vec![40e-12, -10e-12], vec![-10e-12, 30e-12]],
        skin: vec![],
        loss_tangent: 0.,
    }
}

#[test]
fn v30_dc_resistance_limit() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pcb/studies");
    for (name, expected) in [
        ("t01", 1.72e-8 * 0.05 / (0.005 * 35e-6)),
        ("t02", 0.235303019039),
    ] {
        let study: Study =
            serde_json::from_slice(&fs::read(dir.join(format!("{name}.json"))).unwrap()).unwrap();
        let board = read_board(&fs::read(dir.join(&study.board_path)).unwrap()).unwrap();
        let v = dc_limit(&board, &study, &RUN).unwrap();
        assert!((v[0] / expected - 1.).abs() < 0.01);
    }
}

#[test]
fn v31_signed_mutual_and_uniform_square() {
    let ideal = twin();
    assert!((ideal.loop_inductance(&[1., -1.]).unwrap() - 17e-9).abs() < 1e-18);
    assert!((ideal.loop_inductance(&[1., 1.]).unwrap() - 33e-9).abs() < 1e-18);
    let corners = [[0., 0.], [1e-3, 0.], [1e-3, 1e-3], [0., 1e-3], [0., 1e-5]];
    let mut segments: Vec<_> = corners
        .windows(2)
        .map(|p| RectangularBar {
            start_m: p[0],
            end_m: p[1],
            width_m: 0.0002,
            thickness_m: 0.0001,
            center_z_m: 0.,
        })
        .collect();
    let points = serde_json::from_str::<serde_json::Value>(include_str!(
        "../../../tests/pcb/parasitics/t12.json"
    ))
    .unwrap();
    let fh = serde_json::from_str::<serde_json::Value>(include_str!(
        "../../../tests/pcb/parasitics/fasthenry.json"
    ))
    .unwrap();
    assert_eq!(fh["square"].as_array().unwrap().len(), 5);
    for h in [50e-6, 25e-6, 12.5e-6] {
        let model = uniform_bars(&segments, 1. / 5.8e7, h, 1e8, &RUN).unwrap();
        let l = model.loop_inductance(&[1.; 4]).unwrap();
        println!("投影边长 {} µm，方环电感 {} nH", h * 1e6, l * 1e9);
        for row in points["points"]
            .as_array()
            .unwrap()
            .iter()
            .chain(fh["square"].as_array().unwrap())
        {
            let f = row[0].as_f64().unwrap();
            let z: Complex = model.impedance(f).unwrap().into_iter().flatten().sum();
            assert!((z.re / row[1].as_f64().unwrap() - 1.).abs() < 0.05);
            assert!((z.im / row[2].as_f64().unwrap() - 1.).abs() < 0.05);
        }
        segments[0].start_m = corners[1];
        segments[0].end_m = corners[0];
        let reversed = uniform_bars(&segments, 1. / 5.8e7, h, 1e8, &RUN).unwrap();
        for i in 0..4 {
            let sign = if i == 0 { 1. } else { -1. };
            assert!((model.inductance_h[i][0] - sign * reversed.inductance_h[i][0]).abs() < 1e-18);
        }
        segments[0].start_m = corners[0];
        segments[0].end_m = corners[1];
    }
}

fn plate() -> (Board, ParasiticStudy) {
    let mut board = Board {
        version: "20241229".into(),
        sha256: digest(b"t13.plate"),
        thickness_m: Some(170e-6),
        layers: vec![],
        outline: vec![vec![
            [-1e-3, -1e-3],
            [11e-3, -1e-3],
            [11e-3, 11e-3],
            [-1e-3, 11e-3],
        ]],
        copper: vec![],
        holes: vec![],
        ties: vec![],
        diagnostics: vec![],
        footprints: 4,
        zones: 2,
    };
    let mut paths = vec![];
    for (layer, role) in ["positive", "return"].into_iter().enumerate() {
        let name = ["F.Cu", "B.Cu"][layer];
        let net = ["VIN", "GND"][layer];
        board.layers.push(Layer {
            name: name.into(),
            z_m: Some(135e-6 * layer as f64),
            thickness_m: Some(35e-6),
        });
        for (k, (x0, x1)) in [(0., 10e-3), (0., 0.25e-3), (9.75e-3, 10e-3)]
            .into_iter()
            .enumerate()
        {
            let id = format!("{net}_{k}");
            let pad = (k > 0).then(|| Pad {
                reference: id.clone(),
                pin: "1".into(),
                center: [(x0 + x1) * 0.5, 0.005],
                schematic_path: Some(format!("/sheet/{id}")),
            });
            board.copper.push(Copper {
                id,
                net: net.into(),
                layer,
                kind: if k > 0 { "pad" } else { "zone" }.into(),
                polygon: vec![[x0, 0.], [x1, 0.], [x1, 0.01], [x0, 0.01]],
                pad,
            });
        }
        let pad = |n: usize| {
            vec![Port {
                reference: format!("{net}_{n}"),
                pin: "1".into(),
                layer: name.into(),
                id: None,
            }]
        };
        paths.push(Conductor {
            name: net.into(),
            net: net.into(),
            role: role.into(),
            inlet: pad(1 + layer),
            outlet: pad(2 - layer),
        });
    }
    let study = ParasiticStudy {
        schema_version: 1,
        board_sha256: board.sha256.clone(),
        material: Material {
            resistivity_ohm_m: 1.72e-8,
            temperature_c: 20.,
            source: "试片指定材料".into(),
            thickness_m: Default::default(),
            z_m: Default::default(),
            plating_m: None,
            diameter_kind: None,
            via_plating_m: Default::default(),
        },
        dielectric_source: "无边缘场介质试片".into(),
        relative_permittivity: 4.,
        loss_tangent: 0.,
        conductors: paths,
        reference_net: "GND".into(),
        mesh: MeshSettings {
            edge_m: 1e-3,
            levels: 3,
            max_triangles: 100000,
            tolerance: 1e-10,
            max_iterations: 10000,
        },
        frequencies_hz: vec![0., 1e4, 1e5, 1e6, 1e7, 1e8],
        reference_ohm: 50.,
        skin_effect: true,
    };
    (board, study)
}

#[test]
fn v29_preflight_and_cancel() {
    let (b, s) = plate();
    let mut bad = s.clone();
    bad.conductors[1].outlet = bad.conductors[0].outlet.clone();
    assert!(preflight(&b, &bad, &RUN).is_err());
    let mut bad = s.clone();
    bad.reference_net.clear();
    assert!(preflight(&b, &bad, &RUN).is_err());
    let mut bad = s.clone();
    bad.dielectric_source.clear();
    assert!(preflight(&b, &bad, &RUN).is_err());
    let mut bad = s.clone();
    bad.relative_permittivity = 0.;
    assert!(preflight(&b, &bad, &RUN).is_err());
    let mut bad = s.clone();
    bad.mesh.edge_m = 1e-12;
    assert!(preflight(&b, &bad, &RUN).is_err());
    let mut bad = s.clone();
    bad.frequencies_hz.push(1e12);
    assert!(preflight(&b, &bad, &RUN).is_err());
    let cancel = AtomicBool::new(false);
    let error = extract_with_progress(&b, &s, &cancel, |i, _, _| {
        if i == 2 {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    })
    .unwrap_err();
    assert_eq!(error.code, "pcb.cancelled");
}

#[test]
fn v32_plate_and_v35_ownership() {
    let (b, s) = plate();
    let result = extract(&b, &s, &RUN).unwrap();
    let network = &result.model;
    let c = 35.4167512512e-12;
    let panel: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/pcb/parasitics/t13.json")).unwrap();
    let independent = panel["capacitanceF"][2].as_f64().unwrap();
    assert!((network.capacitance_f[0][0] / independent - 1.).abs() < 0.05);
    assert!((independent / panel["capacitanceF"][1].as_f64().unwrap() - 1.).abs() < 0.005);
    assert_eq!(result.capacitance_cells.len(), 1);
    assert!((network.capacitance_f[0][0] / c - 1.).abs() < 0.01);
    assert!((network.capacitance_f[0][1] / c + 1.).abs() < 0.01);
    let (charges, energy) = network.electric_energy(&[10., 0.]).unwrap();
    assert!(charges.iter().sum::<f64>().abs() < 1e-18);
    assert!((energy / (c * 50.) - 1.).abs() < 0.01);
    assert_eq!(energy, network.electric_energy(&[0., 10.]).unwrap().1);
    for p in &result.sweep {
        assert!(p.z_ohm[0][0].re >= network.resistance_ohm[0][0] * 0.999);
    }
    assert!(
        result.converged,
        "{:?}",
        result.levels.last().unwrap().change
    );
    result.check_for_use().unwrap();
    let pins = result
        .ports
        .iter()
        .enumerate()
        .map(|(i, p)| PortBinding {
            name: p.name.clone(),
            inlet_ids: vec![p.inlet[0].port.id.clone().unwrap()],
            outlet_ids: vec![p.outlet[0].port.id.clone().unwrap()],
            nodes: [format!("a{i}"), format!("b{i}")],
        })
        .collect();
    let mut plan = MergePlan {
        model_digest: result.model_digest.clone(),
        board_sha256: b.sha256,
        reference_node: "0".into(),
        circuit_nodes: ["a0", "a1", "b0", "b1", "0"].map(String::from).to_vec(),
        pins,
        branches: vec![
            Branch {
                id: "Cpad".into(),
                kind: "C".into(),
                nodes: ["a0".into(), "a1".into()],
                value_si: Some(8e-12),
                source: "手工估计".into(),
                ownership: "board".into(),
                action: "replace".into(),
                covered_ports: vec![0, 1],
            },
            Branch {
                id: "Rpackage".into(),
                kind: "R".into(),
                nodes: ["b0".into(), "b1".into()],
                value_si: Some(1e-3),
                source: "封装".into(),
                ownership: "package".into(),
                action: "keep".into(),
                covered_ports: vec![],
            },
        ],
    };
    let out = merge(&result, &plan).unwrap();
    assert_eq!(out.replaced[0].id, "Cpad");
    assert_eq!(out.retained[0].id, "Rpackage");
    assert!(out.spice.contains("Xpcb a0 b0 a1 b1 0 DDEA_PCB"));
    plan.branches[1].action = "replace".into();
    assert!(merge(&result, &plan).is_err());
    let mut changed = result.clone();
    changed.model.inductance_h[0][0] *= 2.;
    assert!(changed.check_for_use().is_err());
}

fn line(z: f64, delay_s: f64, hz: f64) -> ComplexMatrix {
    let (s, c) = (TAU * delay_s * hz).sin_cos();
    let d = Complex::new(2. * c, s * (z / 50. + 50. / z));
    let reflection = Complex::new(0., s * (z / 50. - 50. / z)) / d;
    let transfer = 2. / d;
    vec![vec![reflection, transfer], vec![transfer, reflection]]
}
fn worst(a: &ComplexMatrix, b: &ComplexMatrix) -> f64 {
    a.iter()
        .flatten()
        .zip(b.iter().flatten())
        .map(|(a, b)| (a - b).norm())
        .fold(0., f64::max)
}
#[test]
fn v33_beatty_deembedding_and_normalization() {
    let mut sweep = vec![];
    for i in 1..=1000 {
        let f = i as f64 * 10e6;
        let connector = line(53.2, 50e-12, f);
        let fixture = line(51., 90e-12, f);
        let left = cascade(&connector, &fixture).unwrap();
        let right = cascade(&fixture, &connector).unwrap();
        let feed = line(50., 120e-12, f);
        let wide = line(25., 130e-12, f);
        let dut = cascade(&cascade(&feed, &wide).unwrap(), &feed).unwrap();
        let measured = cascade(&cascade(&left, &dut).unwrap(), &right).unwrap();
        let restored = deembed(&measured, &left, &right).unwrap();
        assert!(worst(&dut, &restored) < 1e-10);
        sweep.push(FrequencyPoint {
            frequency_hz: f,
            z_ohm: vec![],
            s: restored,
        });
    }
    let exported = touchstone(&sweep, 50.).unwrap();
    assert_eq!(exported.lines().count(), 1001);
    let f = FrequencyPoint {
        frequency_hz: 1e5,
        s: vec![
            vec![Complex::new(1., 0.), Complex::new(2., 0.)],
            vec![Complex::new(3., 0.), Complex::new(4., 0.)],
        ],
        z_ohm: vec![],
    };
    let exported = touchstone(&[f], 50.).unwrap();
    let v: Vec<f64> = exported
        .lines()
        .nth(1)
        .unwrap()
        .split_whitespace()
        .map(|x| x.parse().unwrap())
        .collect();
    assert_eq!(v, vec![1e5, 1., 0., 3., 0., 2., 0., 4., 0.]);
    for p in twin().sweep(&[1e4, 1e6, 1e8], 50., &RUN).unwrap() {
        let z = s_to_z(&p.s, 50.).unwrap();
        assert!(worst(&z, &p.z_ohm) < 1e-12);
        let other = z_to_s(&z, 75.).unwrap();
        assert!(worst(&s_to_z(&other, 75.).unwrap(), &z) < 1e-12);
    }
    let open = vec![vec![Complex::new(1., 0.)]];
    assert!(s_to_z(&open, 50.).is_err());
    assert!(deembed(&open, &open, &open).is_err());
    assert!(twin().impedance(1e9).is_err());
}

#[test]
fn v34_proof_and_out_of_sample() {
    let mut model = twin();
    let hz: Vec<_> = (0..=40).map(|i| 10f64.powf(4. + i as f64 / 10.)).collect();
    model.loss_tangent = 0.02;
    for j in 1..=16 {
        model.skin.push(FosterTerm {
            port: 0,
            delta_ohm: 1e-3,
            pole_rad_s: (j * j) as f64 * 1e7,
        });
    }
    let (reduced, q) = model.reduce(&hz, 50., &RUN).unwrap();
    assert!(q.positive_real && q.relative_asymmetry < 1e-6 && q.reduced);
    assert!(q.max_magnitude_error <= 0.03 && q.max_phase_error_deg <= 3.);
    assert!(q.held_out_hz.len() * 5 >= hz.len());
    assert!(reduced.skin.len() < model.skin.len());
    assert!(reduced.to_spice().unwrap().contains("Rdie"));
    for bad in 0..6 {
        let mut x = model.clone();
        match bad {
            0 => x.resistance_ohm[0][0] = -1e-3,
            1 => x.skin[0].pole_rad_s = -1.,
            2 => x.inductance_h[1][0] = 1.,
            3 => {
                x.inductance_h[0][1] = 2e-8;
                x.inductance_h[1][0] = 2e-8;
            }
            4 => x.capacitance_f[0][0] = 1e-12,
            _ => x.loss_tangent = -0.1,
        }
        assert!(x.sweep(&hz, 50., &RUN).is_err());
    }
}

#[test]
fn v33_ieee370_known_fixture() {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Reference {
        hz: f64,
        dut: ComplexMatrix,
        fixture_left: ComplexMatrix,
        fixture_right: ComplexMatrix,
        cascade: ComplexMatrix,
        two_x_thru: ComplexMatrix,
    }
    let reference: Vec<Reference> =
        serde_json::from_str(include_str!("../../../tests/pcb/parasitics/beatty.json")).unwrap();
    assert_eq!(reference.len(), 10);
    for p in reference {
        let restored = deembed(&p.cascade, &p.fixture_left, &p.fixture_right).unwrap();
        let measured =
            cascade(&cascade(&p.fixture_left, &p.dut).unwrap(), &p.fixture_right).unwrap();
        assert!(worst(&restored, &p.dut) < 0.01, "{} Hz 去嵌未通过", p.hz);
        assert!(worst(&measured, &p.cascade) < 0.01);
        let fixture = cascade(&p.fixture_left, &p.fixture_right).unwrap();
        assert!(worst(&fixture, &p.two_x_thru) > 0.001);
    }
}

#[test]
fn v36_analytic_edge_and_window() {
    use switching::*;
    for (henry, drop) in [(20e-9, 100.), (5e-9, 25.)] {
        let calc = inductive_voltage(henry, 0., 5., 1e-9).unwrap();
        let reverse = inductive_voltage(henry, 5., 0., 1e-9).unwrap();
        assert!((calc / drop - 1.).abs() < 0.01);
        assert_eq!(calc, -reverse);
    }
    let t = [0., 40e-9, 120e-9, 200e-9];
    let energy1 = energy(&t, &[10.; 4], &[2.; 4], [25e-9, 125e-9]).unwrap();
    assert!((energy1 / 2e-6 - 1.).abs() < 0.01);
    assert_eq!(
        energy(&t, &[10.; 4], &[-2.; 4], [25e-9, 125e-9]).unwrap(),
        -energy1
    );
    assert!(energy(&t, &[10.; 4], &[2.; 4], [25e-9, 201e-9]).is_err());
    assert!(energy(&t, &[10.; 4], &[2.; 2], [25e-9, 125e-9]).is_err());
    assert!(
        energy(
            &[0., 40e-9, 40e-9, 150e-9],
            &[10.; 4],
            &[2.; 4],
            [25e-9, 125e-9]
        )
        .is_err()
    );
    let mut c = eka_dpt();
    c.gap_s = c.after_s;
    assert!(c.validate().is_err());
}
