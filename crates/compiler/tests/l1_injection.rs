//! UC27 的真实 L1 闭环注入，使用固定负载的 M2 工程副本。
use anyhow::Result;
use ddea_compiler::l1_injection::Bench;
use ddea_control::injection::{InvalidReason, Quantity, Stimulus, SweepConfig, sweep};
use ddea_project::{prepare_input, read_project};
use serde_json::{Value, json};
use std::f64::consts::TAU;
use std::path::Path;

fn spec() -> Value {
    json!({"format":"ddea.l1-injection/1","project":"injection-buck.ddec","instance":["ctrl_pi"],
        "command":"duty","feedback":"measurement","enable":"enable","inductor":"L1",
        "operatingPoint":"24 V / 12 V / 12 Ω","unit":"1","direction":"add",
        "quantity":"loop_gain","frequenciesHz":[500,1000,2000],"amplitude":0.002,
        "periodPs":10000000,"warmupTicks":5000,"stableCycles":2,"maxSettleCycles":80,
        "measureCycles":3,"settleRtol":0.003,"linearityRtol":0.02,"minInput":1e-9})
}

fn bench(spec: &Value, edit: impl FnOnce(&mut Value)) -> Result<Bench> {
    let mut project = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/control/unified/joint")
            .join(spec["project"].as_str().unwrap()),
    )?;
    edit(&mut project.document);
    let (root, snapshot) = prepare_input(&project)?;
    Bench::new(&snapshot, &root, spec)
}

#[test]
fn uc27_m2_return_ratio_uses_real_gate_commands() -> Result<()> {
    let mut bench = bench(&spec(), |_| {})?;
    let cfg = SweepConfig {
        quantity: Quantity::NegativeFeedbackReturn,
        amplitude: 0.002,
        max_settle_cycles: 80,
        settle_rtol: 0.003,
        ..SweepConfig::default()
    };
    let mut warmup = 0;
    let mut calls = 0;
    let points = sweep(&[TAU * 500., TAU * 1000., TAU * 2000.], cfg, |s| {
        let n = (s.period_s() * 1e5).round() as usize;
        let mut k = s.cycle * n + usize::from(s.cycle != 0);
        let samples = bench
            .cycle(s, &mut |row| {
                if row["warmup"] == true {
                    assert_eq!(row["delta"], 0.);
                    assert_eq!(row["tick"], warmup * 10_000_000u64);
                    warmup += 1;
                    return Ok(());
                }
                assert_eq!(row["tick"], (5000 + k as u64) * 10_000_000);
                assert_eq!(row["applied"], row["loaded"]);
                assert_eq!(row["gate"], true);
                assert_eq!(row["limited"], false);
                assert_eq!(row["modeChanged"], false);
                k += 1;
                calls += 1;
                Ok(())
            })
            .map_err(|e| format!("{e:#}"))?;
        assert_eq!(samples.len(), n + 1);
        Ok(samples)
    })
    .map_err(anyhow::Error::msg)?;
    assert_eq!(warmup, 5000);
    let mut count = 0;
    for p in points {
        let n = (TAU * 1e5 / p.omega_rad_s).round() as usize;
        count += (p.full.cycles + p.half.cycles) * n + 2;
        if n == 50 {
            assert_eq!(p.reasons, [InvalidReason::Unsettled]);
            assert!(p.response.is_none());
            continue;
        }
        let result = p.response.unwrap_or_else(|| panic!("{p:?}"));
        let (db, phase) = if n == 200 {
            (-9.57684830, -20.89930602)
        } else {
            (4.60028967, -37.39437919)
        };
        assert!((result.gain_db() - db).abs() < 1e-5 && (result.phase_deg() - phase).abs() < 1e-5);
        println!(
            "{} Hz，{} dB，{}°，原幅 {} 周期，半幅 {} 周期",
            p.omega_rad_s / TAU,
            result.gain_db(),
            result.phase_deg(),
            p.full.cycles,
            p.half.cycles
        );
    }
    assert_eq!(calls, count);
    Ok(())
}

#[test]
fn uc27_light_load_crosses_conduction_modes() -> Result<()> {
    let mut cfg = spec();
    cfg["project"] = json!("light.ddec");
    cfg["operatingPoint"] = json!("24 V / 12 V / 30 Ω");
    cfg["amplitude"] = json!(0.005);
    let mut bench = bench(&cfg, |_| {})?;
    let mut changed = 0;
    let mut stable = 0;
    let mut roots = 0;
    let mut warm_last = None;
    let mut first = None;
    let points = sweep(
        &[TAU * 1000.],
        SweepConfig {
            quantity: Quantity::NegativeFeedbackReturn,
            amplitude: 0.005,
            max_settle_cycles: 12,
            settle_rtol: 0.003,
            ..SweepConfig::default()
        },
        |s| {
            bench
                .cycle(s, &mut |row| {
                    if row["warmup"] == true {
                        assert_eq!(row["modeChanged"], false);
                        warm_last = row["current"].as_f64();
                    } else if row["modeChanged"] == true {
                        first.get_or_insert_with(|| row["tick"].as_u64().unwrap());
                        changed += 1;
                        roots += row["events"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|e| e["kind"] == "root")
                            .count();
                    } else {
                        stable += 1;
                    }
                    Ok(())
                })
                .map_err(|e| format!("{e:#}"))
        },
    )
    .map_err(anyhow::Error::msg)?;
    assert!(warm_last.is_some_and(|a| a > 0.09));
    assert!(first.is_some_and(|tick| tick > 50_000_000_000));
    assert!(stable > 0 && changed > 0 && changed == roots);
    assert!(points[0].reasons.contains(&InvalidReason::ModeChanged));
    assert!(points[0].response.is_none());
    Ok(())
}

fn short_spec() -> Value {
    let mut cfg = spec();
    cfg["warmupTicks"] = json!(2);
    cfg["frequenciesHz"] = json!([2000]);
    cfg
}

fn stimulus() -> Stimulus {
    Stimulus {
        omega_rad_s: TAU * 2000.,
        amplitude: 0.002,
        cycle: 0,
    }
}

#[test]
fn uc27_driver_and_instance_bind_by_route_after_renaming() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/control/unified/joint");
    std::fs::copy(
        source.join("buck-model.json"),
        dir.path().join("buck-model.json"),
    )?;
    let mut project = read_project(source.join("injection-buck.ddec"))?;
    project.source = dir.path().join("renamed.ddec");
    let mut template = read_project(source.join("controller.ddea"))?.document;
    let mut cfg = short_spec();
    let doc = &mut project.document;
    cfg["instance"] = json!(["reg"]);
    cfg["inductor"] = json!("coil");
    cfg["command"] = json!("ratio");
    cfg["feedback"] = json!("sense");
    cfg["enable"] = json!("on");
    doc["instances"][0]["instanceId"] = json!("reg");
    for edge in doc["connections"].as_array_mut().unwrap() {
        for key in ["from", "to"] {
            if edge[key]["instanceId"] == "ctrl_pi" {
                edge[key]["instanceId"] = json!("reg");
                rename_port(&mut edge[key]["portId"]);
            }
        }
    }
    for p in template["ports"].as_array_mut().unwrap() {
        rename_port(&mut p["portId"]);
        if let Some(inputs) = p.get_mut("directInputs").and_then(Value::as_array_mut) {
            for pin in inputs {
                rename_port(pin);
            }
        }
    }
    template["components"][1]["id"] = json!("regulator");
    for edge in template["controlLinks"].as_array_mut().unwrap() {
        for key in ["from", "to"] {
            rename_port(&mut edge[key]["portId"]);
            if edge[key]["componentId"] == "controller" {
                edge[key]["componentId"] = json!("regulator");
            }
        }
    }
    doc["components"][1]["drive"] = json!("pulse");
    doc["experiment"]["coupling"]["drivers"][0]["id"] = json!("pulse");
    doc["components"][2]["id"] = json!("freewheel");
    doc["components"][3]["id"] = json!("coil");
    let file = dir.path().join("controller.ddea");
    std::fs::write(&file, serde_json::to_vec(&template)?)?;
    let (root, snapshot) = prepare_input(&project)?;
    let mut job = Bench::new(&snapshot, &root, &cfg)?;
    let samples = job.cycle(stimulus(), &mut |row| {
        assert!(
            row["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["source"] == "pwm.load"
                    && v["drive"] == "pulse"
                    && v["right"] == row["applied"])
        );
        Ok(())
    })?;
    assert_eq!(samples.len(), 51);
    template["components"][0]["weights"]["in2"] = json!(1.);
    std::fs::write(&file, serde_json::to_vec(&template)?)?;
    let (_, bad) = prepare_input(&project)?;
    assert!(Bench::new(&bad, &root, &cfg).is_err());
    template["components"][0]["weights"]["in2"] = json!(-1.);
    template["components"][2]["value"] = json!(0.);
    std::fs::write(&file, serde_json::to_vec(&template)?)?;
    let (_, off) = prepare_input(&project)?;
    let mut job = Bench::new(&off, &root, &cfg)?;
    let samples = job.cycle(stimulus(), &mut |row| {
        assert_eq!(row["enabled"], false);
        assert_eq!(row["gate"], false);
        assert_eq!(row["applied"], 0.);
        assert!(row["loaded"].as_f64().unwrap() > 0.);
        Ok(())
    })?;
    assert!(
        samples
            .iter()
            .all(|s| s.mode_changed && s.input == 0. && !s.lost_lock)
    );
    Ok(())
}

fn rename_port(v: &mut Value) {
    match v.as_str() {
        Some("measurement") => *v = json!("sense"),
        Some("duty") => *v = json!("ratio"),
        Some("enable") => *v = json!("on"),
        _ => {}
    }
}

#[test]
fn uc27_actual_limiting_and_measurement_definitions() -> Result<()> {
    for quantity in ["plant", "closed_loop", "loop_gain"] {
        let mut cfg = short_spec();
        cfg["quantity"] = json!(quantity);
        let mut job = bench(&cfg, |doc| {
            doc["instances"][0]["overrides"]["initialIntegral"] = json!(0.8)
        })?;
        let mut rows = Vec::new();
        let samples = job.cycle(stimulus(), &mut |row| {
            if row["warmup"] == false {
                rows.push(row.clone());
            }
            Ok(())
        })?;
        assert!(samples[0].limited);
        for (s, row) in samples.iter().zip(&rows) {
            let input = if quantity == "closed_loop" {
                "delta"
            } else {
                "applied"
            };
            let output = if quantity == "loop_gain" {
                "command"
            } else {
                "feedback"
            };
            assert_eq!(row[input], s.input);
            assert_eq!(row[output], s.output);
        }
    }
    let mut job = bench(&short_spec(), |_| {})?;
    let samples = job.cycle(
        Stimulus {
            amplitude: 0.8,
            ..stimulus()
        },
        &mut |_| Ok(()),
    )?;
    assert!(samples.iter().any(|s| s.limited && s.input == 1.));
    assert!(samples.iter().any(|s| s.limited && s.input == 0.));
    Ok(())
}

#[test]
fn uc27_rejects_wrong_port_mode_time_or_topology() -> Result<()> {
    for (k, v) in [
        ("instance", json!(["bad"])),
        ("inductor", json!("C1")),
        ("feedback", json!("reference")),
        ("enable", json!("duty")),
        ("periodPs", json!(2)),
        ("direction", json!("subtract")),
    ] {
        let mut cfg = short_spec();
        cfg[k] = v;
        assert!(bench(&cfg, |_| {}).is_err(), "{k}");
    }
    assert!(bench(&short_spec(), |doc| doc["components"][3]["p"] = json!("in")).is_err());
    assert!(
        bench(
            &short_spec(),
            |doc| doc["experiment"]["coupling"]["drivers"][0]["mode"] = json!("synchronous")
        )
        .is_err()
    );
    assert!(
        bench(
            &short_spec(),
            |doc| doc["experiment"]["coupling"]["measurements"][0]["changes"] =
                json!([{"time":0.01,"value":11}])
        )
        .is_err()
    );
    let mut job = bench(&short_spec(), |_| {})?;
    assert!(
        job.cycle(
            Stimulus {
                cycle: 1,
                ..stimulus()
            },
            &mut |_| Ok(())
        )
        .is_err()
    );
    assert!(
        job.cycle(
            Stimulus {
                omega_rad_s: TAU * 1234.,
                ..stimulus()
            },
            &mut |_| Ok(())
        )
        .is_err()
    );
    Ok(())
}
