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
        let info = ddea_record::circuit_worker(&snapshot)?;
        ensure!(
            info["planDigest"].is_string() && payload["planDigest"] == info["planDigest"],
            "冻结电路和启动计划不一致。"
        );
        let trace = ddea_record::CircuitTrace::new(&snapshot, &info)?;
        let steps = info["steps"].as_u64().context("缺少电路提交帧数。")?;
        // 运行时对象只在隔离工作进程内构建。启动包不能携带已编译对象或授权结论。
        let (run, report) = CircuitRun::start(&snapshot, root)?;
        for key in ["planDigest", "samples", "channels", "endTime"] {
            ensure!(
                report[key] == info[key],
                "求解器与冻结电路计划不一致，字段 {key}。"
            );
        }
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
