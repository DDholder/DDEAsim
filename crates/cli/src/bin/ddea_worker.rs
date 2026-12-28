mod sampled;

use anyhow::{Context, Result, ensure};
use ddea_cli::{BUCK_START, CIRCUIT_START, INSTANCE_START, local_root};
use ddea_compiler::CircuitRun;
use ddea_g1::BuckRun;
use sampled::{InstanceRun, SampleRun};
use serde_json::{Value, json};
use std::path::Path;

enum Workload {
    Samples(SampleRun),
    Instances(InstanceRun),
    Buck(Box<BuckRun>),
    Circuit(Box<CircuitWorker>),
    Control(Box<IndependentWorker>),
}

struct IndependentWorker {
    run: ddea_compiler::independent::Independent,
    trace: ddea_record::control::Trace,
    steps: u64,
    committed: u64,
}

impl IndependentWorker {
    fn start(payload: &Value) -> Result<(Self, Value)> {
        ddea_record::control::verify_start(payload)?;
        let snapshot = &payload["snapshot"];
        // 在离散化和直通环矩阵分配之前拦截超预算记录。
        let (info, run) = ddea_record::control::prepare_worker(snapshot, |plan| {
            ddea_compiler::independent::Independent::compile(snapshot, plan)
        })?;
        let trace = ddea_record::control::Trace::new(snapshot, &info)?;
        let steps = info["steps"].as_u64().context("独立控制缺少提交帧数。")?;
        Ok((
            Self {
                run,
                trace,
                steps,
                committed: 0,
            },
            info,
        ))
    }
    fn dispatch(&mut self, cmd: &str) -> Result<Value> {
        if cmd != "step" {
            ensure!(
                cmd != "finish" || self.steps == self.committed,
                "独立控制尚未完成全部提交。"
            );
            return Ok(json!({"s":self.committed}));
        }
        let frame = self.run.step()?;
        self.trace.observe(&frame)?;
        self.committed += 1;
        Ok(frame)
    }
}

struct CircuitWorker {
    run: CircuitRun,
    steps: u64,
    committed: u64,
    trace: ddea_record::CircuitTrace,
}

impl CircuitWorker {
    fn start(payload: &Value) -> Result<(Self, Value)> {
        ensure!(
            payload.as_object().is_some_and(|m| m.len() == 4),
            "通用电路启动包含有未授权字段。"
        );
        let root = Path::new(payload["projectRoot"].as_str().context("缺少工程目录。")?);
        ensure!(local_root(root), "工程目录必须是本地绝对路径。");
        let snapshot = ddea_project::verify_snapshot(&payload["snapshot"], root)?;
        ensure!(
            ddea_record::is_circuit_l1(&snapshot),
            "通用电路启动包的实验类型不匹配。"
        );
        let (trace, info) =
            ddea_record::CircuitTrace::for_worker(&snapshot, &payload["planDigest"])?;
        let steps = info["steps"].as_u64().context("缺少电路提交帧数。")?;
        let (run, _) = CircuitRun::initialize_checked(&snapshot, root, &info)?.accept_initial()?;
        Ok((
            Self {
                run,
                steps,
                committed: 0,
                trace,
            },
            info,
        ))
    }

    fn dispatch(&mut self, cmd: &str) -> Result<Value> {
        if cmd != "step" {
            ensure!(
                cmd != "finish" || self.committed == self.steps,
                "电路尚未完成全部提交。"
            );
            return Ok(json!({"s":self.committed}));
        }
        ensure!(self.committed < self.steps, "电路已经到达终点。");
        let frame = self.trace.observe_sample(self.run.step()?)?;
        self.committed += 1;
        Ok(frame)
    }
}

impl Workload {
    fn start(payload: &Value) -> Result<(Self, Value)> {
        if payload["format"] == ddea_cli::CONTROL_START {
            let snapshot = &payload["snapshot"];
            let error = match IndependentWorker::start(payload) {
                Err(e) => e,
                Ok((run, info)) => return Ok((Self::Control(Box::new(run)), info)),
            };
            let failure = ddea_project::control_inspection::failure(
                &error,
                snapshot["model"]["projectId"].as_str().unwrap_or("工程"),
                &snapshot["model"],
                "history",
            );
            anyhow::bail!("{}", failure["diagnostics"]);
        }
        if payload["format"] == CIRCUIT_START {
            let (run, info) = CircuitWorker::start(payload)?;
            Ok((Self::Circuit(Box::new(run)), info))
        } else if payload["format"] == INSTANCE_START {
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
            (Self::Control(run), _) => run.dispatch(cmd),
            (Self::Circuit(run), _) => run.dispatch(cmd),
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
