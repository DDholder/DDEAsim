//! G1 Buck workload: one isolated run, committed at PWM period boundaries.

pub mod continuous;

use std::path::Path;

use anyhow::{Context, Error, Result, bail, ensure};
use ddea_control::{ControlOutput, Controller, PiConfig};
use ddea_kernel::{
    DeviceKind, Gates, Kind, Network, SwitchOptions, Transient, network_from_snapshot,
};
use serde_json::{Value, json};

pub const TICK_SECONDS: f64 = 1e-7;
pub const PERIOD: u64 = 100;
const LOAD_TICK: u64 = 50_000;
pub const END_TICK: u64 = 200_000;
pub const COMMITS: u64 = END_TICK / PERIOD + 1;

/// Routing hint only. `BuckRun::start` verifies and authorizes the full snapshot.
pub fn is_buck(snapshot: &Value) -> bool {
    snapshot.get("model").unwrap_or(snapshot)["experiment"]["workload"]["kind"] == "buck-g1"
}

/// Host-selected verification variants. There is no project option for these.
#[derive(Clone, Copy, Default)]
pub enum Variant {
    #[default]
    Normal,
    UncachedWithRejections,
    Refined,
}

impl Variant {
    fn solver_options(self) -> SwitchOptions {
        let mut options = SwitchOptions {
            tick_seconds: TICK_SECONDS,
            max_step: TICK_SECONDS,
            cache_capacity: 16,
            ..Default::default()
        };
        match self {
            Self::Normal => {}
            Self::UncachedWithRejections => options.cache_capacity = 0,
            Self::Refined => {
                options.max_step = TICK_SECONDS / 2.0;
                options.step.rtol = 1e-8;
                options.step.voltage_atol = 1e-9;
                options.step.current_atol = 1e-9;
            }
        }
        options
    }
}

// The controller is wired to fixed node and port IDs. Check the compiled
// network, not just the workload name or the shape of the source document.
fn check_profile(model: &Value, net: &Network) -> Result<()> {
    let experiment = &model["experiment"];
    let step = &experiment["step"];
    let clocks = model["clocks"].as_array().context("Missing G1 clock")?;
    ensure!(
        experiment["workload"]["kind"] == "buck-g1"
            && experiment["endTime"].as_f64() == Some(0.02)
            && experiment["switchFrequency"].as_f64() == Some(100_000.0)
            && clocks.len() == 1
            && clocks[0]["period"].as_f64() == Some(1e-5)
            && step["component"] == "load"
            && step["time"].as_f64() == Some(0.005)
            && step["value"].as_f64() == Some(6.0),
        "Expected G1 clock, end time and load step"
    );
    let clock = clocks[0]["clockId"].as_str().context("Missing clock ID")?;
    let ports = model["ports"].as_array().context("Missing G1 ports")?;
    let port = |id: &str, direction: &str, unit: &str| {
        ports.iter().any(|p| {
            p["portId"] == id
                && p["direction"] == direction
                && p["unit"] == unit
                && p["kind"] == "signal"
                && p["dtype"] == "double"
                && p["width"].as_f64() == Some(1.0)
                && p["clockId"] == clock
        })
    };
    let part = |id: &str, kind: Kind, p: &str, n: &str, value: f64| {
        net.linear
            .iter()
            .any(|e| e.id == id && e.kind == kind && e.p == p && e.n == n && e.value == value)
    };
    ensure!(
        port("duty", "input", "1")
            && port("vout", "output", "V")
            && net.linear.len() == 4
            && part("Vin", Kind::Voltage, "in", "0", 24.0)
            && part("L1", Kind::L, "sw", "out", 1e-4)
            && part("C1", Kind::C, "out", "0", 220e-6)
            && part("load", Kind::R, "out", "0", 12.0)
            && net.initial.get("L1") == Some(&1.0)
            && net.initial.get("C1") == Some(&12.0)
            && net.devices.len() == 2
            && net.devices.iter().any(|d| {
                d.kind == DeviceKind::Switch && d.p == "in" && d.n == "sw" && d.drive == "duty"
            })
            && net
                .devices
                .iter()
                .any(|d| d.kind == DeviceKind::Diode && d.p == "0" && d.n == "sw"),
        "Expected G1 Buck topology, ports and initial state"
    );
    Ok(())
}

pub struct BuckRun {
    plant: Transient,
    controller: Option<Controller>,
    output: ControlOutput,
    sequence: u64,
    tick: u64,
    voltage: f64,
    current: f64,
    square_sum: f64,
}

impl BuckRun {
    pub fn start(snapshot: &Value, root: &Path) -> Result<(Self, Value)> {
        Self::start_variant(snapshot, root, Variant::Normal)
    }

    pub fn start_variant(stored: &Value, root: &Path, variant: Variant) -> Result<(Self, Value)> {
        // Never trust the parent process's authorization or its source bytes.
        let snapshot = ddea_project::verify_snapshot(stored, root)?;
        let coupled = if snapshot["model"].get("templates").is_some() {
            Some(ddea_record::authorize_coupled_buck(&snapshot)?)
        } else {
            ddea_record::authorize_builtin(&snapshot)?;
            None
        };
        let net = network_from_snapshot(&snapshot, root)?;
        let model = &snapshot["model"];
        check_profile(model, &net)?;
        let mode = model["experiment"]["workload"]["mode"]
            .as_str()
            .context("Missing G1 mode")?;
        let plant = Transient::new(net, variant.solver_options())?;
        let mut info = json!({"steps": COMMITS, "workload": "buck-g1", "mode": mode});
        let rejected = matches!(variant, Variant::UncachedWithRejections);
        let controller = match mode {
            "open" => None,
            "pi" if let Some(pi) = coupled => {
                let config = PiConfig {
                    kp: pi.kp,
                    ki: pi.ki,
                    bias: pi.bias,
                    lower: 0.05,
                    upper: 0.95,
                };
                info["pi"] = json!({"kp": pi.kp, "ki": pi.ki, "bias": pi.bias});
                Some(Controller::with_pi(config, rejected).map_err(Error::msg)?)
            }
            "pi" | "hardware" | "native" | "native-hardware" => Some(
                Controller::new(
                    matches!(mode, "hardware" | "native-hardware"),
                    matches!(mode, "native" | "native-hardware"),
                    rejected,
                    0,
                )
                .map_err(Error::msg)?,
            ),
            _ => bail!("Unknown G1 mode"),
        };
        let run = Self {
            plant,
            controller,
            output: ControlOutput {
                high: false,
                low: true,
                duty: 0.5,
                active: 50,
                shadow: 50,
                latched: false,
                ready: false,
                written: false,
            },
            sequence: 0,
            tick: 0,
            voltage: 0.0,
            current: 0.0,
            square_sum: 0.0,
        };
        Ok((run, info))
    }

    fn sample(&mut self, events: &mut Vec<Value>) -> Result<Value> {
        let tick = self.tick;
        let mut event = |source: &str, left: f64, right: f64| {
            events.push(json!({"tick": tick, "source": source, "left": left, "right": right}));
        };
        if tick == LOAD_TICK {
            self.plant.set_resistance("load", 6.0)?;
            event("load", 12.0, 6.0);
        }
        let point = self.plant.sample();
        let previous = self.voltage;
        let v = *point.voltages.get("out").context("Missing Buck voltage")?;
        let i = *point.storage.get("L1").context("Missing Buck current")?;
        ensure!(v.is_finite() && i.is_finite(), "Invalid Buck state");
        self.voltage = v;
        self.current = i;
        if tick != 0 {
            // Exact integral of the squared linear interpolant, in tick units.
            self.square_sum += (previous * previous + previous * v + v * v) / 3.0;
        }

        // Sample continuous storage before updating the gate for [tick, tick+1).
        // The terminal sample must not initiate another ISR or PWM period.
        if tick < END_TICK {
            let old = self.output;
            if let Some(control) = &mut self.controller {
                self.output = control.step(tick, v, false).map_err(Error::msg)?;
            } else {
                self.output.high = tick % PERIOD < PERIOD / 2;
            }
            let out = self.output;
            if tick.is_multiple_of(PERIOD) {
                event("pwm.load", old.active as f64, out.active as f64);
            }
            if out.latched {
                event("adc.latch", v, v);
            }
            if out.ready {
                event("adc.ready", 0.0, 1.0);
            }
            if out.written {
                event("isr.write", old.duty, out.duty);
            }
            if old.high != out.high {
                event("gate", u8::from(old.high) as f64, u8::from(out.high) as f64);
            }
        }
        Ok(json!([
            tick as f64 * TICK_SECONDS,
            v,
            i,
            u8::from(self.output.high)
        ]))
    }

    /// Commit the initial sample or one complete period, never trial steps.
    pub fn step(&mut self) -> Result<Value> {
        ensure!(self.sequence < COMMITS, "Buck workload exhausted");
        let mut events = Vec::new();
        let mut trace = Vec::with_capacity(if self.sequence == 0 {
            1
        } else {
            PERIOD as usize
        });
        if self.sequence == 0 {
            trace.push(self.sample(&mut events)?);
        } else {
            let high = Gates::from([("duty".into(), true)]);
            let low = Gates::from([("duty".into(), false)]);
            for _ in 0..PERIOD {
                let gates = if self.output.high { &high } else { &low };
                self.plant
                    .advance((self.tick + 1) as f64 * TICK_SECONDS, gates)?;
                self.tick += 1;
                trace.push(self.sample(&mut events)?);
            }
        }
        self.sequence += 1;
        let mut frame = json!({
            "s": self.sequence, "time": self.tick as f64 * TICK_SECONDS, "microstep": 0,
            "units": {"vout": "V", "iL": "A", "gate": "1", "duty": "1", "active": "1", "shadow": "1", "calls": "1"},
            "values": {
                "vout": self.voltage, "iL": self.current, "gate": u8::from(self.output.high),
                "duty": self.output.duty, "active": self.output.active, "shadow": self.output.shadow,
                "calls": self.controller.as_ref().map_or(0, Controller::calls)
            }
        });
        frame["events"] = Value::Array(events);
        frame["trace"] = Value::Array(trace);
        if self.tick == END_TICK {
            frame["onlineVoutRms"] = json!((self.square_sum / END_TICK as f64).sqrt());
        }
        Ok(frame)
    }

    pub fn boundary(&mut self, cmd: &str) -> Result<Value> {
        ensure!(
            cmd != "finish" || self.sequence == COMMITS,
            "Invalid Buck boundary"
        );
        Ok(json!({"s": self.sequence}))
    }
}
