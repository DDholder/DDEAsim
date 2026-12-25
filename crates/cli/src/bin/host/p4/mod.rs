//! Device CLI: solver grants are command-line inputs, never project fields.
mod jobs;
mod solver;
mod trace;

use super::{Failure, Reply, reserve_output};
use anyhow::{Context, Result, ensure};
use ddea_project::{local_root, read_json};
use ddea_runtime::{device, window};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use solver::Solver;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, absolute};
use uuid::Uuid;

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn save(dir: &Path, name: &str, value: &Value) -> Result<()> {
    let mut file = BufWriter::new(File::create_new(dir.join(name))?);
    serde_json::to_writer(&mut file, value)?;
    file.flush()?;
    file.get_ref().sync_all()?;
    Ok(())
}

fn prepare(config: &Value, base: &Path, replay: Option<Value>) -> Result<Value> {
    let mut plan = device::prepare(config, base, replay.as_ref())?;
    if let Some(window) = replay {
        plan["replay"] = window;
    }
    plan["config"] = config.clone();
    plan["ok"] = true.into();
    Ok(plan)
}

fn solve(solver: &Solver, dir: &Path, plan: Value, cancelled: &dyn Fn() -> bool) -> Result<Value> {
    let id = Uuid::new_v4().to_string();
    save(dir, "plan.json", &plan)?;
    let mut summary = json!({"format":"ddea.l2/1","runId":id,"model":plan["model"],
        "openLoop":plan.get("replay").is_some(),"replay":plan["replay"],"diff":plan["diff"]});
    let mut execute = || -> Result<Value> {
        let mut wave = solver.run(
            dir,
            plan["netlist"].as_str().context("Missing deck")?,
            cancelled,
        )?;
        summary["model"]["convergence"] = "converged".into();
        summary["solver"] = wave["solver"].clone();
        summary["process"] = wave["process"].clone();
        let metrics = trace::analyze(&mut wave, &plan)?;
        summary["initialization"] = wave["initialization"].clone();
        summary["samples"] = json!(wave["timeS"].as_array().unwrap().len());
        summary["timeBase"] = wave["timeBase"].clone();
        summary["units"] = wave["units"].clone();
        save(dir, "waves.json", &wave)?;
        ensure!(!cancelled(), "Cancelled before publication");
        Ok(metrics)
    };
    match execute() {
        Ok(metrics) => {
            summary["metrics"] = metrics;
            summary["status"] = "completed".into();
            summary["ok"] = true.into();
        }
        Err(err) => {
            summary["ok"] = false.into();
            summary["status"] = if cancelled() { "cancelled" } else { "failed" }.into();
            summary["reason"] = format!("{err:#}").into();
            save(dir, "manifest.json", &summary)?;
            return Err(err);
        }
    }
    save(dir, "manifest.json", &summary)?;
    Ok(summary)
}

pub(super) fn dispatch(command: &str, input: &Path, args: &[OsString]) -> Reply {
    let usage = || {
        Failure::new(
            1,
            input,
            "usage",
            "",
            "device-preview <config> [--record <run> --window <selection>] | device <config> --out <new> --spice <dll> --sha256 <digest> [--record <run> --window <selection>] | batch <spec> --out <new> [--spice <dll> --sha256 <digest>]",
        )
    };
    let invalid = |e| Failure::from_error(2, input, "device.invalid", e);
    let mut options = BTreeMap::new();
    for pair in args.chunks(2) {
        let key = pair[0].to_str().ok_or_else(usage)?;
        let value = pair.get(1).filter(|v| !v.is_empty()).ok_or_else(usage)?;
        if !matches!(
            key,
            "--out" | "--spice" | "--sha256" | "--record" | "--window"
        ) || options.insert(key, value).is_some()
        {
            return Err(usage());
        }
    }
    let preview = command == "device-preview";
    let batch = command == "batch";
    let path = |key: &str| options.get(key).map(Path::new);
    let out = path("--out");
    let record = path("--record");
    let window = path("--window");
    let library = path("--spice");
    let grant = options.get("--sha256");
    if preview == out.is_some()
        || record.is_some() != window.is_some()
        || (batch && record.is_some())
        || library.is_some() != grant.is_some()
        || (preview && library.is_some())
        || (command == "device" && library.is_none())
    {
        return Err(usage());
    }
    let input = absolute(input).map_err(|e| invalid(e.into()))?;
    if !local_root(&input) {
        return Err(usage());
    }
    let base = input.parent().ok_or_else(usage)?;
    let config = read_json(&input).map_err(invalid)?;
    let plan = if batch {
        ddea_runtime::batch::validate(&config)
            .map_err(|e| Failure::from_error(2, &input, "batch.invalid", e))?;
        None
    } else {
        let replay = record
            .zip(window)
            .map(|(dir, selection)| window::extract(dir, &read_json(selection)?))
            .transpose()
            .map_err(|e| Failure::from_error(3, &input, "window.invalid", e))?;
        Some(prepare(&config, base, replay).map_err(invalid)?)
    };
    let Some(out) = out else {
        return plan.ok_or_else(usage);
    };
    let solver = library
        .zip(grant)
        .map(|(dll, hash)| Solver::authorize(dll, hash.to_str().context("Invalid SHA256")?))
        .transpose()
        .map_err(|e| Failure::from_error(5, &input, "trust.denied", e))?;
    let out = absolute(out).map_err(|e| invalid(e.into()))?;
    reserve_output(&out, record)
        .map_err(|e| Failure::from_error(4, &out, "output.create", e.into()))?;
    if let Some(plan) = plan {
        return solve(solver.as_ref().ok_or_else(usage)?, &out, plan, &|| {
            out.join("CANCEL").exists()
        })
        .map_err(|e| Failure::from_error(6, &out, "device.failed", e));
    }
    let response = jobs::run(&config, base, &out, solver.as_ref())
        .map_err(|e| Failure::from_error(4, &out, "batch.output", e))?;
    if response["success"] == true {
        Ok(response)
    } else {
        Err(Failure {
            status: 6,
            response,
        })
    }
}
