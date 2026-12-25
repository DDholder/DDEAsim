//! 用宿主既有的单次 P4 隔离进程交叉验证生成的网表。仅显式选择本用例时需要本机求解库。
#![cfg(windows)]
use ddea_pcb::{
    digest,
    parasitics::{ParasiticResult, switching::*},
};
use serde::Deserialize;
use std::{fs, path::Path, process::Command, sync::atomic::AtomicBool};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Trace {
    solver: String,
    time_s: Vec<f64>,
    vds_v: Vec<f64>,
    vgs_v: Vec<f64>,
    ids_a: Vec<f64>,
    vsw_v: Vec<f64>,
    #[serde(default)]
    i_l_a: Vec<f64>,
    #[serde(default)]
    vout_v: Vec<f64>,
}

fn ngspice(deck: &str) -> Trace {
    const DLL: &str = "e5ef5b70cfd08a63cdfdb40fa2b610735921f624c53848363f33b20d05169576";
    const OMP: &str = "644c49149f8a5d9275a83e9331a0adbd14620f930190e985d30b842107123597";
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let tool = root.join("release/ddea_spice.exe");
    let deps = root.join("pcb/references/ngspice/Spice64_dll/dll-vs");
    let dll = deps.join("ngspice.dll");
    assert_eq!(
        digest(&fs::read(&dll).expect("请先按说明准备本地 ngspice 46 库")),
        DLL
    );
    assert_eq!(
        digest(&fs::read(deps.join("libomp140.x86_64.dll")).unwrap()),
        OMP
    );
    let work = tempfile::tempdir_in(root.join("pcb/references/ngspice")).unwrap();
    fs::write(work.path().join("input.cir"), deck).unwrap();
    let hash = digest(deck.as_bytes());
    let mut proc = Command::new(tool);
    for k in [
        "HOME",
        "USERPROFILE",
        "SPICE_USERINIT_DIR",
        "SPICE_SCRIPTS",
        "SPICE_LIB_DIR",
    ] {
        proc.env(k, ".");
    }
    let status = proc
        .current_dir(work.path())
        .arg(dll)
        .args(["input.cir", "output.json", DLL, &hash])
        .output()
        .expect("请先构建 P4 适配器 ddea_spice");
    assert!(
        status.status.success(),
        "P4 进程退出 {:?}\n{}\n{}",
        status.status,
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );
    let trace: Trace =
        serde_json::from_slice(&fs::read(work.path().join("output.json")).unwrap()).unwrap();
    assert_eq!(trace.solver, "ngspice-46");
    assert_eq!(trace.time_s.len(), trace.vsw_v.len());
    assert_eq!(trace.time_s.len(), trace.vgs_v.len());
    println!("P4 网表 {hash}，{} 个采样点", trace.time_s.len());
    trace
}

fn board() -> ParasiticResult {
    serde_json::from_slice(include_bytes!(
        "../../../tests/pcb/parasitics/eka-original.json"
    ))
    .unwrap()
}

#[test]
#[ignore = "需按说明准备固定摘要的 ngspice 46 及 P4 适配器"]
fn v36_p4_export() {
    let study = eka_dpt();
    let first = run_dpt(&board(), &study, &AtomicBool::new(false)).unwrap();
    let other = serde_json::from_slice(include_bytes!(
        "../../../tests/pcb/parasitics/eka-relocated.json"
    ))
    .unwrap();
    let shifted = run_dpt(&other, &study, &AtomicBool::new(false)).unwrap();
    for (report, case) in first
        .cases
        .iter()
        .map(|c| (&first, c))
        .chain([(&shifted, &shifted.cases[2])])
    {
        let reference = ngspice(&case.spice);
        let peak = reference
            .time_s
            .iter()
            .zip(&reference.vds_v)
            .filter_map(|(t, v)| {
                (report.turn_off_window_s[0]..=report.turn_off_window_s[1])
                    .contains(t)
                    .then_some(*v)
            })
            .fold(f64::NEG_INFINITY, f64::max);
        let vgs = reference
            .time_s
            .iter()
            .zip(&reference.vgs_v)
            .filter(|(t, _)| {
                **t >= study.edges()[1] + study.fall_s && **t <= report.turn_off_window_s[1]
            })
            .map(|(_, v)| v.abs())
            .fold(0_f64, f64::max);
        // 直接读取独立求解自适应序列的前四个同向峰，不复用产品的抛物插值。
        let crossings: Vec<_> = reference
            .vds_v
            .windows(3)
            .enumerate()
            .filter_map(|(i, v)| {
                let t = reference.time_s[i + 1];
                let hit = t >= report.turn_off_window_s[0]
                    && t <= report.turn_off_window_s[1]
                    && v[0] < v[1]
                    && v[1] >= v[2]
                    && v[1] > study.bus_v + (peak - study.bus_v) * 0.05;
                hit.then_some(t)
            })
            .take(4)
            .collect();
        assert_eq!(crossings.len(), 4);
        let ring = 3. / (crossings[3] - crossings[0]);
        println!("P4 栅源扰动 {vgs:.8} V，振铃 {ring:.3} Hz");
        assert!((vgs / case.metrics.vgs_disturbance_v - 1.).abs() < 0.02);
        assert!((ring / case.metrics.ringing_hz.unwrap() - 1.).abs() < 0.02);
        let integral = |window| {
            energy(
                &reference.time_s,
                &reference.vds_v,
                &reference.ids_a,
                window,
            )
            .unwrap()
        };
        let eon = integral(report.turn_on_window_s);
        let eoff = integral(report.turn_off_window_s);
        println!(
            "{} P4 关断峰值 {peak:.9} V，开通能量 {eon:e} J，关断能量 {eoff:e} J",
            case.variant
        );
        assert!((peak / case.metrics.vds_peak_v - 1.).abs() < 0.02);
        assert!((eon / case.metrics.eon_j - 1.).abs() < 0.02);
        assert!((eoff / case.metrics.eoff_j - 1.).abs() < 0.02);
    }
}

#[test]
#[ignore = "需按说明准备固定摘要的 ngspice 46 及 P4 适配器"]
fn v37_p4_export() {
    let mut study = eka_dpt();
    study.load_h = 22e-6;
    let window = ReplayWindow {
        start_s: 0.,
        end_s: 4.5e-6,
        initial: ReplayInitial {
            bus_v: 24.,
            switch_v: 24.,
            output_v: 12.,
            load_a: 4.,
        },
        events: vec![
            GateEvent {
                time_s: 0.,
                high_on: true,
                low_on: false,
            },
            GateEvent {
                time_s: 2e-6,
                high_on: false,
                low_on: true,
            },
            GateEvent {
                time_s: 4e-6,
                high_on: true,
                low_on: false,
            },
        ],
    };
    let report = run_replay(&board(), &study, &window, &AtomicBool::new(false)).unwrap();
    let reference = ngspice(&report.spice);
    assert!(reference.vout_v.iter().all(|v| (*v - 12.).abs() < 1e-6));
    let il = *reference.i_l_a.last().unwrap();
    let predicted = report.waveform.last().unwrap().load_a;
    println!("P4 短窗末端电流 {il:.9} A，内核 {predicted:.9} A");
    assert!((il / predicted - 1.).abs() < 0.01);
}
