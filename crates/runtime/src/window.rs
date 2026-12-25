//! Read-only G1 Buck → L2 open-loop excitation. Times on the source record
//! are absolute; SPICE starts at zero at `originTick`, before the selected span.
use anyhow::{Context, Result, ensure};
use ddea_project::{local_root, read_json, verify_snapshot};
use ddea_record::verify_record;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

// buck-g1/1 samples [time, vout, iL, actual high gate] at each 100 ns tick.
const TICK_SECONDS: f64 = 1e-7;
const LOAD_TICK: u64 = 50_000;
const END_TICK: u64 = 200_000;

fn seconds(tick: u64) -> f64 {
    tick as f64 * TICK_SECONDS
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    start_tick: u64,
    end_tick: u64,
    #[serde(default)]
    pre_run_ticks: u64,
}

impl Request {
    fn origin(&self) -> Result<u64> {
        let origin = self
            .start_tick
            .checked_sub(self.pre_run_ticks)
            .context("window: pre-run starts before the first L1 sample")?;
        ensure!(
            self.start_tick < self.end_tick && self.end_tick <= END_TICK,
            "window: expected 0 <= startTick < endTick <= {END_TICK}"
        );
        // The converted circuit has one constant load. Never silently flatten a step.
        ensure!(
            origin >= LOAD_TICK || self.end_tick < LOAD_TICK,
            "window: pre-run and selection must not cross the load step at tick {LOAD_TICK}"
        );
        Ok(origin)
    }
}

// verify_record checks the worker identity and committed prefix, not the
// component polarities and fixed parameters required for the G1 → L2 mapping.
fn circuit(model: &Value, origin: u64) -> Result<Value> {
    let parts = model["components"]
        .as_array()
        .context("window: missing Buck components")?;
    ensure!(parts.len() == 6, "window: expected the G1 Buck network");
    let part = |id: &str, kind: &str, p: &str, n: &str| {
        parts
            .iter()
            .find(|item| {
                item["id"] == id && item["type"] == kind && item["p"] == p && item["n"] == n
            })
            .with_context(|| format!("window: missing or miswired {id} ({p} to {n})"))
    };
    let bus = &part("Vin", "Voltage", "in", "0")?["value"];
    let coil = part("L1", "L", "sw", "out")?;
    let cap = part("C1", "C", "out", "0")?;
    let load = &part("load", "R", "out", "0")?["value"];
    let switch = part("Q1", "Switch", "in", "sw")?;
    part("D1", "Diode", "0", "sw")?;
    let experiment = &model["experiment"];
    let step = &experiment["step"];
    ensure!(
        experiment["workload"]["kind"] == "buck-g1"
            && model["clocks"].as_array().is_some_and(|clocks| {
                clocks.len() == 1 && clocks[0]["period"].as_f64() == Some(1e-5)
            })
            && experiment["endTime"].as_f64() == Some(seconds(END_TICK))
            && experiment["switchFrequency"].as_f64() == Some(100_000.0)
            && switch["drive"] == "duty"
            && bus.as_f64() == Some(24.0)
            && coil["value"].as_f64() == Some(1e-4)
            && coil["initialCurrent"].as_f64() == Some(1.0)
            && cap["value"].as_f64() == Some(220e-6)
            && cap["initialVoltage"].as_f64() == Some(12.0)
            && load.as_f64() == Some(12.0)
            && step["component"] == "load"
            && step["time"].as_f64() == Some(seconds(LOAD_TICK))
            && step["value"].as_f64() == Some(6.0),
        "window: expected G1 Buck timing, drive, bus, storage and load step"
    );
    Ok(json!({
        "busV": bus, "inductanceH": coil["value"], "capacitanceF": cap["value"],
        "loadOhm": if origin >= LOAD_TICK { &step["value"] } else { load }
    }))
}

// Check even the portions outside the requested window. A valid P2 checksum
// alone does not establish G1 row semantics, event sides, or a continuous clock.
fn signals(
    frames: &[Value],
    origin: u64,
    request: &Request,
    mut initial: Value,
) -> Result<(Value, Value, Vec<Value>)> {
    let mut gates = Vec::new();
    let mut start_state = Value::Null;
    let mut tick = 0;
    let mut previous = 0; // BuckRun starts with the high switch off before tick zero.
    let mut load_seen = false;
    for frame in frames {
        let units = &frame["units"];
        ensure!(
            frame["microstep"] == 0
                && units["gate"] == "1"
                && units["iL"] == "A"
                && units["vout"] == "V",
            "window: invalid G1 microstep or signal units at commit {}",
            frame["s"]
        );
        let rows = frame["trace"].as_array().context("window: missing trace")?;
        let events = frame["events"]
            .as_array()
            .context("window: missing events")?;
        let mut edges = events.iter().filter(|e| e["source"] == "gate");
        for e in events.iter().filter(|e| e["source"] == "load") {
            ensure!(
                !load_seen
                    && e["tick"] == LOAD_TICK
                    && (tick..tick + rows.len() as u64).contains(&LOAD_TICK)
                    && e["left"].as_f64() == Some(12.0)
                    && e["right"].as_f64() == Some(6.0),
                "window: load step disagrees with frozen circuit or commit"
            );
            load_seen = true;
        }
        for row in rows {
            ensure!(
                row.as_array().is_some_and(|a| a.len() == 4)
                    && row[0].as_f64() == Some(seconds(tick))
                    && row[1].is_number()
                    && row[2].is_number(),
                "window: invalid time or missing storage state at tick {tick}"
            );
            let gate = row[3].as_u64().filter(|&g| g <= 1).with_context(|| {
                format!("window: missing or nonbinary actual gate at tick {tick}")
            })?;
            if tick == 0 {
                ensure!(
                    row[1].as_f64() == Some(12.0) && row[2].as_f64() == Some(1.0),
                    "window: initial storage disagrees with G1 snapshot"
                );
            }
            if gate != previous {
                // events.jsonl `time` denotes the commit, not the edge. Only the
                // event tick must coincide with the actual trace transition.
                let event = edges
                    .next()
                    .with_context(|| format!("window: missing gate edge at tick {tick}"))?;
                ensure!(
                    tick < END_TICK
                        && event["tick"] == tick
                        && event["left"].as_f64() == Some(previous as f64)
                        && event["right"].as_f64() == Some(gate as f64),
                    "window: gate edge tick or side mismatch at tick {tick}"
                );
                if origin < tick && tick <= request.end_tick {
                    gates.push(json!({
                        "tick": tick, "time": seconds(tick-origin), "left": previous, "right": gate
                    }));
                }
            }
            if tick == origin {
                initial["vout"] = row[1].clone();
                initial["iL"] = row[2].clone();
                initial["gate"] = gate.into();
                initial["gateLeft"] = previous.into();
            }
            if tick == request.start_tick {
                start_state = json!({"vout":row[1], "iL":row[2], "gate":gate, "gateLeft":previous});
            }
            previous = gate;
            tick += 1;
        }
        let last = rows.last().context("window: empty trace")?;
        let values = &frame["values"];
        ensure!(
            edges.next().is_none()
                && frame["time"] == last[0]
                && values["vout"] == last[1]
                && values["iL"] == last[2]
                && values["gate"] == last[3],
            "window: extra gate event or inconsistent boundary at commit {}",
            frame["s"]
        );
    }
    ensure!(
        tick == END_TICK + 1 && load_seen,
        "window: incomplete Buck timeline or missing load step"
    );
    Ok((initial, start_state, gates))
}

/// Extract only from a complete, verified L1 record. `initial` is the right-side
/// state at the start of pre-run; `startState` is the target for checking the
/// L2 solution after pre-run. No convergence claim is made at extraction time.
pub fn extract(run: &Path, request: &Value) -> Result<Value> {
    ensure!(
        request.is_object(),
        "window: expected a tick selection object"
    );
    let request: Request =
        Request::deserialize(request).context("window: invalid tick selection")?;
    let origin = request.origin()?;
    let manifest = read_json(run.join("manifest.json"))?;
    ensure!(
        manifest["runId"].as_str().is_some_and(|id| !id.is_empty())
            && manifest["engine"] == "buck-g1/1",
        "window: expected a G1 Buck run identity"
    );
    let root = Path::new(
        manifest["projectRoot"]
            .as_str()
            .context("window: missing project root")?,
    );
    ensure!(
        local_root(root),
        "window: expected a local absolute project root"
    );
    let frozen = read_json(run.join("snapshot/input.json"))?;
    ensure!(
        frozen["digest"] == manifest["digest"],
        "window: snapshot digest mismatch"
    );
    let snapshot = verify_snapshot(&frozen, root)?;
    let initial = circuit(&snapshot["model"], origin)?;
    let frames = verify_record(run, &manifest, &snapshot)?;
    let (initial, start_state, gates) = signals(&frames, origin, &request, initial)?;
    Ok(json!({
        "initial":initial,"startState":start_state,"gates":gates,
        "openLoop":true, "side":"right", "tickSeconds":TICK_SECONDS,
        "originTick":origin, "originSeconds":seconds(origin),
        "startTick":request.start_tick, "startSeconds":seconds(request.start_tick),
        "endTick":request.end_tick, "endSeconds":seconds(request.end_tick),
        "preRunTicks":request.pre_run_ticks, "preRunSeconds":seconds(request.pre_run_ticks),
        "durationSeconds":seconds(request.end_tick-origin),
        "tolerances":{"iLA":0.1,"voutV":0.1},
        "source":{"runId":manifest["runId"], "digest":manifest["digest"], "S":manifest["S"], "D":manifest["D"]}
    }))
}

#[cfg(test)]
mod tests;
