use ddea_app::*;
use ddea_record::Recorder;
use serde_json::{Value, json};
use std::{fs, path::Path};

fn run_dir() -> (tempfile::TempDir, Value) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tmp = tempfile::tempdir_in(root).unwrap();
    let mut project =
        ddea_project::read_project(root.join("../../tests/platform/fixtures/buck.ddec")).unwrap();
    project.document["experiment"]["workload"] = json!({"kind":"buck-g1","mode":"open"});
    let snapshot = ddea_project::lock_project(&project).unwrap();
    fs::create_dir(tmp.path().join("snapshot")).unwrap();
    fs::write(tmp.path().join("snapshot/input.json"), snapshot.to_string()).unwrap();
    (tmp, snapshot["digest"].clone())
}

#[test]
fn cancelled_p2_multirate_prefix_preserves_in_cycle_spikes() {
    let (tmp, digest) = run_dir();
    let dir = tmp.path();
    let mut writer = Recorder::new(dir, 1, 4).unwrap();
    for i in 0..=1 {
        let trace = (i..=100 * i)
            .map(|k| {
                json!([
                    k as f64 * 1e-7,
                    if k == 50 { 15 } else { 12 },
                    if k == 60 { 4 } else { 1 },
                    i32::from((30..55).contains(&k))
                ])
            })
            .collect::<Vec<_>>();
        let events = if i == 0 {
            json!([])
        } else {
            json!([{"tick":30,"source":"gate","left":0,"right":1},{"tick":55,"source":"gate","left":1,"right":0}])
        };
        writer.push(json!({"s":i+1,"time":(100*i) as f64*1e-7,"microstep":0,"values":{"vout":12,"iL":1,"gate":0,"duty":0.25},"units":{"vout":"V","iL":"A","gate":"1","duty":"1"},"events":events,"trace":trace})).unwrap();
    }
    writer.flush().unwrap();
    drop(writer);
    let mut manifest = json!({"format":"ddea.p2/1","runId":"cancelled","status":"cancelled","digest":digest,"simulated":false,"engine":"buck-g1/1","platform":"windows","executor":"worker","authorization":"builtin-only","worker":{"workload":"buck-g1","mode":"open"},"D":2,"S":2,"lastSeen":2});
    let manifest_path = dir.join("manifest.json");
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    let run = load_run_directory(dir);
    assert!(
        run.ok && !run.is_complete && run.has_waveforms,
        "{:?}",
        run.diagnostics
    );
    assert_eq!(run.verified_prefix_d, 2);
    assert_eq!(run.verified_block_count, 2);
    assert_eq!(run.dataset.events[0].key.tick, 30);
    assert_eq!(run.dataset.events[1].state_changes["right"], 0);
    let window = default_statistical_window(&run.dataset).unwrap();
    let m = compute_dataset_metrics(&run.dataset, &window).unwrap();
    assert_eq!(m["vout"].sample_count, 101);
    assert_eq!(m["duty"].sample_count, 2);
    assert_eq!(m["vout"].max, 15.);
    assert_eq!(m["iL"].max, 4.);
    assert!((m["gate"].mean - 0.25).abs() < 1e-12);
    manifest["simulated"] = json!(true);
    fs::write(manifest_path, manifest.to_string()).unwrap();
    assert!(!load_run_directory(dir).ok);
}
fn wave_block(seq: u64) -> Vec<u8> {
    let mut payload = vec![];
    for k in 0..2 {
        payload.extend([0u8; 8]);
        payload.extend((((seq - 1) * 2 + k) as f64).to_le_bytes());
        payload.extend((12.0_f64 + k as f64).to_le_bytes());
    }
    let mut bytes = b"DDEAWAV1".to_vec();
    bytes.extend(1u32.to_le_bytes());
    bytes.extend((if seq == 3 { 3u32 } else { 0 }).to_le_bytes());
    for _ in 0..3 {
        bytes.extend(seq.to_le_bytes());
    }
    for x in [1, 2, compute_crc32(&payload), 0, 0] {
        bytes.extend(x.to_le_bytes());
    }
    bytes.extend(compute_crc32(&bytes).to_le_bytes());
    bytes.extend(payload);
    bytes
}
fn formal() -> tempfile::TempDir {
    let (tmp, digest) = run_dir();
    let dir = tmp.path();
    let waves = dir.join("waves");
    fs::create_dir(&waves).unwrap();
    fs::write(dir.join("manifest.json"),json!({"format":"ddea.run/1","runId":"formal","digest":digest,"simulated":true,"status":"completed","lastCommitSeq":3,"publishedPrefixSeq":3}).to_string()).unwrap();
    fs::write(waves.join("dictionary.json"),json!({"schemaVersion":"1.0","timescale":{"timeUnit":"s","tickSeconds":1e-8},"signals":[{"id":"v","name":"Vout","quantity":"voltage","unit":"V"}]}).to_string()).unwrap();
    fs::write(
        waves.join("index.json"),
        json!({"schemaVersion":"1.0","publishedSeq":3}).to_string(),
    )
    .unwrap();
    for seq in 1..=3 {
        fs::write(waves.join(format!("block_{seq:06}.bin")), wave_block(seq)).unwrap();
    }
    fs::write(
        dir.join("events.jsonl"),
        "{\"recordType\":\"coverage\",\"coveredCommitSeq\":3}\n",
    )
    .unwrap();
    tmp
}
#[test]
fn formal_coverage_and_crc_stop_before_first_bad_block() {
    assert_eq!(compute_crc32(b"123456789"), 0xcbf43926);
    let tmp = formal();
    let dir = tmp.path();
    let run = load_run_directory(dir);
    assert!(
        run.ok && run.is_complete && run.has_partial_tail,
        "{:?}",
        run.diagnostics
    );
    assert_eq!(run.verified_prefix_d, 3);
    assert_eq!(run.dataset.signals[0].samples.len(), 6);
    for pos in [32, 80] {
        let mut bytes = wave_block(2);
        bytes[pos] ^= 1;
        let path = dir.join("waves/block_000002.bin");
        fs::write(&path, &bytes).unwrap();
        let broken = load_run_directory(dir);
        assert!(broken.ok && !broken.is_complete && broken.wave_gap_detected);
        assert_eq!(broken.verified_prefix_d, 1);
        assert_eq!(broken.first_gap_block_seq, Some(2));
        assert_eq!(broken.dataset.signals[0].samples.len(), 2);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}
#[test]
fn formal_torn_jsonl_and_malformed_index_limit_published_data() {
    let tmp = formal();
    let dir = tmp.path();
    fs::write(
        dir.join("events.jsonl"),
        "{\"recordType\":\"coverage\",\"coveredCommitSeq\":2}\n{bad",
    )
    .unwrap();
    fs::write(dir.join("diagnostics.jsonl"), "{bad").unwrap();
    let run = load_run_directory(dir);
    assert!(
        run.ok && !run.is_complete && run.events_truncated_tail && run.diagnostics_truncated_tail
    );
    assert_eq!(run.verified_prefix_d, 2);
    assert_eq!(run.dataset.signals[0].samples.len(), 4);
    fs::write(dir.join("waves/index.json"), "{}").unwrap();
    let run = load_run_directory(dir);
    assert!(run.ok && run.index_invalid);
    assert_eq!(run.verified_prefix_d, 0);
    assert!(run.dataset.signals[0].samples.is_empty());
}
#[test]
fn online_rms_exceedance_keeps_diff_equivalence_and_evidence() {
    let tmp = formal();
    let dir = tmp.path();
    let a = load_run_target(dir).unwrap();
    fs::write(
        dir.join("metrics.json"),
        json!({"schemaVersion":"1.0","signals":{"v":{"mean":12.5,"rms":10.,"min":12.,"max":13.}}})
            .to_string(),
    )
    .unwrap();
    let b = load_run_target(dir).unwrap();
    let report = run_regression(&a, &b, &RegressionOptions::default());
    assert!(!report.passed && report.diff.equivalent);
    assert_eq!(
        report.exceedances[0].category,
        "metric.online_rms_recalc_exceeded"
    );
    assert!(
        report.exceedances[0]
            .evidence_path
            .ends_with("metrics.json")
    );
}
