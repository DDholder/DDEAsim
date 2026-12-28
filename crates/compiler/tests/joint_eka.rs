//! UC19 在原双相电路上改变积分上限和只读差分探针，核对所有公共通道。
use anyhow::Result;
use ddea_compiler::CircuitRun;
use ddea_project::{prepare_input, read_project};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

struct Trace {
    plan: Value,
    columns: BTreeMap<String, usize>,
    frames: Vec<Value>,
}

impl Trace {
    fn run(half: bool, probe: bool) -> Result<Self> {
        let mut project = read_project(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pcb/studies/eka-buck.ddec"),
        )?;
        // 对比原双相电路中的全部节点电压、支路电流、门极状态及整机能量，不依赖默认记录策略。
        let mut channels = BTreeSet::new();
        for part in project.document["components"].as_array().unwrap() {
            channels.insert(format!("I{}", json!([part["id"]])));
            for node in [&part["p"], &part["n"]] {
                if node != "0" {
                    channels.insert(format!("V{}", json!([node, "0"])));
                }
            }
            if let Some(drive) = part["drive"].as_str() {
                channels.insert(format!("G{}", json!([drive])));
            }
        }
        let exp = &mut project.document["experiment"];
        assert_eq!(exp["maxStep"], 5e-8);
        if half {
            exp["maxStep"] = json!(2.5e-8);
        }
        if probe {
            exp["observations"] = json!({"version":1,"pairs":[{"p":"HS1","n":"OUT"}]});
            channels.insert(r#"V["HS1","OUT"]"#.into());
        }
        exp["measurementPlan"] = json!({"version":1,"analysis":true,"channels":channels});
        let (root, snapshot) = prepare_input(&project)?;
        let (mut job, plan) = CircuitRun::start(&snapshot, &root)?;
        assert_eq!(plan["samples"], 801);
        assert_eq!(plan["samplePeriod"], 1e-7);
        let columns = plan["channels"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, c)| (c["id"].as_str().unwrap().to_owned(), i))
            .collect();
        let frames = (0..801).map(|_| job.step()).collect::<Result<Vec<_>>>()?;
        assert_eq!(frames.last().unwrap()["done"], true);
        assert_eq!(
            frames
                .iter()
                .map(|f| f["events"].as_array().unwrap().len())
                .sum::<usize>(),
            158
        );
        let trace = Self {
            plan,
            columns,
            frames,
        };
        trace.check_energy();
        Ok(trace)
    }

    fn value(&self, i: usize, id: &str) -> f64 {
        self.frames[i]["values"][self.columns[id]].as_f64().unwrap()
    }

    fn storage(&self, i: usize) -> f64 {
        self.plan["components"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|part| {
                let current = || self.value(i, &format!("I{}", json!([part["id"]])));
                let state = match part["type"].as_str()? {
                    "L" => current(),
                    "C" => {
                        assert_eq!(part["n"], "0");
                        let voltage = self.value(i, &format!("V{}", json!([part["p"], "0"])));
                        // 电容端压含 ESR 压降，只有理想电容上的电压参与储能。
                        voltage - part["esr"].as_f64().unwrap() * current()
                    }
                    _ => return None,
                };
                Some(0.5 * part["value"].as_f64().unwrap() * state.powi(2))
            })
            .sum()
    }

    fn check_energy(&self) {
        let sum = |role: &str| {
            self.plan["channels"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["kind"] == "energy" && c["role"] == role)
                .map(|c| self.value(800, c["id"].as_str().unwrap()))
                .sum::<f64>()
        };
        let [supply, load, loss] = ["input", "load", "loss"].map(sum);
        assert!(supply > 0. && load > 0. && loss > 0.);
        let residual = supply - load - loss - (self.storage(800) - self.storage(0));
        assert!(residual.abs() < 1e-9, "双相电路能量残差为 {residual} J");
    }
}

#[test]
fn uc19_eka_half_step_and_passive_probe() -> Result<()> {
    let original = Trace::run(false, false)?;
    let fine = Trace::run(true, false)?;
    let extra = Trace::run(false, true)?;
    assert_eq!(original.plan["powerDigest"], extra.plan["powerDigest"]);
    assert_ne!(
        original.plan["observationDigest"],
        extra.plan["observationDigest"]
    );
    assert_eq!(extra.columns.len(), original.columns.len() + 1);
    assert_eq!(original.columns, fine.columns);
    let mean = (0..800)
        .map(|i| original.value(i, r#"V["OUT","0"]"#))
        .sum::<f64>()
        / 800.;
    assert!(
        (mean - 11.9981564767).abs() < 1e-6,
        "双相输出均值为 {mean} V"
    );
    for i in 0..=800 {
        for trace in [&extra, &fine] {
            for key in ["seq", "time", "events", "done"] {
                assert_eq!(
                    original.frames[i][key],
                    trace.frames[i][key],
                    "第 {} 帧的 {key} 不一致",
                    i + 1
                );
            }
        }
        assert_eq!(
            extra.value(i, r#"V["HS1","OUT"]"#),
            original.value(i, r#"V["HS1","0"]"#) - original.value(i, r#"V["OUT","0"]"#)
        );
        for (id, &index) in &original.columns {
            let value = original.value(i, id);
            assert_eq!(
                value,
                extra.value(i, id),
                "增加只读观测后第 {} 帧的 {id} 改变",
                i + 1
            );
            let reference = fine.value(i, id);
            match original.plan["channels"][index]["kind"].as_str() {
                Some("gate") => assert_eq!(value, reference, "第 {} 帧的 {id} 门极改变", i + 1),
                Some("voltage" | "current") => assert!(
                    (value - reference).abs() <= 1e-6 + 1e-5 * reference.abs(),
                    "第 {} 帧的 {id} 超差，原值 {value}，步长减半后 {reference}",
                    i + 1
                ),
                _ => {}
            }
        }
    }
    Ok(())
}
