//! 用真实 G2 设计和 V06 闭环核对分析、工程预览、实例覆盖与 L1 冻结边界。
use ddea_app::{
    TuningAnalyzeRequest, TuningAnalyzeResult, analyze_tuning, lower_composite_run,
    validate_composite_document,
};
use ddea_control::{DiscretePi, PiConfig, buck_tuning, continuous::BuckCcm};
use ddea_project::{BuckPlant, BuckTiming, Project, read_project};
use ddea_record::authorize_coupled_buck;
use serde_json::{Value, json};
use std::path::Path;

fn v06() -> Project {
    read_project(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec"),
    )
    .unwrap()
}

fn pid() -> Value {
    serde_json::from_str(include_str!("../../../tests/control/c3/buck.json")).unwrap()
}

fn g2() -> Value {
    let mut design = pid();
    let fields = design.as_object_mut().unwrap();
    fields.remove("derivative");
    fields.remove("prewarp_rad_s");
    design["method"] = json!("zoh");
    design["kp"] = json!(0.02);
    design["multirate"] = json!({"window_s":0.001,"rates":[
        {"id":"pwm","period_s":1e-5},{"id":"outer","period_s":2e-4}
    ]});
    design
}

fn analyze(design: Value) -> TuningAnalyzeResult {
    analyze_tuning(&TuningAnalyzeRequest {
        buck_design: Some(design),
        ..Default::default()
    })
}

#[test]
fn uc14_g2_maps_only_the_v06_instance_and_restores_both_versions() {
    let result = analyze(g2());
    assert!(result.ok, "{:?}", result.diagnostics);
    let mapping = json!(result.l1_pi.unwrap());
    assert_eq!(mapping, json!({"kp":0.0199,"ki":10.,"bias":0.5}));
    let analysis = result.buck_analysis.unwrap();
    assert_eq!(analysis["l1_pi"], mapping);
    assert_eq!(analysis["ts_s"], 1e-5);
    let mut root = v06();
    let original = root.document.clone();
    let before = lower_composite_run(&root).unwrap();
    let baseline = authorize_coupled_buck(&before.snapshot).unwrap();
    assert_eq!(baseline.kp, 0.01);
    let target = &baseline.plan.instances[1].path;
    assert_eq!(target, "ctrl_pi");
    // 编辑命令由前端负责。这里只向真实根文档的目标实例写入分析返回的参数。
    let instances = root.document["instances"].as_array_mut().unwrap();
    let instance = instances
        .iter_mut()
        .find(|i| i["instanceId"] == *target)
        .unwrap();
    let previous = std::mem::replace(&mut instance["overrides"], mapping.clone());
    let preview = validate_composite_document(Some(&root.source), &root.document);
    assert!(preview.valid, "{:?}", preview.diagnostics);
    let applied = lower_composite_run(&root).unwrap();
    assert_eq!(preview.normalized_plan.as_ref(), Some(&applied.plan));
    assert_ne!(before.plan.content_digest, applied.plan.content_digest);
    assert_ne!(before.snapshot["digest"], applied.snapshot["digest"]);
    assert_eq!(before.plan.instances[0], applied.plan.instances[0]);
    assert_eq!(
        before.snapshot["model"]["templates"],
        applied.snapshot["model"]["templates"]
    );
    assert_eq!(before.snapshot["resources"], applied.snapshot["resources"]);
    assert_eq!(applied.worker_payload["snapshot"], applied.snapshot);
    let tuned = authorize_coupled_buck(&applied.snapshot).unwrap();
    assert_eq!(tuned.plan.instances[1].path, *target);
    assert_eq!(json!(tuned.plan.instances[1].effective.parameters), mapping);
    assert_eq!(
        json!(applied.plan.instances[1].effective.parameters),
        mapping
    );

    // 使用同一组测量验证先积分后输出的 L1 与 C3 未饱和命令一致。
    let model = &applied.snapshot["model"];
    let pi = &model["templates"]["buck_pi.ddea"]["components"][0];
    let mut l1 = DiscretePi::new(
        PiConfig {
            kp: tuned.kp,
            ki: tuned.ki,
            bias: tuned.bias,
            lower: pi["min"].as_f64().unwrap(),
            upper: pi["max"].as_f64().unwrap(),
        },
        pi["initialIntegral"].as_f64().unwrap(),
    )
    .unwrap();
    let timing = BuckTiming::from_model(model).unwrap();
    let timestep = timing.period() as f64 * BuckTiming::TICK_SECONDS;
    let reference =
        pi["target"].as_f64().unwrap() + analysis["design"]["reference_step_v"].as_f64().unwrap();
    let rows = analysis["trace"].as_array().unwrap();
    assert_eq!(rows.len(), 100);
    for (i, row) in rows.iter().enumerate() {
        let step = l1
            .step(reference, row["voltage_v"].as_f64().unwrap(), timestep)
            .unwrap();
        assert!(!step.frozen && row["limited"] == false);
        assert!(
            (step.duty - row["duty"].as_f64().unwrap()).abs() < 1e-12,
            "第 {i} 拍"
        );
    }
    // 按原样恢复覆盖字段，包括此前未声明、由模板提供的偏置。
    root.document["instances"][0]["overrides"] = previous;
    assert_eq!(root.document, original);
    assert_eq!(lower_composite_run(&root).unwrap(), before);
    assert_eq!(
        authorize_coupled_buck(&applied.snapshot).unwrap().kp,
        0.0199
    );
}

#[test]
fn uc14_changed_v06_load_invalidates_the_original_operating_point() {
    let run = lower_composite_run(&v06()).unwrap();
    let model = &run.snapshot["model"];
    let plant = BuckPlant::from_model(model).unwrap();
    let analysis = buck_tuning::analyze_design(g2()).unwrap();
    let load = &plant.loads[0];
    let (at, right) = load.step.unwrap();
    assert_eq!((at, right), (50_000, 6.));
    let stage = |tick| BuckCcm {
        vin: plant.bus_v,
        l: plant.inductance_h,
        c: plant.capacitance_f,
        switching_hz: model["experiment"]["switchFrequency"].as_f64().unwrap(),
        r: load.ohms_at(tick),
    };
    let point = &analysis.op;
    assert_eq!(point.voltage_v, 12.);
    assert_eq!(point.current_a, 1.);
    assert!(point.valley_current_a > 0.);
    stage(at - 1)
        .check_applicability(point, false, false)
        .unwrap();
    assert!(
        stage(at - 1)
            .check_applicability(point, true, false)
            .is_err()
    );
    assert!(
        stage(at - 1)
            .check_applicability(point, false, true)
            .is_err()
    );
    assert!(stage(at).check_applicability(point, false, false).is_err());
    let refreshed = stage(at).operating_point(point.duty).unwrap();
    assert_eq!(refreshed.current_a, 2.);
    stage(at)
        .check_applicability(&refreshed, false, false)
        .unwrap();
}

#[test]
fn uc14_derivative_dcm_saturation_and_incompatible_pi_block_mapping() {
    let pid = analyze(pid());
    assert!(pid.ok && pid.l1_pi.is_none());
    assert!(pid.buck_analysis.unwrap()["design"]["derivative"].is_object());
    for load in [40., 60.] {
        let mut doc = g2();
        doc["load_ohm"] = json!(load);
        let dcm = analyze(doc);
        assert!(!dcm.ok && dcm.l1_pi.is_none() && dcm.buck_analysis.is_none());
        assert_eq!(dcm.diagnostics[0].code, "control.design");
    }
    for (field, value) in [
        ("reference_step_v", json!(50.)),
        ("switching_hz", json!(90_000.)),
        ("limits", json!([0.1, 0.8])),
        ("kp", json!(0.00001)),
        ("ki", json!(101.)),
    ] {
        let mut doc = g2();
        doc[field] = value;
        doc["periods"] = json!(1);
        let response = analyze(doc);
        assert!(response.ok, "{field} {:?}", response.diagnostics);
        assert!(response.l1_pi.is_none(), "{field}");
        let analysis = response.buck_analysis.unwrap();
        assert_eq!(analysis["trace"][0]["limited"], field == "reference_step_v");
        assert!(analysis["l1_pi"].is_null());
    }
}
