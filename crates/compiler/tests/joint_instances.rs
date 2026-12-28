//! UC18 两个电气解耦的 Buck 共用一个控制器模板，各有测量、复位和 PWM。
use anyhow::Result;
use ddea_compiler::CircuitRun;
use ddea_project::{prepare_input, read_project};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

struct Trace {
    channels: BTreeMap<String, usize>,
    frames: Vec<Value>,
    template: Value,
    control_digest: Value,
}

fn run(edit: impl FnOnce(&mut Value)) -> Result<Trace> {
    let mut project = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/joint/dual.ddec"),
    )?;
    edit(&mut project.document);
    let (root, snapshot) = prepare_input(&project)?;
    let template = snapshot["model"]["templates"]["dual-controller.ddea"].clone();
    assert_eq!(template["projectId"], "joint-dual-controller");
    assert_eq!(template["components"][2]["kp"], 0.05);
    let (mut job, plan) = CircuitRun::start(&snapshot, &root)?;
    assert_eq!(plan["samples"], 21);
    let channels = plan["channels"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, c)| (c["id"].as_str().unwrap().to_owned(), i))
        .collect();
    let frames = (0..21).map(|_| job.step()).collect::<Result<Vec<_>>>()?;
    assert_eq!(frames[20]["done"], true);
    Ok(Trace {
        channels,
        frames,
        template,
        control_digest: plan["controlPlan"]["digest"].clone(),
    })
}

fn single(side: char) -> Result<Trace> {
    run(|doc| {
        for (key, id) in [
            ("ports", "portId"),
            ("instances", "instanceId"),
            ("components", "id"),
        ] {
            doc[key]
                .as_array_mut()
                .unwrap()
                .retain(|v| v[id].as_str().unwrap().ends_with(side));
        }
        doc["connections"].as_array_mut().unwrap().retain(|route| {
            ["from", "to"]
                .iter()
                .any(|end| route[*end]["instanceId"] == format!("ctrl{side}"))
        });
        let binding = &mut doc["experiment"]["coupling"];
        for (key, id) in [("measurements", "portId"), ("drivers", "id")] {
            binding[key]
                .as_array_mut()
                .unwrap()
                .retain(|v| v[id].as_str().unwrap().ends_with(side));
        }
    })
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-10, "两次结果不一致，分别为 {a} 和 {b}");
}

impl Trace {
    fn value(&self, frame: usize, id: &str) -> f64 {
        self.frames[frame]["values"][self.channels[id]]
            .as_f64()
            .unwrap()
    }

    fn events(&self, source: &str, side: Option<char>) -> Vec<&Value> {
        let path = side.map(|side| json!([format!("ctrl{side}")]));
        self.frames
            .iter()
            .flat_map(|f| f["events"].as_array().unwrap())
            .filter(|e| e["source"] == source && path.as_ref().is_none_or(|p| e["path"] == *p))
            .collect()
    }

    fn edges(&self, side: char) -> Vec<&Value> {
        self.events(&format!("gate.duty{side}"), None)
    }

    fn check_controller(&self, side: char, kp: f64, ki: f64, reset_at: usize) {
        let samples = self.events("control.sample", Some(side));
        let updates = self.events("controller.out", Some(side));
        assert_eq!(samples.len(), 10);
        assert_eq!(updates.len(), 10);
        assert_eq!(self.edges(side).len(), 18);
        let mut integral = 0.;
        for (k, (sample, update)) in samples.iter().zip(updates).enumerate() {
            assert_eq!(sample["tick"], k * 10_000_000);
            assert_eq!(sample["tick"], update["tick"]);
            assert_eq!(update["sequence"], k);
            let measured = self.value(2 * k, &format!(r#"V["out{side}","0"]"#));
            let current = self.value(2 * k, &format!(r#"I["L{side}"]"#));
            let inputs = &sample["inputs"];
            near(inputs["measurement"].as_f64().unwrap(), measured);
            near(inputs["current"].as_f64().unwrap(), current);
            let error = inputs["reference"].as_f64().unwrap() - measured - 0.5 * current;
            near(update["state"]["error"].as_f64().unwrap(), error);
            let reset = k == reset_at;
            assert_eq!(update["state"]["reset"], reset);
            assert_eq!(inputs["reset"].as_f64().unwrap(), f64::from(reset));
            let duty = if reset {
                assert!(integral != 0.);
                integral = 0.;
                0.5
            } else {
                integral += ki * 1e-5 * error;
                0.5 + kp * error + integral
            };
            near(update["state"]["integral"].as_f64().unwrap(), integral);
            near(update["right"].as_f64().unwrap(), duty);
            near(sample["outputs"]["duty"].as_f64().unwrap(), duty);
            let enable = f64::from(!reset);
            assert_eq!(sample["outputs"]["enable"].as_f64().unwrap(), enable);
            assert_eq!(self.value(2 * k, &format!(r#"G["duty{side}"]"#)), enable);
        }
    }

    fn same_branch(&self, other: &Self, side: char) {
        assert_eq!(self.template, other.template);
        assert_eq!(self.edges(side), other.edges(side));
        for (i, frame) in self.frames.iter().enumerate() {
            assert_eq!(frame["time"], other.frames[i]["time"]);
            for id in [
                format!(r#"V["out{side}","0"]"#),
                format!(r#"I["L{side}"]"#),
                format!(r#"Y["measurement{side}"]"#),
                format!(r#"Y["current{side}"]"#),
                format!(r#"Y["duty{side}"]"#),
                format!(r#"Y["enable{side}"]"#),
                format!(r#"G["duty{side}"]"#),
            ] {
                near(self.value(i, &id), other.value(i, &id));
            }
        }
        let a = self.events("controller.out", Some(side));
        let b = other.events("controller.out", Some(side));
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b) {
            for key in ["tick", "sequence", "source", "path"] {
                assert_eq!(x[key], y[key]);
            }
            for key in ["reset", "enabled", "frozen"] {
                assert_eq!(x["state"][key], y["state"][key]);
            }
            for key in ["error", "integral", "unclamped", "trial"] {
                near(
                    x["state"][key].as_f64().unwrap(),
                    y["state"][key].as_f64().unwrap(),
                );
            }
        }
    }
}

#[test]
fn uc18_two_instances_match_their_single_runs_and_permutations() -> Result<()> {
    let paired = run(|_| {})?;
    paired.check_controller('A', 0.05, 100., 3);
    paired.check_controller('B', 0.08, 75., 6);
    for side in ['A', 'B'] {
        paired.same_branch(&single(side)?, side);
    }
    let reordered = run(|doc| {
        for k in ["ports", "instances", "connections", "components"] {
            doc[k].as_array_mut().unwrap().reverse();
        }
        for k in ["drivers", "measurements"] {
            doc["experiment"]["coupling"][k]
                .as_array_mut()
                .unwrap()
                .reverse();
        }
    })?;
    assert!(paired.control_digest.is_string());
    assert_eq!(paired.control_digest, reordered.control_digest);
    assert_eq!(paired.template, reordered.template);
    assert_eq!(paired.channels, reordered.channels);
    assert_eq!(paired.frames, reordered.frames);
    Ok(())
}

#[test]
fn uc18_current_polarity_reference_and_reset_are_isolated() -> Result<()> {
    let base = run(|_| {})?;
    let change = |port: &str, key: &str, value: Value| {
        run(|doc| {
            let inputs = doc["experiment"]["coupling"]["measurements"]
                .as_array_mut()
                .unwrap();
            let input = inputs.iter_mut().find(|m| m["portId"] == port).unwrap();
            input[key] = value;
        })
    };
    let reversed = change("currentA", "sign", json!(-1))?;
    base.same_branch(&reversed, 'B');
    near(base.value(0, r#"Y["dutyA"]"#), 0.5153);
    near(reversed.value(0, r#"Y["dutyA"]"#), 0.5663);
    assert_ne!(base.edges('A'), reversed.edges('A'));
    let reference = change("referenceB", "initial", json!(13.8))?;
    base.same_branch(&reference, 'A');
    near(base.value(0, r#"Y["dutyB"]"#), 0.4232875);
    near(reference.value(0, r#"Y["dutyB"]"#), 0.5847875);
    assert_ne!(base.edges('B'), reference.edges('B'));
    let no_reset = change("resetA", "changes", json!([]))?;
    base.same_branch(&no_reset, 'B');
    assert_eq!(base.value(6, r#"G["dutyA"]"#), 0.);
    assert_eq!(no_reset.value(6, r#"G["dutyA"]"#), 1.);
    assert_ne!(base.edges('A'), no_reset.edges('A'));
    Ok(())
}
