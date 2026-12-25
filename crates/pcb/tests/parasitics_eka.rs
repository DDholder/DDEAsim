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
    let second = eka_phase_study(&board, 2).unwrap();
    let other = preflight(&board, &second, &RUN).unwrap();
    assert_eq!(other.ports[0].outlet[0].port.reference, "Q201");
    assert_eq!(other.ports[1].outlet[0].port.reference, "Q202");
    let sheet = |c: &Contact| {
        c.schematic_path
            .as_ref()
            .unwrap()
            .rsplit_once('/')
            .unwrap()
            .0
            .to_string()
    };
    assert_ne!(
        sheet(&plan.ports[0].outlet[0]),
        sheet(&other.ports[0].outlet[0])
    );
    let mut incomplete = study.clone();
    incomplete.conductors[0].outlet.pop();
    assert!(preflight(&board, &incomplete, &RUN).is_err());
    let mut cross = study.clone();
    cross.conductors[1].outlet = second.conductors[1].outlet.clone();
    assert!(preflight(&board, &cross, &RUN).is_err());
    let mut broken = board.clone();
    let coil = broken
        .copper
        .iter_mut()
        .find(|c| {
            c.pad
                .as_ref()
                .is_some_and(|p| p.reference == "L101" && p.pin == "1")
        })
        .unwrap();
    coil.net = "/Buck Stage 2/HS".into();
    assert!(eka_study(&broken).is_err());
    assert!(eka_phase_study(&broken, 2).is_ok());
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
    check_merge(&result);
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
#[ignore = "按明确指令刷新 EKA 三份加速样例，独立执行完整三档提取"]
fn rebuild_eka_examples() {
    if std::env::var("DDEA_PCB_REFRESH_EXTRACTS").as_deref() != Ok("1") {
        println!("未显式要求刷新示例，已跳过写入");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pcb/parasitics");
    let board = load();
    let derived = move_eka_c103(&board, [-0.001, 0.]).unwrap();
    for (id, source, study) in [
        ("original", &board, eka_study(&board).unwrap()),
        ("relocated", &derived, eka_study(&derived).unwrap()),
        ("output", &board, ddea_pcb::pi::eka_output(&board).unwrap()),
    ] {
        let result =
            extract_with_progress(source, &study, &RUN, |a, b, s| println!("{id} {a}/{b} {s}"))
                .unwrap();
        check_eka(&result);
        assert_eq!(result.input_digest, study.input_digest().unwrap());
        let mut bytes = serde_json::to_vec(&result).unwrap();
        bytes.push(b'\n');
        let restored: ParasiticResult = serde_json::from_slice(&bytes).unwrap();
        restored.check_for_use().unwrap();
        fs::write(root.join(format!("eka-{id}.json")), bytes).unwrap();
    }
}

fn frozen_example(id: &str) -> ParasiticResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pcb/parasitics");
    serde_json::from_slice(&fs::read(root.join(format!("eka-{id}.json"))).unwrap()).unwrap()
}

#[test]
fn t15_dpt_replay() {
    let board = load();
    let derived = move_eka_c103(&board, [-0.001, 0.]).unwrap();
    let mut inductances = vec![];
    let mut uncertainty = 0.;
    for (id, source, study) in [
        ("original", &board, eka_study(&board).unwrap()),
        ("relocated", &derived, eka_study(&derived).unwrap()),
        ("output", &board, ddea_pcb::pi::eka_output(&board).unwrap()),
    ] {
        let result = frozen_example(id);
        check_eka(&result);
        assert_eq!(result.board_sha256, source.sha256);
        assert_eq!(result.input_digest, study.input_digest().unwrap());
        if id != "output" {
            check_merge(&result);
            dpt(&result);
            let l = result.levels[2].loop_inductance_h;
            inductances.push(l);
            uncertainty += (l - result.levels[1].loop_inductance_h).abs();
        } else {
            assert!(eka_merge_plan(&result).is_err());
        }
        let mut bad = result.clone();
        bad.sweep[3].z_ohm[0][0].im *= 1.2;
        assert!(bad.check_for_use().is_err());
        let mut bad = result.clone();
        bad.quality.held_out_hz[0] = 10.;
        assert!(bad.check_for_use().is_err());
        let mut bad = result;
        bad.reduced_model.resistance_ohm[0][0] += 0.001;
        assert!(bad.check_for_use().is_err());
    }
    assert!(inductances[1] - inductances[0] > uncertainty);
}

fn check_merge(result: &ParasiticResult) {
    let plan = eka_merge_plan(result).unwrap();
    let merged = merge(result, &plan).unwrap();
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
        assert!(merge(result, &wrong).is_err());
    }
    let mut wrong = plan.clone();
    wrong.pins.swap(1, 2);
    assert!(merge(result, &wrong).is_err());
    let mut wrong = plan.clone();
    wrong.pins[0].nodes[0] = "floating".into();
    assert!(merge(result, &wrong).is_err());
    let mut wrong = plan.clone();
    wrong.branches[0].action = "keep".into();
    assert!(merge(result, &wrong).is_err());
    let mut wrong = plan.clone();
    wrong.branches[4].source.clear();
    assert!(merge(result, &wrong).is_err());
}

#[test]
fn v37_replay_keeps_committed_edges_and_initial_state() {
    use switching::*;
    let result = frozen_example("original");
    let study = eka_dpt();
    let start = 200e-6;
    let mut window = ReplayWindow {
        start_s: start,
        end_s: start + 710.08e-9,
        initial: ReplayInitial {
            bus_v: 22.,
            output_v: 12.,
            load_a: 6.,
            switch_v: 22.,
        },
        events: [
            (0., true, false),
            (105.23, false, false),
            (153.67, false, true),
            (422.85, false, false),
            (478.19, true, false),
            (680.02, false, false),
        ]
        .into_iter()
        .map(|(ns, high_on, low_on)| GateEvent {
            time_s: start + ns * 1e-9,
            high_on,
            low_on,
        })
        .collect(),
    };
    let original = serde_json::to_vec(&window).unwrap();
    let replay = run_replay(&result, &study, &window, &RUN).unwrap();
    let again = run_replay(&result, &study, &window, &RUN).unwrap();
    assert_eq!(replay.label, "开环重放（不向 L1 反馈）");
    assert_eq!(replay.window, window);
    assert_eq!(original, serde_json::to_vec(&window).unwrap());
    assert_eq!(
        serde_json::to_vec(&replay).unwrap(),
        serde_json::to_vec(&again).unwrap()
    );
    let first = &replay.waveform[0];
    assert_eq!(first.load_a, window.initial.load_a);
    assert_eq!(first.vsw_v, window.initial.switch_v);
    assert_eq!(first.high_vgs_v, study.gate_v);
    assert_eq!(first.gate_v, 0.);
    assert_eq!(replay.waveform.last().unwrap().time_s, window.end_s);
    for edge in &window.events {
        assert_eq!(
            replay
                .waveform
                .iter()
                .filter(|p| p.time_s == edge.time_s)
                .count(),
            1
        );
        let settled = replay
            .waveform
            .iter()
            .find(|p| p.time_s >= edge.time_s + 21e-9)
            .unwrap();
        assert_eq!(settled.gate_v, if edge.low_on { study.gate_v } else { 0. });
        assert_eq!(
            settled.high_gate_v,
            if edge.high_on { study.gate_v } else { 0. }
        );
    }
    for w in replay.waveform.windows(2) {
        let dt = w[1].time_s - w[0].time_s;
        assert!(dt > 0. && dt <= study.step_s * 1.000001);
        // 电感从 SW 指向输出，逐步核查独立的伏秒积分。
        let v = |p: &DptSample| p.vsw_v - window.initial.output_v - study.load_ohm * p.load_a;
        let predicted = dt * 0.5 * (v(&w[0]) + v(&w[1])) / study.load_h;
        assert!((w[1].load_a - w[0].load_a - predicted).abs() < 1e-10);
    }
    assert!(replay.waveform.iter().any(|p| p.load_a > 6.05));
    assert!(
        replay
            .waveform
            .iter()
            .any(|p| p.vgs_v > 8. && p.high_vgs_v.abs() < 1.)
    );
    for token in [
        "Vdrv_h drv_h sh PWL(",
        "Vdrv drv sl PWL(",
        "Lload load out",
        "Xpcb bus dh",
        " IC=",
        " uic",
        "开环重放（不向 L1 反馈）",
    ] {
        assert!(replay.spice.contains(token));
    }
    assert!(run_replay(&result, &study, &window, &AtomicBool::new(true)).is_err());
    window.initial.load_a = -3.;
    let changed = run_replay(&result, &study, &window, &RUN).unwrap();
    assert_ne!(replay.input_digest, changed.input_digest);
    assert_eq!(changed.waveform[0].load_a, -3.);
    assert_ne!(replay.waveform[500].load_a, changed.waveform[500].load_a);
    // 缺初态、重复时间戳、缺窗口起点、两路同时导通及超预算均不可重放。
    let mut missing = serde_json::to_value(&window).unwrap();
    missing.as_object_mut().unwrap().remove("initial");
    assert!(serde_json::from_value::<ReplayWindow>(missing).is_err());
    let mut bad = window.clone();
    bad.events[2].time_s = bad.events[1].time_s;
    assert!(run_replay(&result, &study, &bad, &RUN).is_err());
    bad = window.clone();
    bad.events.remove(0);
    assert!(run_replay(&result, &study, &bad, &RUN).is_err());
    bad = window.clone();
    bad.events[0].low_on = true;
    assert!(run_replay(&result, &study, &bad, &RUN).is_err());
    bad = window.clone();
    bad.end_s += 2.;
    assert!(run_replay(&result, &study, &bad, &RUN).is_err());
    window.initial.switch_v = f64::NAN;
    assert!(run_replay(&result, &study, &window, &RUN).is_err());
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
        fixture_digest: report.fixture_digest.clone(),
        gate_edges_s: report.gate_edges_s,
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
    study.measurement.as_mut().unwrap().gate_edges_s[0] += 10e-9;
    assert!(run_dpt(result, &study, &RUN).is_err());
    study.measurement.as_mut().unwrap().gate_edges_s = report.gate_edges_s;
    let incomplete = run_dpt(result, &study, &RUN).unwrap();
    assert_eq!(incomplete.hardware_status, "待验证");
    assert!(incomplete.comparisons[3].measured.is_none());
    study.measurement.as_mut().unwrap().ids_a =
        Some(case.waveform.iter().map(|p| p.ids_a).collect());
    let complete = run_dpt(result, &study, &RUN).unwrap();
    assert_eq!(complete.hardware_status, "通过");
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
