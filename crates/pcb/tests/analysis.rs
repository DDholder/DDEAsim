use ddea_pcb::*;
use std::{fs, path::Path, sync::atomic::AtomicBool};

static RUN: AtomicBool = AtomicBool::new(false);

fn load(id: &str) -> (Study, Board) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pcb/studies");
    let study: Study =
        serde_json::from_slice(&fs::read(root.join(format!("{id}.json"))).unwrap()).unwrap();
    let board = read_board(&fs::read(root.join(&study.board_path)).unwrap()).unwrap();
    (study, board)
}

fn levels(s: &Study, b: &Board) -> Vec<Analysis> {
    let job = prepare(s, b, &RUN).unwrap();
    let mut data = vec![];
    for i in 0..s.mesh.levels {
        let m = job.mesh(0, i, &RUN).unwrap();
        assert!(m.triangles.iter().all(|t| !t.sources.is_empty()
            && t.sources.iter().all(|idx| b.copper[*idx].layer == t.layer)));
        let a = job.solve(0, &m, &RUN).unwrap();
        let x = &a.solution;
        println!(
            "{} 第 {} 档，单元 {}，面积 {:.8} mm²，压降 {:.12} V，损耗 {:.12} W，残差 {:.4e}，电流误差 {:.4e}，功率误差 {:.4e}，迭代 {} 次",
            s.paths[0].name,
            i + 1,
            a.stats.triangles,
            a.stats.area_m2 * 1e6,
            x.voltage_drop_v,
            x.copper_loss_w,
            x.residual,
            x.current_error,
            x.power_error,
            x.iterations
        );
        assert!(
            x.residual <= 1e-8
                && x.current_error <= 1e-6
                && x.power_error <= 1e-4
                && a.stats.min_quality > 0.
        );
        if let Some(prev) = data.last() {
            let c = compare_levels(prev, &a, s.paths[0].current_a).unwrap();
            println!(
                "相邻档变化 {:.5}%、{:.5}%，超差项 {}，最大孔电流变化 {:.7} A",
                100. * c.voltage_change / x.voltage_drop_v,
                100. * c.loss_change / x.copper_loss_w,
                c.diagnostics.len(),
                c.via_changes.iter().copied().fold(0., f64::max)
            );
            if i == 2 {
                assert!(c.passed, "{:?}", c.diagnostics.first());
            }
        }
        data.push(a);
    }
    data
}
fn near(a: f64, b: f64) {
    assert!((a / b - 1.).abs() <= 0.01, "实测 {a}，预期 {b}");
}

#[test]
fn t01_polarity_scaling_and_material() {
    let (mut s, b) = load("t01");
    for (current, t, reverse) in [
        (10., 35e-6, false),
        (10., 35e-6, true),
        (5., 35e-6, false),
        (10., 70e-6, false),
    ] {
        let p = &mut s.paths[0];
        p.current_a = current;
        if (p.inlet.pin == "2") != reverse {
            std::mem::swap(&mut p.inlet, &mut p.outlet);
        }
        s.material.thickness_m.insert("F.Cu".into(), t);
        let r = 1.72e-8 * 0.05 / (0.005 * t);
        for a in levels(&s, &b) {
            near(a.solution.voltage_drop_v, r * current);
            near(a.solution.resistance_ohm, r);
            near(a.solution.copper_loss_w, r * current * current);
            near(
                a.section_apm2[0],
                if reverse { -current } else { current } / (0.005 * t),
            );
            assert!(!compare_levels(&a, &a, current).unwrap().passed);
        }
    }
}
#[test]
fn v07_neck() {
    let (s, b) = load("v07");
    let result = levels(&s, &b);
    let f = result.last().unwrap();
    assert!(f.solution.resistance_ohm > 1.72e-8 * (0.04 / 0.005 + 0.01 / 0.002) / 35e-6);
    near(f.section_apm2[0], 10. / (0.002 * 35e-6));
}
#[test]
fn t02_real_pads() {
    let (mut s, b) = load("t02");
    let p = &mut s.paths[0];
    p.probes.push([p.inlet.clone(), p.outlet.clone()]);
    let result = levels(&s, &b);
    for a in &result {
        near(a.probe_v[0], a.solution.voltage_drop_v);
    }
    assert!((0.23..=0.25).contains(&result.last().unwrap().solution.voltage_drop_v));
}
#[test]
fn v02_window_and_v05_thermal() {
    for (name, expected) in [("v02", 96.), ("v05", 42.2)] {
        let (s, b) = load(name);
        for a in levels(&s, &b) {
            assert!((a.stats.area_m2 * 1e6 - expected).abs() < 0.001);
        }
    }
}
#[test]
fn v09_four_layer() {
    let (s, b) = load("v09");
    for a in levels(&s, &b) {
        let vias = a.solution.vias;
        assert_eq!(vias.len(), 2);
        for (v, (pair, length)) in vias.iter().zip([([0, 1], 0.0002), ([1, 3], 0.0014)]) {
            assert_eq!(v.layers, pair);
            near(
                v.resistance_ohm,
                1.72e-8 * length / (std::f64::consts::PI * 20e-6 * 0.00032),
            );
        }
        assert!((vias[0].current_a - 10.).abs() <= 1e-5 && vias[1].current_a.abs() <= 1e-6);
    }
}
#[test]
fn v03_v04_bad_inputs() {
    let (s, b) = load("v09");
    let check = |s: &Study, b: &Board| match prepare(s, b, &RUN) {
        Ok(job) => job.mesh(0, 0, &RUN).unwrap_err(),
        Err(d) => d,
    };
    let mut bad = s.clone();
    bad.material.plating_m = None;
    assert_eq!(check(&bad, &b).code, "pcb.study.invalid");
    bad = s.clone();
    bad.material.diameter_kind = None;
    assert_eq!(check(&bad, &b).code, "pcb.study.invalid");
    bad = s.clone();
    bad.temperature_c = 45.;
    assert_eq!(check(&bad, &b).code, "pcb.study.invalid");
    bad = s.clone();
    bad.material.thickness_m.insert("F.Cu".into(), 0.);
    assert_eq!(check(&bad, &b).code, "pcb.study.invalid");
    bad = s.clone();
    bad.paths[0].inlet = bad.paths[0].outlet.clone();
    assert_eq!(check(&bad, &b).code, "pcb.port.overlap");
    bad = s.clone();
    bad.mesh.max_triangles = 10;
    assert_eq!(check(&bad, &b).code, "pcb.mesh.limit");
    let mut broken = b.clone();
    broken.holes.clear();
    assert_eq!(check(&s, &broken).code, "pcb.path.open");
    let mut broken = b.clone();
    broken.copper.retain(|c| c.kind != "segment");
    assert_eq!(check(&s, &broken).code, "pcb.path.open");
    let mut broken = b.clone();
    let mut dup = broken
        .copper
        .iter()
        .find(|c| c.pad.is_some())
        .unwrap()
        .clone();
    dup.id = "copy".into();
    broken.copper.push(dup);
    assert_eq!(check(&s, &broken).code, "pcb.pad.ambiguous");
    let mut broken = b.clone();
    broken
        .copper
        .iter_mut()
        .find(|c| c.kind == "segment")
        .unwrap()
        .net = "OTHER".into();
    assert_eq!(check(&s, &broken).code, "pcb.net_conflict");
    let mut changed = b.clone();
    changed.sha256 = "a".repeat(64);
    assert_eq!(check(&s, &changed).code, "pcb.board.changed");
    let p = prepare(&s, &b, &RUN).unwrap();
    assert_eq!(
        p.mesh(0, 0, &AtomicBool::new(true)).unwrap_err().code,
        "pcb.cancelled"
    );
}

#[test]
#[ignore = "真实四层板三档复算，按验收任务显式执行"]
fn t04_eka() {
    let mut all = vec![];
    for key in ["l101", "l201", "gnd"] {
        for variant in ["a", "b"] {
            let (s, b) = load(&format!("t04-{key}-{variant}"));
            let mut data = levels(&s, &b);
            let a = data.pop().unwrap();
            let x = &a.solution;
            let loss = x.layer_losses_w.values().sum::<f64>()
                + x.vias.iter().map(|v| v.loss_w).sum::<f64>();
            assert!((loss - x.copper_loss_w).abs() < 1e-10);
            all.push(a);
        }
    }
    let mut hit = false;
    for pair in all.chunks_exact(2) {
        let a = &pair[0].solution.vias;
        let b = &pair[1].solution.vias;
        assert_eq!(a.len(), b.len());
        for (u, v) in a.iter().zip(b) {
            assert_eq!((&u.id, u.layers), (&v.id, v.layers));
            if u.id == "4e12e107-7fbc-4753-b674-5cf1183c57be" {
                near(v.resistance_ohm / u.resistance_ohm, 6400. / 3100.);
                hit = true;
            } else {
                assert_eq!(u.resistance_ohm, v.resistance_ohm);
            }
        }
    }
    assert!(hit);
}

#[test]
fn v10_independent_domains_and_reference() {
    let (mut s, b) = load("v10");
    let plan = prepare(&s, &b, &RUN).unwrap();
    let reference = 10. * 1.72e-8 * 0.05 / (0.005 * 35e-6);
    for i in 0..3 {
        let mut total = 0.;
        for k in 0..2 {
            let m = plan.mesh(k, i, &RUN).unwrap();
            let a = plan.solve(k, &m, &RUN).unwrap();
            let sign = if k == 0 { 1. } else { -1. };
            near(a.solution.voltage_drop_v, reference);
            near(a.probe_v[0], sign * reference);
            near(a.section_apm2[0], sign * 10. / (0.005 * 35e-6));
            total += a.solution.voltage_drop_v;
        }
        near(total, 2. * reference);
    }
    s.paths[0].probes[0][1] = s.paths[1].inlet.clone();
    assert_eq!(
        prepare(&s, &b, &RUN).err().unwrap().code,
        "pcb.probe.domain"
    );
    s.paths[0] = s.paths[1].clone();
    assert_eq!(prepare(&s, &b, &RUN).err().unwrap().code, "pcb.path.shared");
}

#[test]
fn contact_on_point_or_edge_and_island() {
    let (mut s, mut b) = load("v10");
    s.paths.truncate(1);
    let fill = b
        .copper
        .iter()
        .position(|c| c.net == "VOUT" && c.kind == "fill")
        .unwrap();
    let mut extra = b.copper[fill].clone();
    extra.id = "island".into();
    extra.polygon = vec![
        [0.062, 0.013],
        [0.064, 0.013],
        [0.064, 0.014],
        [0.062, 0.014],
    ];
    b.copper.push(extra);
    let job = prepare(&s, &b, &RUN).unwrap();
    assert!(
        job.diagnostics
            .iter()
            .any(|d| d.code == "pcb.island" && d.object.as_deref() == Some("island"))
    );
    let t = b.copper.last_mut().unwrap();
    t.polygon[0] = [0.061, 0.0125];
    assert_eq!(
        prepare(&s, &b, &RUN).err().unwrap().code,
        "pcb.contact.point"
    );
    b.copper.last_mut().unwrap().polygon = vec![
        [0.061, 0.011],
        [0.064, 0.011],
        [0.064, 0.0125],
        [0.061, 0.0125],
    ];
    let job = prepare(&s, &b, &RUN).unwrap();
    assert!(job.diagnostics.iter().all(|d| d.code != "pcb.island"));
}

#[test]
fn v01_freeze_and_unknown_fields() {
    let (s, b) = load("t02");
    let mut moved = s.clone();
    moved.board_path = "moved.kicad_pcb".into();
    assert_eq!(s.input_digest().unwrap(), moved.input_digest().unwrap());
    moved.material.resistivity_ohm_m *= 2.;
    assert_ne!(s.input_digest().unwrap(), moved.input_digest().unwrap());
    let mut json = serde_json::to_value(&s).unwrap();
    json["material"]["thicknessMm"] = serde_json::json!(35);
    assert!(serde_json::from_value::<Study>(json).is_err());
    let mut unknown = b.clone();
    unknown.diagnostics.push(Diagnostic::new(
        "pcb.unsupported_version",
        "import",
        "未验证格式",
        "仅允许检查",
    ));
    assert_eq!(
        prepare(&s, &unknown, &RUN).err().unwrap().code,
        "pcb.unsupported_version"
    );
}
