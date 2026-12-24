//! The original platform input-only and sampled PI profiles. Only `step`
//! advances time; the transport handles duplicate requests before dispatch.
use anyhow::{Context, Error, Result, ensure};
use ddea_control::{DiscretePi, PiConfig};
use ddea_project::InstanceState;
use ddea_record::InstanceSamples;
use serde_json::{Value, json};

pub struct SampleRun {
    samples: Vec<f64>,
    period: f64,
    index: usize,
    previous: Option<f64>,
    controller: Option<(DiscretePi, f64)>,
}

fn number(v: &Value) -> Result<f64> {
    v.as_f64()
        .filter(|n| n.is_finite())
        .context("Expected a finite number")
}

pub struct InstanceRun {
    program: InstanceSamples,
    slots: Box<[InstanceState<f64>]>,
    index: usize,
}

impl InstanceRun {
    pub fn start(snapshot: &Value) -> Result<(Self, Value)> {
        // No live template reads, including when a worker is started for replay.
        let program = InstanceSamples::compile(snapshot)?;
        let slots = program.plan.new_run_with(|_| 0.0);
        let info = json!({"steps":program.samples.len(), "workload":"instance-samples"});
        Ok((
            Self {
                program,
                slots,
                index: 0,
            },
            info,
        ))
    }

    pub fn step(&mut self) -> Result<Value> {
        self.slots[0].state = *self
            .program
            .samples
            .get(self.index)
            .context("Sample workload exhausted")?;
        let mut values = json!({});
        let mut units = json!({});
        let mut events = Vec::new();
        for op in &self.program.order {
            let input = self.slots[op.input].state;
            let slot = &mut self.slots[op.slot];
            let probe = &self.program.plan.instances[op.slot].probes[0];
            let scaled = input * slot.parameters["gain"];
            let output = if op.accumulate {
                slot.state + scaled
            } else {
                scaled
            };
            ensure!(output.is_finite(), "Nonfinite output: {}", probe.key);
            slot.state = output;
            if let Some(left) = slot.probes[probe.slot].replace(output)
                && left != output
            {
                events.push(json!({"source":probe.key,"left":left,"right":output}));
            }
            values[&probe.key] = output.into();
            units[&probe.key] = probe.unit.clone().into();
        }
        let time = self.index as f64 * self.program.period;
        self.index += 1;
        Ok(
            json!({"s":self.index,"time":time,"microstep":0,"values":values,"units":units,"events":events}),
        )
    }

    pub fn boundary(&self, command: &str) -> Result<Value> {
        ensure!(
            command != "finish" || self.index == self.program.samples.len(),
            "Cannot finish with pending samples"
        );
        Ok(json!({"s":self.index}))
    }
}

impl SampleRun {
    pub fn start(model: &Value) -> Result<(Self, Value)> {
        let experiment = &model["experiment"];
        let work = &experiment["workload"];
        let pi = work["kind"] == "pi-samples";
        ensure!(
            (pi && model["kind"] == "control")
                || (work["kind"] == "stimulus" && model["kind"] == "circuit"),
            "Unsupported sampled workload"
        );
        let input = work["samples"]
            .as_array()
            .filter(|v| (1..=100_000).contains(&v.len()))
            .context("Expected 1..100000 samples")?;
        let samples = input.iter().map(number).collect::<Result<Vec<_>>>()?;
        let clocks = model["clocks"]
            .as_array()
            .filter(|v| v.len() == 1)
            .context("Expected one sample clock")?;
        let period = number(&clocks[0]["period"])?;
        ensure!(
            period > 0.0 && period * (samples.len() - 1) as f64 <= number(&experiment["endTime"])?,
            "Sample times outside the experiment"
        );
        let signal = if pi { "vout" } else { "duty" };
        ensure!(work["signal"] == signal, "Unknown stimulus input");
        let require_port = |id: &str, direction: &str, unit: &str| -> Result<()> {
            let ports = model["ports"].as_array().context("Missing ports")?;
            ensure!(
                ports.iter().any(|port| port["portId"] == id
                    && port["direction"] == direction
                    && port["kind"] == "signal"
                    && port["dtype"] == "double"
                    && port["width"] == 1
                    && port["unit"] == unit
                    && port["clockId"] == clocks[0]["clockId"]),
                "Incompatible sampled port: {id}"
            );
            Ok(())
        };
        require_port(signal, "input", if pi { "V" } else { "1" })?;
        let controller = if pi {
            require_port("duty", "output", "1")?;
            let parts = model["components"]
                .as_array()
                .filter(|v| v.len() == 1 && v[0]["type"] == "PI")
                .context("Expected one PI controller")?;
            let block = &parts[0];
            let config = PiConfig {
                kp: number(&block["kp"])?,
                ki: number(&block["ki"])?,
                bias: number(&block["bias"])?,
                lower: number(&block["min"])?,
                upper: number(&block["max"])?,
            };
            let controller =
                DiscretePi::new(config, number(&block["initialIntegral"])?).map_err(Error::msg)?;
            Some((controller, number(&block["target"])?))
        } else {
            ensure!(
                samples.iter().all(|x| (0.0..=1.0).contains(x)),
                "Duty outside [0,1]"
            );
            None
        };
        let info = json!({"steps":samples.len(),"workload":work["kind"]});
        Ok((
            Self {
                samples,
                period,
                index: 0,
                previous: None,
                controller,
            },
            info,
        ))
    }

    pub fn step(&mut self) -> Result<Value> {
        let sample = *self
            .samples
            .get(self.index)
            .context("Sample workload exhausted")?;
        let time = self.period * self.index as f64;
        let mut values = json!({});
        let mut units = json!({"duty":"1"});
        let duty = if let Some((controller, target)) = &mut self.controller {
            values["vout"] = sample.into();
            units["vout"] = "V".into();
            controller
                .step(*target, sample, self.period)
                .map_err(Error::msg)?
                .duty
        } else {
            sample
        };
        values["duty"] = duty.into();
        let events = match self.previous.replace(duty) {
            Some(left) if left != duty => json!([{"source":"duty","left":left,"right":duty}]),
            _ => json!([]),
        };
        self.index += 1;
        Ok(
            json!({"s":self.index,"time":time,"microstep":0,"values":values,"units":units,"events":events}),
        )
    }

    pub fn boundary(&self, command: &str) -> Result<Value> {
        ensure!(
            command != "finish" || self.index == self.samples.len(),
            "Cannot finish with pending samples"
        );
        Ok(json!({"s":self.index}))
    }
}
