//! 通用 L1 的记录契约。只依据冻结输入还原通道和采样时钟，不链接数值求解器。
use crate::authorize_builtin;
use anyhow::{Context, Result};
use ddea_project::{Diagnostics, circuit_plan};
use serde_json::{Value, json};

pub fn is_circuit_l1(snapshot: &Value) -> bool {
    snapshot["model"]["experiment"]["workload"]["kind"] == "circuit-l1"
}

fn invalid(pointer: &str, reason: &str) -> anyhow::Error {
    Diagnostics::one("record.invalid", pointer, reason).into()
}

/// 工作进程和无清单的暂停前缀使用相同的元数据。进程号由启动器另行填入。
pub fn circuit_worker(snapshot: &Value) -> Result<Value> {
    authorize_builtin(snapshot)?;
    let plan = circuit_plan(snapshot)?;
    Ok(json!({
        "workload": "circuit-l1", "steps": plan["samples"], "samples": plan["samples"],
        "planDigest": plan["planDigest"], "channels": plan["channels"],
        "samplePeriod": plan["samplePeriod"], "endTime": plan["endTime"]
    }))
}

pub struct CircuitTrace {
    joint: Option<crate::control::JointTrace>,
    plan_digest: Value,
    ids: Vec<String>,
    units: Value,
    period: f64,
    end: f64,
    steps: u64,
    seen: u64,
}

impl CircuitTrace {
    /// 工作进程自建元数据。仅接受启动请求中的摘要，不接收外部通道或时钟。
    pub fn for_worker(snapshot: &Value, plan_digest: &Value) -> Result<(Self, Value)> {
        let info = circuit_worker(snapshot)?;
        anyhow::ensure!(
            info["planDigest"].is_string() && *plan_digest == info["planDigest"],
            "冻结电路和启动计划不一致。"
        );
        Ok((Self::from_expected(snapshot, &info)?, info))
    }

    /// 宿主或重放读入的元数据来自进程外，仍须独立核对全部字段。
    pub fn new(snapshot: &Value, worker: &Value) -> Result<Self> {
        let mut expected = circuit_worker(snapshot)?;
        if let Some(pid) = worker
            .get("pid")
            .filter(|v| v.as_u64().is_some_and(|pid| pid > 0))
        {
            expected["pid"] = pid.clone();
        }
        if expected != *worker {
            return Err(invalid(
                "/worker",
                "记录的计划、通道或时钟与冻结电路不一致。",
            ));
        }
        Self::from_expected(snapshot, &expected)
    }

    fn from_expected(snapshot: &Value, expected: &Value) -> Result<Self> {
        let mut units = json!({});
        let mut ids = Vec::new();
        for channel in expected["channels"]
            .as_array()
            .context("缺少电路通道目录。")?
        {
            let id = channel["id"].as_str().context("缺少电路通道标识。")?;
            if units.get(id).is_some() || !channel["unit"].is_string() {
                return Err(invalid("/worker/channels", "电路通道标识重复或缺少单位。"));
            }
            units[id] = channel["unit"].clone();
            ids.push(id.to_owned());
        }
        Ok(Self {
            joint: crate::control::JointTrace::new(snapshot)?,
            plan_digest: expected["planDigest"].clone(),
            ids,
            units,
            period: expected["samplePeriod"]
                .as_f64()
                .context("缺少电路采样周期。")?,
            end: expected["endTime"].as_f64().context("缺少仿真结束时间。")?,
            steps: expected["steps"].as_u64().context("缺少电路采样数。")?,
            seen: 0,
        })
    }

    /// 将求解器按目录排列的样本转成现有 P2 信号字典，冻结计划标识与首帧一同落盘。
    pub fn observe_sample(&mut self, mut sample: Value) -> Result<Value> {
        let next = self.seen + 1;
        if sample["seq"] != next || sample["done"] != (next == self.steps) {
            return Err(invalid("/waves", "求解器提交顺序错误。"));
        }
        let values = sample["values"].as_array().context("缺少电路样本。")?;
        if values.len() != self.ids.len() {
            return Err(invalid("/waves", "电路样本与通道目录不一致。"));
        }
        let mut frame =
            json!({"s":next,"time":sample["time"],"microstep":0,"units":self.units,"values":{}});
        for (id, value) in self.ids.iter().zip(values) {
            frame["values"][id] = value.clone();
        }
        frame["events"] = sample["events"].take();
        if next == 1 {
            frame["planDigest"] = self.plan_digest.clone();
        }
        self.observe(&frame)?;
        Ok(frame)
    }

    /// 逐次核对通道全集、物理单位和提交顺序。失败的帧不可用于恢复前缀。
    pub fn observe(&mut self, frame: &Value) -> Result<()> {
        let seq = self.seen + 1;
        let expected = if seq == self.steps {
            self.end
        } else if let Some(time) = self.joint.as_ref().and_then(|j| j.hardware_time(self.seen)) {
            time
        } else {
            self.seen as f64 * self.period
        };
        let valid = seq <= self.steps
            && frame["s"] == seq
            && frame["microstep"] == 0
            && frame["time"].as_f64() == Some(expected)
            && frame["units"] == self.units
            && frame.get("planDigest") == (seq == 1).then_some(&self.plan_digest)
            && frame
                .as_object()
                .is_some_and(|fields| fields.len() == 6 + usize::from(seq == 1))
            && frame["values"].as_object().is_some_and(|values| {
                values.len() == self.ids.len()
                    && values.iter().all(|(id, v)| {
                        self.units.get(id).is_some() && v.as_f64().is_some_and(f64::is_finite)
                    })
            })
            && frame["events"].as_array().is_some_and(|events| {
                let previous = self.seen.saturating_sub(1);
                let mut last = self
                    .joint
                    .as_ref()
                    .and_then(|j| j.hardware_time(previous))
                    .unwrap_or(previous as f64 * self.period);
                let tolerance = 32. * f64::EPSILON * expected;
                events.iter().all(|event| {
                    let Some(time) = event["eventTime"].as_f64() else {
                        return false;
                    };
                    let ordered = time >= last - tolerance && time <= expected + tolerance;
                    last = time;
                    ordered
                        && event["source"].as_str().is_some_and(|id| !id.is_empty())
                        && !event["left"].is_null()
                        && !event["right"].is_null()
                })
            });
        if !valid {
            return Err(invalid(
                "/waves",
                "电路样本与冻结的通道、单位或采样时刻不一致。",
            ));
        }
        if let Some(trace) = &mut self.joint {
            trace.observe(frame, self.seen)?;
        }
        self.seen = seq;
        Ok(())
    }
}
