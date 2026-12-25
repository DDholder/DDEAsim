//! 同一原图的派生版本。校验端子成员、故障定位与只读观测独立性。
use anyhow::Result;
use ddea_compiler::CircuitRun;
use ddea_project::{Project, prepare_input, read_project};
use serde_json::{Value, json};
use std::path::Path;

fn version(variant: char) -> Result<Project> {
    let mut input = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec"),
    )?;
    let d = &mut input.document;
    d["experiment"]["workload"]["kind"] = json!("circuit-l1");
    let mut cap =
        json!({"id":"C_11","type":"C","p":"node_1","n":"0","value":1e-5,"initialVoltage":0});
    match variant {
        'A' => {
            cap["p"] = json!("out");
            cap["initialVoltage"] = json!(12);
        }
        'C' => {
            cap.as_object_mut().unwrap().remove("p");
        }
        'D' => {
            cap["initialVoltage"] = json!(2);
        }
        'B' => {}
        _ => unreachable!(),
    }
    let parts = d["components"].as_array_mut().unwrap();
    parts.push(cap);
    if variant == 'B' {
        parts.push(json!({"type":"R","id":"Rf","p":"out","n":"node_1","value":10}));
    }
    Ok(input)
}
fn start(input: &Project) -> Result<(CircuitRun, Value)> {
    let (root, snapshot) = prepare_input(input)?;
    CircuitRun::start(&snapshot, &root)
}
#[test]
fn q01_parallel_gap_and_isolated_storage() -> Result<()> {
    let err = start(&version('C')?).err().unwrap().to_string();
    assert!(err.contains("C_11") && err.contains("/components/6/p"));
    for key in ['A', 'D'] {
        let (mut r, p) = start(&version(key)?)?;
        let id = if key == 'A' {
            r#"V["out","0"]"#
        } else {
            r#"V["node_1","0"]"#
        };
        let i = p["channels"]
            .as_array()
            .unwrap()
            .iter()
            .position(|x| x["id"] == id)
            .unwrap();
        for k in 0..=2000 {
            let f = r.step()?;
            let v = f["values"][i].as_f64().unwrap();
            if key == 'D' {
                assert!((v - 2.).abs() < 1e-9);
            } else if k == 0 {
                assert!((v - 12.).abs() < 1e-9);
            }
            assert_eq!(f["done"], k == 2000);
        }
    }
    Ok(())
}
#[test]
fn q11_array_order_and_observation_do_not_change_power() -> Result<()> {
    let mut b = version('B')?;
    let (mut a, pa) = start(&b)?;
    b.document["experiment"]["observations"] =
        json!({"version":1,"pairs":[{"p":"node_1","n":"out"},{"p":"0","n":"out"}]});
    let (_, pb) = start(&b)?;
    assert_eq!(pa["powerDigest"], pb["powerDigest"]);
    assert_ne!(pa["observationDigest"], pb["observationDigest"]);
    assert_ne!(pa["planDigest"], pb["planDigest"]);
    b.document["components"].as_array_mut().unwrap().swap(6, 7);
    let (mut c, pc) = start(&b)?;
    assert_eq!(pa["nets"], pc["nets"]);
    assert_eq!(pa["nets"]["out"], json!(["C1.p", "L1.n", "Rf.p", "load.p"]));
    let channels = pc["channels"].as_array().unwrap();
    let index = pa["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| channels.iter().position(|y| y == x).unwrap())
        .collect::<Vec<_>>();
    for _ in 0..=2000 {
        let x = a.step()?;
        let y = c.step()?;
        assert_eq!(x["events"], y["events"]);
        for (i, &j) in index.iter().enumerate() {
            assert_eq!(x["values"][i], y["values"][j]);
        }
    }
    Ok(())
}
