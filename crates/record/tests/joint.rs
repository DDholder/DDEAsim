//! UC17–18。使用正式快照与授权重建联合计划，禁止从文件名推断模板用途。
use anyhow::Result;
use ddea_project::{
    Project, circuit_plan, control_plan, prepare_entry, prepare_input, read_project,
};
use ddea_record::{authorize_builtin, circuit_worker};
use serde_json::{Value, json};
use std::path::PathBuf;

fn entry(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/control/unified/joint")
        .join(name)
}
fn lower(p: &Project) -> Result<Value> {
    let (_, s) = prepare_input(p)?;
    authorize_builtin(&s)?;
    circuit_plan(&s)
}

#[test]
fn uc18_entries_revision_and_effective_overrides() -> Result<()> {
    let (_, root) = prepare_entry(entry("m2.ddec"))?;
    let (_, other) = prepare_entry(entry("m2-control.ddea"))?;
    assert_eq!(root, other);
    let plan = circuit_plan(&root)?;
    let worker = circuit_worker(&root)?;
    assert_eq!(worker["planDigest"], plan["planDigest"]);
    assert_eq!(plan["controlPlan"], control_plan(&root)?);
    let ctl = &plan["controlPlan"];
    assert_eq!(ctl["mode"], "unified");
    let pi = ctl["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "PI")
        .unwrap();
    assert_eq!(pi["parameters"]["initialIntegral"], 0.);
    let mut p = read_project(entry("m2.ddec"))?;
    p.document["experiment"]["coupling"]["measurements"][1]["p"] = json!("sw");
    let moved = lower(&p)?;
    assert_ne!(plan["planDigest"], moved["planDigest"]);
    assert_ne!(
        ctl["electricalDigest"],
        moved["controlPlan"]["electricalDigest"]
    );
    assert_eq!(ctl["digest"], moved["controlPlan"]["digest"]);
    p.document["instances"][0]["overrides"]["kp"] = json!(0.0199);
    let adjusted = lower(&p)?;
    assert_ne!(ctl["digest"], adjusted["controlPlan"]["digest"]);
    let (_, edited) = prepare_input(&p)?;
    assert_eq!(root["model"]["templates"], edited["model"]["templates"]);
    Ok(())
}

#[test]
fn uc17_reject_incomplete_or_ambiguous_wiring_before_worker() -> Result<()> {
    let template = read_project(entry("buck.ddec"))?;
    lower(&template)?;
    for index in 0..10 {
        let mut p = read_project(entry("buck.ddec"))?;
        let d = &mut p.document;
        let c = &mut d["experiment"]["coupling"];
        match index {
            0 => {
                c["measurements"].as_array_mut().unwrap().pop();
            }
            1 => c["measurements"][1]["n"] = json!("gone"),
            2 => {
                c["measurements"][1] =
                    json!({"portId":"measurement","kind":"current","component":"Rf","sign":1})
            }
            3 => c["drivers"][0]["frequency"] = json!(50000),
            4 => c["drivers"][0]["enablePort"] = json!("duty"),
            5 => c["drivers"][0]["initialDuty"] = json!(0.9999),
            6 => c["drivers"][0]["unknown"] = json!("not-enabled"),
            7 => {
                d["connections"].as_array_mut().unwrap().pop();
            }
            8 => d["experiment"]["workload"]["mode"] = json!("pi"),
            _ => d["experiment"]["controls"] = json!([]),
        }
        assert!(lower(&p).is_err(), "误接收错误绑定 {index}");
    }
    Ok(())
}
