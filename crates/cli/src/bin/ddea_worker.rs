mod sampled;

use anyhow::{Context, Result, ensure};
use ddea_cli::{BUCK_START, INSTANCE_START, local_root};
use ddea_g1::BuckRun;
use sampled::{InstanceRun, SampleRun};
use serde_json::Value;
use std::path::Path;

enum Workload {
    Samples(SampleRun),
    Instances(InstanceRun),
    Buck(Box<BuckRun>),
}

impl Workload {
    fn start(payload: &Value) -> Result<(Self, Value)> {
        if payload["format"] == INSTANCE_START {
            ensure!(
                payload.as_object().is_some_and(|m| m.len() == 2),
                "Invalid instance envelope"
            );
            let (run, info) = InstanceRun::start(&payload["snapshot"])?;
            Ok((Self::Instances(run), info))
        } else if payload.get("format").is_some() {
            let observations = payload.get("voltageObservations");
            ensure!(
                payload["format"] == BUCK_START
                    && payload
                        .as_object()
                        .is_some_and(|m| m.len() == 3 + usize::from(observations.is_some())),
                "Invalid Buck start envelope"
            );
            let root = Path::new(
                payload["projectRoot"]
                    .as_str()
                    .context("Missing project root")?,
            );
            ensure!(local_root(root), "Expected a local project root");
            let (mut run, mut info) = BuckRun::start(&payload["snapshot"], root)?;
            if let Some(request) = observations {
                let plan = ddea_project::VoltageObservations::parse(
                    request,
                    &payload["snapshot"]["model"],
                )?;
                info["voltageObservations"] = serde_json::json!(plan);
                run.set_voltage_observations(plan)?;
            }
            Ok((Self::Buck(Box::new(run)), info))
        } else {
            let (run, info) = SampleRun::start(payload)?;
            Ok((Self::Samples(run), info))
        }
    }

    fn dispatch(&mut self, cmd: &str) -> Result<Value> {
        match (self, cmd) {
            (Self::Instances(run), "step") => run.step(),
            (Self::Instances(run), _) => run.boundary(cmd),
            (Self::Samples(run), "step") => run.step(),
            (Self::Samples(run), _) => run.boundary(cmd),
            (Self::Buck(run), "step") => run.step(),
            (Self::Buck(run), _) => run.boundary(cmd),
        }
    }
}

fn main() {
    if !std::env::args_os().skip(1).eq(["--worker"]) {
        std::process::exit(1);
    }
    let mut active = None;
    let status = ddea_runtime::serve_worker(|cmd, payload| {
        if cmd == "start" {
            ensure!(active.is_none(), "Workload already started");
            let (run, mut info) = Workload::start(payload)?;
            info["pid"] = std::process::id().into();
            active = Some(run);
            Ok(info)
        } else {
            active.as_mut().context("Missing workload")?.dispatch(cmd)
        }
    });
    drop(active);
    std::process::exit(status);
}
