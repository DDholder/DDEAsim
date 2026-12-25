use ddea_pcb::{Board, parasitics::*, read_board};
use std::{fs, path::Path, sync::atomic::AtomicBool};
static RUN: AtomicBool = AtomicBool::new(false);
fn load() -> Board {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/pcb/EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb");
    read_board(&fs::read(path).unwrap()).unwrap()
}
#[test]
fn v29_eka_ports() {
    let board = load();
    let study = eka_study(&board).unwrap();
    let plan = preflight(&board, &study, &RUN).unwrap();
    println!("{} 个电磁网格点", plan.grid_cells);
    assert_eq!(plan.ports[0].outlet.len(), 5);
    assert_eq!(plan.ports[1].inlet.len(), 3);
    assert!(move_eka_c103(&board, [-0.001, 0.]).is_ok());
    assert!(move_eka_c103(&board, [0.001, 0.]).is_err());
}

#[test]
#[ignore = "EKA 四层板完整电流基函数与三档独立提取"]
fn t15_eka() {
    let board = load();
    let study = eka_study(&board).unwrap();
    let result =
        extract_with_progress(&board, &study, &RUN, |a, b, s| println!("{a}/{b} {s}")).unwrap();
    check_eka(&result);
    dpt(&result);
    assert!((result.levels[2].loop_inductance_h / 3.867928383e-9 - 1.).abs() < 0.001);
    let plan = eka_merge_plan(&result).unwrap();
    let merged = merge(&result, &plan).unwrap();
    assert_eq!(
        merged
            .retained
            .iter()
            .filter(|b| b.ownership == "padEdge")
            .count(),
        2
    );
    assert_eq!(merged.replaced.len(), 2);
    for branch in &plan.branches {
        let mut wrong = plan.clone();
        wrong.branches.push(branch.clone());
        assert!(merge(&result, &wrong).is_err());
    }
    let mut wrong = plan.clone();
    wrong.pins.swap(1, 2);
    assert!(merge(&result, &wrong).is_err());
    let mut wrong = plan.clone();
    wrong.pins[0].nodes[0] = "floating".into();
    assert!(merge(&result, &wrong).is_err());
    let mut wrong = plan.clone();
    wrong.branches[0].action = "keep".into();
    assert!(merge(&result, &wrong).is_err());
    let mut wrong = plan.clone();
    wrong.branches[4].source.clear();
    assert!(merge(&result, &wrong).is_err());
}

fn check_eka(result: &ParasiticResult) {
    for l in &result.levels {
        println!(
            "最大阻抗变化 {:?}，直流变化 {:?}，L={} nH，R={} mΩ，各段三角数 {:?}",
            l.change,
            l.max_dc_change,
            l.loop_inductance_h * 1e9,
            l.resistance_ohm.iter().flatten().sum::<f64>() * 1e3,
            l.triangles
        );
    }
    println!(
        "模型摘要 {}，板摘要 {}，质量 {:?}",
        result.model_digest, result.board_sha256, result.quality
    );
    assert!(result.quality.positive_real);
    assert!(result.quality.held_out_hz.len() * 5 >= result.sweep.len());
    assert!(result.quality.relative_asymmetry < 1e-6);
    assert!(result.quality.max_magnitude_error <= 0.03 && result.quality.max_phase_error_deg <= 3.);
    let restored: ParasiticResult =
        serde_json::from_slice(&serde_json::to_vec(result).unwrap()).unwrap();
    restored.check_for_use().unwrap();
    assert_eq!(result.sweep.len(), 82);
    assert_eq!(result.levels.len(), 3);
    assert!(result.touchstone.starts_with("# Hz S RI R "));
    assert!(result.spice.ends_with(".ends DDEA_PCB\n"));
}
#[test]
#[ignore = "移动 C103 一毫米后，独立重算电流与三档寄生提取"]
fn t15_eka_moved() {
    let original = load();
    let board = move_eka_c103(&original, [-0.001, 0.]).unwrap();
    let study = eka_study(&board).unwrap();
    let result =
        extract_with_progress(&board, &study, &RUN, |a, b, s| println!("{a}/{b} {s}")).unwrap();
    check_eka(&result);
    dpt(&result);
    assert_ne!(result.board_sha256, original.sha256);
    let merged = merge(&result, &eka_merge_plan(&result).unwrap()).unwrap();
    assert!(merged.spice.contains("Xpcb"));
}
#[test]
#[ignore = "J4 至 C106 双端口供回电流与三档复算"]
fn t23_eka_output() {
    let board = load();
    let study = ddea_pcb::pi::eka_output(&board).unwrap();
    let result =
        extract_with_progress(&board, &study, &RUN, |a, b, s| println!("{a}/{b} {s}")).unwrap();
    check_eka(&result);
    assert_eq!(result.model.port_names.len(), 2);
}


#[test]
#[ignore="按明确指令刷新 EKA 三份加速样例，独立执行完整三档提取"]
fn rebuild_eka_examples(){
    if std::env::var("DDEA_PCB_REFRESH_EXTRACTS").as_deref()!=Ok("1"){
        println!("未显式要求刷新示例，已跳过写入");
        return;
    }
    let root=Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pcb/parasitics");
    let board=load();
    let derived=move_eka_c103(&board,[-0.001,0.]).unwrap();
    for (id,source,study) in [
        ("original",&board,eka_study(&board).unwrap()),
        ("relocated",&derived,eka_study(&derived).unwrap()),
        ("output",&board,ddea_pcb::pi::eka_output(&board).unwrap()),
    ]{
        let result=extract_with_progress(source,&study,&RUN,|a,b,s|println!("{id} {a}/{b} {s}")).unwrap();
        check_eka(&result);
        assert_eq!(result.input_digest,study.input_digest().unwrap());
        let mut bytes=serde_json::to_vec(&result).unwrap();
        bytes.push(b'\n');
        let restored:ParasiticResult=serde_json::from_slice(&bytes).unwrap();
        restored.check_for_use().unwrap();
        fs::write(root.join(format!("eka-{id}.json")),bytes).unwrap();
    }
}


#[test]
fn t15_dpt_replay(){
    use switching::*;
    let root=Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pcb/parasitics");
    let result:ParasiticResult=serde_json::from_slice(&fs::read(root.join("eka-original.json")).unwrap()).unwrap();
    let mut s=eka_dpt();
    for dt in [0.1e-9,0.2e-9,0.4e-9] {
       s.step_s=dt;
       let report=run_dpt(&result,&s,&RUN).unwrap();
       let c=&report.cases[2];
       println!("步长 {dt:e} {:?} 最大误差 {}%",c.level_metrics,c.max_relative_change*100.);
       for p in c.waveform.iter().step_by((10e-9/c.step_s) as usize) {
           if (2.46e-6..2.72e-6).contains(&p.time_s) {
              println!("{:.2} ns Vds={:.3} Ids={:.3} 负载={:.3} Vgs={:.4} 沟道={:.4}",p.time_s*1e9,p.vds_v,p.ids_a,p.load_a,p.vgs_v,p.channel_a)
           }
       }
    }
}

fn dpt(result: &ParasiticResult) {
    use switching::*;
    let mut study = eka_dpt();
    let report = run_dpt(result, &study, &RUN).unwrap();
    assert_eq!(report.cases.len(), 3);
    assert_eq!(report.hardware_status, "待验证");
    for c in &report.cases {
        println!(
            "双脉冲 {}，{:?}，步长误差 {:.6}",
            c.variant, c.metrics, c.max_relative_change
        );
        assert!(c.converged);
        assert!(
            c.metrics.vds_peak_v > study.bus_v && c.metrics.eon_j > 0. && c.metrics.eoff_j > 0.
        );
        assert!(c.waveform.iter().any(|p| (p.vds_v - p.vsw_v).abs() > 0.05));
        assert!(c.spice.contains("Bchannell") && c.spice.ends_with(".end\n"));
    }
    let case = &report.cases[2];
    assert!(case.spice.contains("Xpcb"));
    let limit = DptMetrics {
        vds_peak_v: 1.,
        vgs_disturbance_v: 0.3,
        ringing_hz: Some(1e6),
        eon_j: 2e-7,
        eoff_j: 2e-7,
    };
    let uncertainty = DptMetrics {
        vds_peak_v: 0.1,
        vgs_disturbance_v: 0.05,
        ringing_hz: Some(1e5),
        eon_j: 1e-8,
        eoff_j: 1e-8,
    };
    // 人工构造同一波形，检查对齐与缺通道判定，不作为实测数据。
    study.measurement = Some(MeasuredShot {
        board_sha256: result.board_sha256.clone(),
        board_serial: "测试试片".into(),
        setup: "合成回放，用于软件验证".into(),
        temperature_c: study.temperature_c,
        bus_v: study.bus_v,
        load_h: study.load_h,
        bandwidth_hz: 1e8,
        gate_reference: study.gate_reference.clone(),
        deskew_s: [0.; 3],
        time_s: case.waveform.iter().map(|p| p.time_s).collect(),
        vds_v: case.waveform.iter().map(|p| p.vds_v).collect(),
        vgs_v: case.waveform.iter().map(|p| p.vgs_v).collect(),
        ids_a: None,
        limits: limit,
        uncertainty,
    });
    let incomplete = run_dpt(result, &study, &RUN).unwrap();
    assert_eq!(incomplete.hardware_status, "待验证");
    assert!(incomplete.comparisons[3].measured.is_none());
    study.measurement.as_mut().unwrap().ids_a =
        Some(case.waveform.iter().map(|p| p.ids_a).collect());
    let complete = run_dpt(result, &study, &RUN).unwrap();
    assert!(
        complete
            .comparisons
            .iter()
            .all(|m| m.absolute_error.is_some_and(|x| x < 1e-14))
    );
    study
        .measurement
        .as_mut()
        .unwrap()
        .ids_a
        .as_mut()
        .unwrap()
        .iter_mut()
        .for_each(|i| *i = -*i);
    assert_eq!(
        run_dpt(result, &study, &RUN).unwrap().hardware_status,
        "失败"
    );
}
