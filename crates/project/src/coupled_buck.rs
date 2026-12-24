//! The only composed graph supported by the fixed G1 switching solver.
//! Compile the frozen tree, never a projection that drops the controller.
use crate::{Diagnostics, Instance, InstancePlan, Snapshot, instance_plan};
use anyhow::Result;
use serde_json::{Value, json};

#[derive(Debug)]
pub struct CoupledBuck {
    pub plan: InstancePlan,
    pub kp: f64,
    pub ki: f64,
    pub bias: f64,
}

fn invalid(pointer: &str, message: &str) -> anyhow::Error {
    Diagnostics::one("trust.denied", pointer, message).into()
}

fn interface(doc: &Value, instance: &Instance, circuit: bool) -> Result<()> {
    let clocks = &doc["clocks"];
    if instance.effective.fidelity != "L1"
        || clocks.as_array().map(Vec::len) != Some(1)
        || clocks[0]["period"].as_f64() != Some(1e-5)
    {
        return Err(invalid("/clocks", "Expected L1 at 100 kHz"));
    }
    let ports = doc["ports"].as_array().expect("validated ports");
    let port = |id: &str, unit: &str, input: bool| {
        ports.iter().any(|p| {
            p["portId"] == id
                && p["clockId"] == clocks[0]["clockId"]
                && p["kind"] == "signal"
                && p["dtype"] == "double"
                && p["width"].as_f64() == Some(1.)
                && p["unit"] == unit
                && p["direction"] == if input { "input" } else { "output" }
                && if !input && !circuit {
                    p["directInputs"] == json!(["vout"])
                } else {
                    p.get("directInputs").is_none_or(|v| v == &json!([]))
                }
        })
    };
    if ports.len() != 2 || !port("duty", "1", circuit) || !port("vout", "V", !circuit) {
        return Err(invalid("/ports", "Expected Buck vout and duty ports"));
    }
    let (id, unit, side) = if circuit {
        ("p_vout", "V", "left")
    } else {
        ("p_duty", "1", "right")
    };
    if !matches!(instance.probes.as_slice(), [p] if p.id == id && p.unit == unit
        && p.side == side && p.policy == "commit" && p.dtype == "double")
    {
        return Err(invalid("/probes", "Expected one Buck commit probe"));
    }
    Ok(())
}

// Preflight the fixed plant before reserving an output directory. The worker
// independently checks the compiled electrical network and verified card bytes.
fn plant(model: &Value, resources: &Value) -> Result<()> {
    let exp = &model["experiment"];
    let step = &exp["step"];
    if model["kind"] != "circuit"
        || exp["workload"]["kind"] != "buck-g1"
        || exp["workload"]["mode"] != "pi"
        || exp["endTime"].as_f64() != Some(0.02)
        || exp["switchFrequency"].as_f64() != Some(100_000.)
        || step["component"] != "load"
        || step["time"].as_f64() != Some(0.005)
        || step["value"].as_f64() != Some(6.)
    {
        return Err(invalid(
            "/experiment",
            "Expected G1 PI experiment and load step",
        ));
    }
    let card = &resources[0]["relativePath"];
    if resources.as_array().map(Vec::len) != Some(1)
        || !card.as_str().is_some_and(|v| v.ends_with(".json"))
        || resources[0]["restricted"] != false
        || model["resources"].as_array().map(Vec::len) != Some(1)
    {
        return Err(invalid(
            "/resources",
            "Expected one unrestricted circuit JSON card",
        ));
    }
    let parts = model["components"]
        .as_array()
        .ok_or_else(|| invalid("/components", "Missing Buck power stage"))?;
    let part = |id: &str, kind: &str, p: &str, n: &str| {
        parts
            .iter()
            .find(|c| c["id"] == id && c["type"] == kind && c["p"] == p && c["n"] == n)
    };
    if parts.len() != 6
        || !part("Vin", "Voltage", "in", "0").is_some_and(|c| c["value"].as_f64() == Some(24.))
        || !part("L1", "L", "sw", "out").is_some_and(|c| {
            c["value"].as_f64() == Some(1e-4) && c["initialCurrent"].as_f64() == Some(1.)
        })
        || !part("C1", "C", "out", "0").is_some_and(|c| {
            c["value"].as_f64() == Some(220e-6) && c["initialVoltage"].as_f64() == Some(12.)
        })
        || !part("load", "R", "out", "0").is_some_and(|c| c["value"].as_f64() == Some(12.))
        || !part("Q1", "Switch", "in", "sw")
            .is_some_and(|c| c["drive"] == "duty" && c["model"] == *card)
        || !part("D1", "Diode", "0", "sw").is_some_and(|c| c["model"] == *card)
    {
        return Err(invalid(
            "/components",
            "Expected the G1 Buck topology and initial state",
        ));
    }
    Ok(())
}

/// Recompute slots and effective values, including path override precedence.
/// Execution still requires the record crate's built-in field allowlist and
/// verification of model bytes against the resource lock.
pub fn compile_coupled_buck(snapshot: &Snapshot) -> Result<CoupledBuck> {
    let plan = instance_plan(snapshot)?;
    let [root, ctrl] = plan.instances.as_slice() else {
        return Err(invalid(
            "/instances",
            "Expected a circuit with one PI child",
        ));
    };
    let model = &snapshot["model"];
    let doc = &model["templates"][&ctrl.source];
    plant(model, &snapshot["resources"])?;
    interface(model, root, true)?;
    interface(doc, ctrl, false)?;
    let connected = |from: &Instance, to: &Instance, port: &str| {
        plan.connections.iter().any(|c| {
            c.owner == root.slot
                && c.from.instance == from.slot
                && c.to.instance == to.slot
                && from.ports[c.from.port] == port
                && to.ports[c.to.port] == port
        })
    };
    if plan.connections.len() != 2
        || !connected(root, ctrl, "vout")
        || !connected(ctrl, root, "duty")
    {
        return Err(invalid(
            "/connections",
            "Expected exactly circuit.vout -> PI.vout and PI.duty -> circuit.duty",
        ));
    }
    let pi = &doc["components"][0];
    if doc["kind"] != "control"
        || doc["components"].as_array().map(Vec::len) != Some(1)
        || pi["type"] != "PI"
        || pi["target"].as_f64() != Some(12.)
        || pi["initialIntegral"].as_f64() != Some(0.)
        || pi["min"].as_f64() != Some(0.05)
        || pi["max"].as_f64() != Some(0.95)
    {
        return Err(invalid(
            "/templates",
            "Expected a single 12 V PI with G1 limits",
        ));
    }
    let params = &ctrl.effective.parameters;
    if !root.effective.parameters.is_empty() || params.len() != 3 {
        return Err(invalid(
            "/parameters",
            "Expected only kp, ki and bias on PI",
        ));
    }
    let gain = |id: &str, max: f64| {
        let declared = doc["parameters"].as_array().into_iter().flatten().any(|p| {
            p["parameterId"] == id
                && p["unit"] == "1"
                && p["structural"] != true
                && p["default"].as_f64() == pi[id].as_f64()
        });
        params
            .get(id)
            .copied()
            .filter(|v| declared && (0.0..=max).contains(v))
            .ok_or_else(|| {
                invalid(
                    "/parameters",
                    &format!("Invalid PI {id} or inconsistent component default"),
                )
            })
    };
    Ok(CoupledBuck {
        kp: gain("kp", 1.)?,
        ki: gain("ki", 100.)?,
        bias: gain("bias", 1.)?,
        plan,
    })
}
