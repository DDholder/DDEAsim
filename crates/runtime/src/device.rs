//! Compile a pinned, data-only device card into a self-contained ngspice transient.
//! Only the inductive double-pulse fixture and the G1 high-side Buck are supported.
mod model;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use model::{Die, Model};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fmt::Write;
use std::path::Path;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Card {
    component_id: String,
    model: Model,
    temperature_c: f64,
    drive: Drive,
    parasitics: Parasitics,
    probes: Vec<String>,
    step_s: f64,
    double_pulse: Pulse,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Drive {
    reference: String,
    low_v: f64,
    high_v: f64,
    resistance_ohm: f64,
    rise_s: f64,
    fall_s: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Pulse {
    bus_v: f64,
    load_h: f64,
    delay_s: f64,
    first_s: f64,
    gap_s: f64,
    second_s: f64,
    tail_s: f64,
    before_s: f64,
    after_s: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Parasitics {
    drain_l: DrainL,
    shunt_c: ShuntC,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DrainL {
    policy: String,
    value_h: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ShuntC {
    policy: String,
    value_f: f64,
}

// The window reader verifies record provenance and reconstructs right-side states.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Buck {
    open_loop: bool,
    initial: Initial,
    gates: Vec<Edge>,
    tick_seconds: f64,
    pre_run_ticks: u64,
    duration_seconds: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Initial {
    bus_v: f64,
    load_ohm: f64,
    inductance_h: f64,
    capacitance_f: f64,
    i_l: f64,
    vout: f64,
    gate: u8,
}

#[derive(Deserialize)]
struct Edge {
    time: f64,
    left: u8,
    right: u8,
}

impl Pulse {
    fn edges(&self) -> Result<(Vec<Edge>, f64)> {
        ensure!(
            self.bus_v > 0. && self.load_h > 0.,
            "doublePulse busV and loadH must be positive"
        );
        let mut time = 0.;
        let mut edges = Vec::new();
        for (i, width) in [self.delay_s, self.first_s, self.gap_s, self.second_s]
            .into_iter()
            .enumerate()
        {
            ensure!(width > 0., "doublePulse delays and widths must be positive");
            time += width;
            let left = (i % 2) as u8;
            edges.push(Edge {
                time,
                left,
                right: 1 - left,
            });
        }
        ensure!(
            self.tail_s > 0.
                && self.before_s < self.first_s
                && self.after_s < self.second_s
                && self.before_s + self.after_s <= self.gap_s,
            "doublePulse integration windows cross adjacent edges or overlap"
        );
        Ok((edges, time + self.tail_s))
    }
}

impl Card {
    fn validate(&self, die: &Die) -> Result<()> {
        let d = &self.drive;
        ensure!(
            (-100.0..=250.).contains(&self.temperature_c),
            "temperatureC out of range"
        );
        ensure!(
            d.reference == "S",
            "drive.reference must be the device source S"
        );
        ensure!(
            d.low_v < die.vto && die.vto < d.high_v && d.high_v <= 50. && d.low_v >= -30.,
            "drive lowV and highV must straddle the MOS threshold"
        );
        ensure!(
            d.resistance_ohm > 0.,
            "drive.resistanceOhm must be positive"
        );
        ensure!(
            self.step_s >= 1e-13 && self.step_s <= d.rise_s.min(d.fall_s),
            "stepS must resolve positive drive riseS/fallS"
        );
        let p = &self.double_pulse;
        ensure!(
            p.before_s >= self.step_s && p.after_s >= d.rise_s.max(d.fall_s),
            "integration beforeS/afterS too short for step and drive edges"
        );
        let l = &self.parasitics.drain_l;
        let c = &self.parasitics.shunt_c;
        ensure!(
            l.value_h > 0. && c.value_f > 0.,
            "parasitics drainL.valueH and shuntC.valueF must be positive"
        );
        // Exhaustive reduction of this two-branch package: an open series lead
        // isolates the sense source; a shorted bypass identifies Q1.D with Q1.S.
        ensure!(
            l.policy != "open",
            "drainL open: disconnected D and Ids probe after folding"
        );
        ensure!(
            c.policy != "short",
            "shuntC short: D/S conflict and collapsed Vds probe after folding"
        );
        ensure!(
            matches!(l.policy.as_str(), "keep" | "short"),
            "invalid drainL.policy"
        );
        ensure!(
            matches!(c.policy.as_str(), "keep" | "open"),
            "invalid shuntC.policy"
        );
        ensure!(
            self.probes.len() == 3
                && ["Vds", "Ids", "Vgs"]
                    .iter()
                    .all(|p| self.probes.iter().any(|s| s == p)),
            "probes must map Vds (D-S), Ids (into D), Vgs (G-S) exactly once"
        );
        Ok(())
    }

    fn excitation(
        &self,
        edges: &[Edge],
        gate: u8,
        start: f64,
        stop: f64,
        replay: bool,
    ) -> Result<(String, Vec<Value>)> {
        let d = &self.drive;
        let p = &self.double_pulse;
        let level = |g| if g == 1 { d.high_v } else { d.low_v };
        ensure!(
            gate <= 1 && start >= 0. && start < stop && stop.is_finite(),
            "invalid gate or observation interval"
        );
        ensure!(
            stop < 1_000_000. * self.step_s,
            "transient must require fewer than 1000000 nominal steps including pre-run"
        );
        let mut windows = Vec::new();
        let mut pwl = format!("PWL(0 {:e}", level(gate));
        let mut current = gate;
        let mut prev_end = 0.;
        for (i, e) in edges.iter().enumerate() {
            ensure!(
                e.left == current && e.right == 1 - current && e.time > prev_end && e.time <= stop,
                "gate edge {i}: inconsistent sides, time or overlapping drive ramps"
            );
            if e.time == stop {
                break;
            }
            let ramp = if e.right == 1 { d.rise_s } else { d.fall_s };
            prev_end = e.time + ramp;
            writeln!(pwl)?;
            write!(
                pwl,
                "+ {:e} {:e} {:e} {:e}",
                e.time,
                level(current),
                prev_end,
                level(e.right)
            )?;
            current = e.right;

            // The first pulse builds load current. Measure first turn-off and
            // second turn-on only. A replay may contain no complete switching edge.
            if !replay && !matches!(i, 1 | 2) {
                continue;
            }
            let mut a = e.time - p.before_s;
            let mut b = e.time + p.after_s;
            if replay {
                if a < start.max(self.step_s) || b > stop {
                    continue;
                }
                if i > 0 {
                    a = a.max((edges[i - 1].time + e.time) * 0.5);
                }
                if let Some(next) = edges.get(i + 1) {
                    b = b.min((e.time + next.time) * 0.5);
                }
                if b < prev_end {
                    continue;
                }
            }
            windows
                .push(json!({"kind": if current == 1 {"on"} else {"off"}, "startS": a, "endS": b}));
        }
        if edges.is_empty() || edges[0].time == stop {
            write!(pwl, " {stop:e} {:e}", level(gate))?;
        }
        pwl.push(')');
        Ok((pwl, windows))
    }
}

/// All returned times are SI seconds relative to solver start (including pre-run).
/// The configuration directory is the only permitted model source root.
pub fn prepare(config: &Value, base: &Path, window: Option<&Value>) -> Result<Value> {
    let id = config["componentId"]
        .as_str()
        .unwrap_or("<missing componentId>");
    compile(config, base, window).map_err(|e| anyhow::anyhow!("{id}: {e:#}"))
}

fn compile(config: &Value, base: &Path, window: Option<&Value>) -> Result<Value> {
    let card: Card = serde_json::from_value(config.clone()).context("invalid device card")?;
    ensure!(!card.component_id.is_empty(), "empty componentId");
    let die = card.model.load(base).context("device model")?;
    card.validate(&die)?;
    let replay = window.is_some();
    let drive = &card.drive;
    let pulse = &card.double_pulse;
    let mut net = String::from("DDEA L2 inductive switching\n");
    net.push_str(&die.netlist);
    net.push_str(".model fly D (is=1e-12 rs=0.01 n=1 cjo=5e-11 tt=2e-9)\n");
    let (bus, port, source, gate, i_d, v_s, start, stop, edges) = if let Some(w) = window {
        let w: Buck = serde_json::from_value(w.clone()).context("invalid Buck window")?;
        let x = w.initial;
        ensure!(
            card.component_id == "Q1" && w.open_loop && w.tick_seconds > 0.,
            "expected open-loop Buck Q1"
        );
        ensure!(
            w.pre_run_ticks > 0,
            "Buck preRunTicks must be positive to verify the estimated internal device state"
        );
        ensure!(
            x.bus_v > 0. && x.load_ohm > 0. && x.inductance_h > 0. && x.capacitance_f > 0.,
            "invalid Buck bus, load or storage"
        );
        writeln!(
            net,
            "Dfree 0 sw fly\nLload sw out {:e} ic={:e}\nCout out 0 {:e} ic={:e}\nRload out 0 {:e}",
            x.inductance_h, x.i_l, x.capacitance_f, x.vout, x.load_ohm
        )?;
        // The die capacitances are not L1 states. Estimate their bias at the
        // right-side gate level; qualification after pre-run belongs to the host.
        let (i_d, v_s) = if x.gate == 1 {
            (x.i_l, x.bus_v - x.i_l / (die.kp * (drive.high_v - die.vto)))
        } else {
            (0., if x.i_l > 0. { -0.7 } else { x.vout })
        };
        (
            x.bus_v,
            "bus",
            "sw",
            x.gate,
            i_d,
            v_s,
            w.pre_run_ticks as f64 * w.tick_seconds,
            w.duration_seconds,
            w.gates,
        )
    } else {
        let (edges, stop) = pulse.edges()?;
        writeln!(
            net,
            "Dfree sw bus fly\nLload bus sw {:e} ic=0",
            pulse.load_h
        )?;
        (pulse.bus_v, "sw", "0", 0, 0., 0., 0., stop, edges)
    };
    let (pwl, windows) = card.excitation(&edges, gate, start, stop, replay)?;
    let v_g = v_s + if gate == 1 { drive.high_v } else { drive.low_v };
    ensure!(
        v_s.is_finite() && v_g.is_finite(),
        "non-finite package initial bias"
    );
    writeln!(
        net,
        "Vbus bus 0 {bus:e}\nVgate drv {source} {pwl}\nRg drv g {:e}",
        drive.resistance_ohm
    )?;
    let par = &card.parasitics;
    let lead = if par.drain_l.policy == "keep" {
        writeln!(
            net,
            "Ldrain {port} lead {:e} ic={i_d:e}",
            par.drain_l.value_h
        )?;
        "lead"
    } else {
        port
    };
    if par.shunt_c.policy == "keep" {
        writeln!(
            net,
            "Cshunt {lead} {source} {:e} ic={:e}",
            par.shunt_c.value_f,
            bus - v_s
        )?;
    }
    writeln!(
        net,
        "Vsense {lead} d 0\nXq d g {source} {}\nEvds vds 0 d {source} 1\nEvgs vgs 0 g {source} 1",
        card.model.subcircuit
    )?;
    let sw = if replay { v_s } else { bus };
    writeln!(
        net,
        ".ic v(d)={bus:e} v(g)={v_g:e} v(sw)={sw:e} v(bus)={bus:e}"
    )?;
    writeln!(
        net,
        ".temp {:e}\n.options method=gear maxord=2 reltol=1e-5",
        card.temperature_c
    )?;
    let extra = if replay { " i(lload) v(out)" } else { "" };
    let step = card.step_s;
    writeln!(
        net,
        ".save v(vds) i(vsense) v(vgs){extra}\n.tran {step:e} {stop:e} 0 {step:e} uic\n.end"
    )?;
    let mut model = serde_json::to_value(&card.model)?;
    model["digestFormat"] = json!("SHA-256 UTF-8 LF");
    model["syntax"] = json!("validated");
    model["convergence"] = json!("notRun");
    model["calibration"] = json!("unverified");
    Ok(json!({
        "netlist": net, "model": model, "windows": windows, "stopS": stop,
        "diff": {
            "componentId": card.component_id,
            "topology": if replay {"buckHighSide"} else {"doublePulseLowSide"},
            "replacement": "Level-1 NMOS with Cgs/Cgd/Cds and fixed freewheel diode",
            "pins": {"D": "d", "G": "g", "S": source}, "drive": config["drive"],
            "temperatureC": card.temperature_c, "parasitics": config["parasitics"],
            "foldedDrain": {"external":port, "sensePositive":lead, "senseNegative":"d"},
            "probes": {"Vds":"D-S", "Ids":"into D via Vsense", "Vgs":"G-S"},
            "initial": {"mappedL1":window.map(|w| &w["initial"]), "packageApproximation":replay,
                "drainV":bus, "gateV":v_g, "sourceV":v_s, "drainLeadA":i_d},
            "observationStartS":start, "openLoop":replay
        }
    }))
}
