use ddea_app::{
    BatchSummary, build_comparison_report, load_batch_summary, render_comparison_html,
    render_comparison_markdown,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

// 保留平台报告中实际出现的调度、工作进程和嵌套求解终态；故意不按 ID 排序。
fn report() -> Value {
    json!({
        "format":"ddea.batch/1", "success":true, "ok":true, "elapsedMs":37.8575,
        "maxParallel":2, "memoryMiB":1024, "peakParallel":2, "peakReservedMiB":768,
        "outputBytes":666,
        "cases":[
            {"caseId":"window", "seed":-17, "dependsOn":["pulse", "buck"], "memoryMiB":512,
             "runDir":"window-dir", "runId":"window-dir", "elapsedMs":20.75, "outputBytes":123,
             "status":"succeeded", "result":{"format":"ddea.l2/1", "runId":"window-solve",
              "openLoop":true, "ok":true, "status":"completed", "samples":2001,
              "metrics":{"vdsPeakV":34.91}, "process":{"peakWorkerBytes":8192,"solverMs":14.2}}},
            {"caseId":"pulse", "seed":1, "dependsOn":[], "memoryMiB":256,
             "runDir":"pulse-dir", "runId":"pulse-dir", "elapsedMs":10.125, "outputBytes":222,
             "status":"succeeded", "result":{"format":"ddea.l2/1", "runId":"pulse-solve",
              "openLoop":false, "ok":true, "status":"completed", "process":{"peakWorkerBytes":4096}}},
            {"caseId":"buck", "seed":1, "dependsOn":[], "memoryMiB":512,
             "runDir":"buck-dir", "runId":"buck-dir", "elapsedMs":10.25, "outputBytes":321,
             "status":"succeeded", "result":{"ok":true, "runId":"buck-record", "S":2001, "D":2001,
              "simulated":true,"output":"buck-dir/record","executor":"worker","workload":"buck-g1"}}
        ]
    })
}

fn load(json: &Value, dir: &Path) -> Result<BatchSummary, ddea_app::Diagnostic> {
    let path = dir.join("summary.json");
    fs::write(&path, json.to_string()).unwrap();
    load_batch_summary(&path)
}

#[test]
fn study_summary_preserves_solver_identity_and_does_not_open_case_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let mut raw = report();
    let pfc = json!({"kind":"pfc","caseId":"warm160","summary":{"blocked_periods":6,"thd":null},
        "framesSha256":"frames","snapshotSha256":"snapshot"});
    raw["cases"][2]["result"] = json!({
        "format":"ddea.study-record/1","caseId":"warm160","kind":"pfc",
        "framesSha256":"frames","snapshotSha256":"snapshot",
        "runId":"raw-pfc","ok":true,"status":"completed","simulated":true,
        "output":"buck-dir/study","summary":pfc["summary"],"metrics":{"voutMean":400.03}
    });
    let summary = load(&raw, tmp.path()).unwrap();
    let case = summary.cases.iter().find(|c| c.case_id == "buck").unwrap();
    assert_eq!(case.run_id.as_deref(), Some("buck-dir"));
    assert_eq!(case.result_run_id.as_deref(), Some("raw-pfc"));
    assert_eq!(case.study.as_ref(), Some(&pfc));
    assert_eq!(case.metrics.as_ref().unwrap().vout_mean, Some(400.03));
    let dir = tmp.path().join("buck-dir/study");
    assert_eq!(case.run_dir.as_ref(), Some(&dir));
    assert!(!dir.exists());
    for field in ["summary", "kind", "caseId", "output"] {
        let mut malformed = raw.clone();
        malformed["cases"][2]["result"][field] = Value::Null;
        assert!(load(&malformed, tmp.path()).is_err(), "{field}");
    }
}

#[test]
fn platform_attempt_and_solve_ids_resources_and_dependencies_survive_export() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut raw = report();
    // 平台会先对 --out 取绝对路径；不能重复拼接摘要所在目录。
    raw["cases"][2]["runDir"] = json!(dir.join("buck-dir"));
    raw["cases"][2]["result"]["output"] = json!(dir.join("buck-dir/record"));
    let batch = load(&raw, dir).unwrap();
    assert!(batch.all_passed);
    assert_eq!(batch.elapsed_ms, Some(37.8575));
    assert_eq!(batch.median_elapsed_ms, 10.25);
    assert_eq!(batch.p95_elapsed_ms, 20.75);
    assert_eq!(batch.max_peak_memory_bytes, 8192);
    assert_eq!(batch.total_output_bytes, 666);
    let [buck, pulse, window] = batch.cases.as_slice() else {
        panic!()
    };
    assert_eq!(buck.case_id, "buck");
    assert_eq!(buck.run_dir.as_ref().unwrap(), &dir.join("buck-dir/record"));
    assert_eq!(buck.attempt_dir.as_ref().unwrap(), &dir.join("buck-dir"));
    assert_eq!(buck.peak_memory_bytes, 0);
    assert_eq!(pulse.open_loop, Some(false));
    assert_eq!(pulse.elapsed_ms, 10.125);
    assert_eq!(window.open_loop, Some(true));
    assert_eq!(window.run_id.as_deref(), Some("window-dir"));
    assert_eq!(window.result_run_id.as_deref(), Some("window-solve"));
    assert_eq!(window.result_format.as_deref(), Some("ddea.l2/1"));
    assert_eq!(
        window.attempt_dir.as_ref().unwrap(),
        &dir.join("window-dir")
    );
    assert!(window.run_dir.is_none());
    assert_eq!(window.seed, Some(-17));
    assert_eq!(window.depends_on, ["pulse", "buck"]);
    assert_eq!(window.metrics.as_ref().unwrap().vds_peak_v, Some(34.91));
    assert!(batch.cases.iter().all(|c| c.solver_stats.is_none()));

    let wire = json!(batch);
    assert_eq!(wire["sourceFormat"], "ddea.batch/1");
    assert_eq!(wire["cases"][2]["dependsOn"], json!(["pulse", "buck"]));
    let reloaded = load(&wire, dir).unwrap();
    let comparison = build_comparison_report("批量回归", None, Some(reloaded));
    assert_eq!(json!(comparison)["batchSummary"], wire);
    for text in [
        render_comparison_html(&comparison),
        render_comparison_markdown(&comparison),
    ] {
        for marker in [
            "整批耗时 = 37.8575 ms",
            "前置：pulse、buck",
            "开环重放（不向 L1 反馈）",
            "未采集",
            "window-solve",
        ] {
            assert!(text.contains(marker), "缺少 {marker}");
        }
    }
}

#[test]
fn failure_partial_output_cancellation_and_skips_never_count_as_success() {
    let tmp = tempfile::tempdir().unwrap();
    let raw = json!({
        "format":"ddea.batch/1", "ok":false, "success":false, "elapsedMs":1.125,
        "outputBytes":null, "peakReservedMiB":512,
        "cases":[
            {"caseId":"d", "dependsOn":["a","b"],"seed":1,"status":"skipped",
             "reason":"Dependency b failed", "outputBytes":0,"elapsedMs":0},
            {"caseId":"b", "dependsOn":[],"seed":1,"status":"failed", "runDir":"b", "runId":"b",
             "reason":"测量输出失败 <路径>","outputBytes":null,"elapsedMs":0.875,
             "result":{"ok":true,"metrics":{"vdsPeakV":-1.0}}},
            {"caseId":"a", "dependsOn":[],"seed":1,"status":"failed",
             "reason":"缺少模型","outputBytes":4,"elapsedMs":0.125},
            {"caseId":"c", "dependsOn":["a"],"seed":1,"status":"cancelled",
             "reason":"Batch cancelled before start","outputBytes":0,"elapsedMs":0}
        ]
    });
    let summary = load(&raw, tmp.path()).unwrap();
    assert!(!summary.all_passed);
    assert_eq!(summary.failed_count, 2);
    assert_eq!(summary.cancelled_count, 1);
    assert_eq!(summary.not_executed_count, 1);
    assert_eq!(summary.max_peak_memory_bytes, 0);
    assert_eq!(summary.median_elapsed_ms, 0.5);
    assert_eq!(summary.p95_elapsed_ms, 0.875);
    assert!(summary.output_unavailable);
    assert!(summary.cases[1].output_unavailable);
    assert!(summary.cases[1].metrics.is_none());
    assert!(summary.cases[1].run_dir.is_none());
    assert_eq!(summary.cases[2].depends_on_case_id.as_deref(), Some("a"));
    assert_eq!(
        summary.cases[2].reason.as_deref(),
        Some("Batch cancelled before start")
    );
    assert_eq!(
        summary.cases[3].not_executed_reason.as_deref(),
        Some("Dependency b failed")
    );
    assert!(summary.cases.iter().all(|c| !c.diagnostics.is_empty()));
    let comparison = build_comparison_report("混合失败", None, Some(summary));
    assert!(render_comparison_html(&comparison).contains("测量输出失败 &lt;路径&gt;"));
}

#[test]
fn invalid_reports_and_unexecuted_plans_cannot_fall_back_to_offline_analysis() {
    let tmp = tempfile::tempdir().unwrap();
    let plan =
        json!({"maxParallel":1,"memoryMiB":1024,"cases":[{"caseId":"a","project":"x.ddea"}]});
    assert!(
        load(&plan, tmp.path())
            .unwrap_err()
            .message
            .contains("summary.json")
    );
    for (path, value) in [
        ("/format", json!("ddea.batch/2")),
        ("/cases/0/caseId", json!("buck")),
        ("/cases/0/status", json!("running")),
        ("/cases/0/dependsOn", json!(["missing"])),
        ("/cases/0/dependsOn", json!(["buck", "buck"])),
        ("/cases/2/dependsOn", json!(["window"])),
        ("/cases/1/result/ok", json!(false)),
        ("/cases/1/result/openLoop", Value::Null),
        ("/cases/1/result/status", json!("cancelled")),
        ("/cases/1/result", Value::Null),
        ("/cases/1/elapsedMs", json!(-1)),
        ("/ok", json!(false)),
    ] {
        let mut raw = report();
        *raw.pointer_mut(path).unwrap() = value;
        assert_eq!(
            load(&raw, tmp.path()).unwrap_err().code,
            "batch.schema_invalid",
            "{path}"
        );
    }
}

#[test]
fn successful_recording_without_simulation_is_not_a_solve() {
    let tmp = tempfile::tempdir().unwrap();
    let mut raw = report();
    raw["cases"] = json!([raw["cases"][2]]);
    raw["cases"][0]["result"]["simulated"] = json!(false);
    let batch = load(&raw, tmp.path()).unwrap();
    assert!(!batch.all_passed);
    assert_eq!(batch.not_executed_count, 1);
    assert_eq!(batch.cases[0].simulated, Some(false));
    assert!(batch.cases[0].run_dir.is_none());
}

#[test]
fn runtime_report_uses_platform_nearest_rank_for_p95() {
    let tmp = tempfile::tempdir().unwrap();
    let cases: Vec<_> = (1..=12)
        .map(|i| {
            json!({
                "caseId":i.to_string(),"runId":format!("r{i}"),"runDir":format!("r{i}"),
                "seed":-17,"dependsOn":[],"memoryMiB":1,"elapsedMs":i,"outputBytes":0,
                "status":"succeeded","result":{"id":i}
            })
        })
        .collect();
    let raw =
        json!({"success":true,"elapsedMs":78.125,"cases":cases,"maxParallel":1,"memoryMiB":1});
    let batch = load(&raw, tmp.path()).unwrap();
    assert_eq!(batch.median_elapsed_ms, 6.5);
    assert_eq!(batch.p95_elapsed_ms, 12.0);
}
