//! PCB-V12、V14 的实际作业与归档回归，不依赖 KiCad、原生求解器或网络。
use ddea_runtime::pcb::{self, Frozen, Record};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

fn studies() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pcb/studies")
}

fn input() -> Frozen {
    pcb::load(&studies().join("t01.json")).unwrap()
}

fn run(frozen: &Frozen, out: &Path) -> Record {
    let mut seq = Vec::new();
    let record = pcb::run(frozen, out, &AtomicBool::new(false), |p| seq.push(p)).unwrap();
    assert_eq!(seq.last().unwrap().stage, "completed");
    assert_eq!(
        seq.iter()
            .filter(|p| matches!(p.stage, "completed" | "cancelled" | "failed"))
            .count(),
        1
    );
    for (index, event) in seq.iter().enumerate() {
        assert_eq!(event.sequence, index as u64 + 1);
        assert_eq!(event.run_id, record.run_id);
    }
    record
}

#[test]
fn frozen_replay_and_block_integrity() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let frozen = input();
    let preview = pcb::preview(&frozen, &AtomicBool::new(false)).unwrap();
    let first = run(&frozen, &a);
    let verified = pcb::verify_record(&a).unwrap();
    assert!(verified.converged);
    assert_eq!(verified.run_id, first.run_id);
    assert_eq!(verified.input_digest, preview.input_digest);
    assert_eq!(verified.paths[0].changes.len(), 2);
    let repeat = run(&pcb::load(&a.join("study.json")).unwrap(), &b);
    assert_ne!(first.run_id, repeat.run_id);
    assert_eq!(first.input_digest, repeat.input_digest);
    for i in 0..3 {
        let (mesh, level) = pcb::read_level(&a, 0, i).unwrap();
        let s = &level.solution;
        assert_eq!(preview.paths[0][i].unknowns, s.unknowns);
        let sample = &preview.paths[0][i].sample;
        assert!(!sample.is_empty() && sample.len() <= 2048);
        assert_eq!(
            sample[0].points,
            mesh.triangles[0].nodes.map(|n| mesh.nodes[n])
        );
        assert_eq!(mesh.triangles.len(), s.fields.len());
        assert_eq!(mesh.nodes.len(), s.potential_v.len());
        let t = &repeat.paths[0].levels[i].solution;
        for (a, b) in [
            (s.voltage_drop_v, t.voltage_drop_v),
            (s.resistance_ohm, t.resistance_ohm),
            (s.copper_loss_w, t.copper_loss_w),
        ] {
            assert!((a - b).abs() <= 1e-6 * a.abs() + 1e-9);
        }
    }
    assert!(pcb::read_level(&a, 1, 0).is_err());
    assert_eq!(
        pcb::read_bound_level(&a, 0, 0, &repeat.run_id, &first.input_digest)
            .unwrap_err()
            .code,
        "pcb.record.changed"
    );
    assert!(pcb::read_bound_level(&a, 0, 0, &first.run_id, &first.input_digest).is_ok());
    assert!(pcb::run(&frozen, &a, &AtomicBool::new(false), |_| {}).is_err());
    assert_eq!(pcb::verify_record(&a).unwrap().run_id, first.run_id);
    let report = fs::read_to_string(a.join("report.md")).unwrap();
    assert!(report.contains("未经同板实测校准") && report.contains("49.142857"));
    fs::write(b.join("p0-l1-fields.json"), b"{}").unwrap();
    assert_eq!(
        pcb::verify_record(&b).unwrap_err().object.as_deref(),
        Some("p0-l1-fields.json")
    );
    fs::write(a.join("manifest.json"), b"{").unwrap();
    assert_eq!(
        pcb::verify_record(&a).unwrap_err().code,
        "pcb.record.invalid"
    );
}

#[test]
fn cancel_and_interrupted_write_never_publish() {
    let dir = tempfile::tempdir().unwrap();
    let frozen = input();
    let complete = dir.path().join("last");
    let previous = run(&frozen, &complete);
    for stage in ["mesh", "solve", "write"] {
        let out = dir.path().join(stage);
        let cancel = AtomicBool::new(false);
        let mut terminals = Vec::new();
        let d = pcb::run(&frozen, &out, &cancel, |p| {
            if p.stage == stage && p.level == Some(1) {
                if stage == "write" {
                    fs::write(out.join("p0-l1-mesh.json"), b"").unwrap();
                } else {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
            if matches!(p.stage, "completed" | "failed" | "cancelled") {
                terminals.push(p.stage);
            }
        })
        .unwrap_err();
        if stage == "write" {
            assert_eq!(terminals, ["failed"]);
            assert_eq!(d.code, "pcb.record.write");
        } else {
            assert_eq!(terminals, ["cancelled"]);
            assert_eq!(d.code, "pcb.cancelled");
        }
        assert!(out.join("failure.json").is_file());
        assert!(!out.join("manifest.json").exists());
        assert!(pcb::verify_record(&out).is_err());
        assert_eq!(
            pcb::verify_record(&complete).unwrap().run_id,
            previous.run_id
        );
    }
}

#[test]
fn changed_board_is_rejected_and_previous_snapshot_still_runs() {
    let dir = tempfile::tempdir().unwrap();
    let mut study = input().study().clone();
    study.board_path = "board.json".into();
    let config = dir.path().join("study.json");
    let source = dir.path().join("board.json");
    fs::write(&config, serde_json::to_vec(&study).unwrap()).unwrap();
    let original = include_bytes!("../../../tests/pcb/analytical/strip_50mm.json");
    fs::write(&source, original).unwrap();
    let frozen = pcb::load(&config).unwrap();
    let changed = [original.as_slice(), b"\n"].concat();
    fs::write(&source, &changed).unwrap();
    assert!(matches!(pcb::load(&config),Err(d) if d.code=="pcb.board.changed"));
    let out = dir.path().join("run");
    run(&frozen, &out);
    assert_eq!(fs::read(out.join("board.bin")).unwrap(), original);
    assert_eq!(fs::read(&source).unwrap(), changed);
    fs::write(&config, br#"{"schemaVersion":1,"schemaVersion":1}"#).unwrap();
    assert!(matches!(pcb::load(&config),Err(d) if d.code=="pcb.study.json"));
}

#[test]
fn comparison_requires_matching_study_and_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let a = run(&input(), &dir.path().join("a"));
    let b = run(
        &pcb::load(&studies().join("v07.json")).unwrap(),
        &dir.path().join("b"),
    );
    let report = dir.path().join("comparison.md");
    let c = pcb::export_comparison(&a, &b, &report).unwrap();
    assert!(c.comparable && c.copper_loss_w.resolved && c.copper_loss_w.change > 0.);
    assert!(fs::read_to_string(&report).unwrap().contains("增大"));
    assert!(pcb::export_comparison(&a, &b, &report).is_err());
    assert!(!pcb::compare(&a, &a).voltage_drop_v.resolved);
    let mut bad = b.clone();
    bad.study.paths[0].current_a = 5.;
    bad.study.paths[0].outlet.pin = "3".into();
    bad.study.paths[0].sections.clear();
    bad.study.material.resistivity_ohm_m *= 2.;
    let incompatible = pcb::compare(&a, &bad);
    assert!(!incompatible.comparable && !incompatible.copper_loss_w.resolved);
    assert!(incompatible.reasons.len() >= 4);
    let mut single = b.clone();
    single.converged = false;
    assert!(!pcb::compare(&a, &single).comparable);
    let mut zero = a.clone();
    zero.paths[0].levels[2].solution.voltage_drop_v = 0.;
    assert!(
        pcb::compare(&zero, &b)
            .voltage_drop_v
            .relative_change
            .is_none()
    );
    let mut unresolved = a.clone();
    unresolved.paths[0].changes[1].loss_change = 1.;
    assert!(!pcb::compare(&unresolved, &b).copper_loss_w.resolved);
}

#[test]
fn interrupted_before_manifest_never_appears_complete() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("interrupted");
    let interrupted = std::panic::catch_unwind(|| {
        let _ = pcb::run(&input(), &out, &AtomicBool::new(false), |p| {
            if p.level == Some(1) && p.stage == "mesh" {
                panic!("模拟写完第一档后异常退出");
            }
        });
    });
    assert!(interrupted.is_err());
    assert!(out.join("p0-l0-fields.json").is_file());
    assert!(!out.join("manifest.json").exists());
    assert!(!out.join("failure.json").exists());
    assert_eq!(
        pcb::verify_record(&out).unwrap_err().code,
        "pcb.record.invalid"
    );
}

#[test]
fn via_replay_and_independent_return_path_report() {
    let dir = tempfile::tempdir().unwrap();
    let via = pcb::load(&studies().join("v09.json")).unwrap();
    let a = run(&via, &dir.path().join("a"));
    let b = run(&via, &dir.path().join("b"));
    assert!(a.converged && b.converged);
    let c = pcb::compare(&a, &b);
    assert!(c.comparable);
    assert_eq!(c.via_currents_a.len(), 2);
    for delta in c.via_currents_a.values() {
        assert!(delta.change.abs() <= delta.a.abs() * 1e-6 + 1e-6);
    }
    assert_eq!(
        pcb::verify_record(&dir.path().join("a")).unwrap().run_id,
        a.run_id
    );
    let path = dir.path().join("loop");
    let result = run(&pcb::load(&studies().join("v10.json")).unwrap(), &path);
    assert!(result.converged);
    let positive = &result.paths[0].levels[2];
    let negative = &result.paths[1].levels[2];
    assert!(positive.probe_v[0] > 0. && negative.probe_v[0] < 0.);
    assert!(positive.section_apm2[0] > 0. && negative.section_apm2[0] < 0.);
    let sum = pcb::compare(&result, &result);
    assert!((sum.voltage_drop_v.a - 0.098285714286).abs() < 1e-6);
    assert!((sum.resistance_ohm.a - 0.009828571429).abs() < 1e-7);
    assert!((sum.copper_loss_w.a - 0.982857143).abs() < 1e-5);
    let report = fs::read_to_string(path.join("report.md")).unwrap();
    assert!(
        report.contains("最细档压降 98.285")
            && report.contains("9.828")
            && report.contains("0.982")
    );
    assert_eq!(pcb::verify_record(&path).unwrap().paths.len(), 2);
}
