//! 仅接受本窗口预检过的冻结电路。后台最多运行一个扫频并保留最新待处理请求。
use super::{ProjectOps, check_receipt, source};
use crate::bridge::job_runner::{JobEvent, JobNotify};
use anyhow::{Context, Result, ensure};
use ddea_project::Project;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(crate) struct Sweeps {
    active: Option<(String, Arc<AtomicBool>)>,
    pending: Option<Value>,
}

impl Sweeps {
    pub(crate) fn cancel(&mut self, id: Option<&str>) {
        if let Some((current, token)) = &self.active
            && id.is_none_or(|id| id == current)
        {
            token.store(true, Ordering::Release);
        }
        if id.is_none() || self.pending.as_ref().and_then(|p| p["requestId"].as_str()) == id {
            self.pending = None;
        }
    }

    pub(crate) fn submit(&mut self, request: &Value) {
        self.cancel(None);
        self.pending = Some(request.clone());
    }

    pub(crate) fn start(&mut self, ops: &ProjectOps, notify: JobNotify) -> Result<()> {
        if self.active.is_some() {
            return Ok(());
        }
        let Some(mut request) = self.pending.take() else {
            return Ok(());
        };
        let mut context = ProjectOps {
            root_path: ops.root_path.clone(),
            circuit_receipt: ops.circuit_receipt.clone(),
            ..Default::default()
        };
        let id = request["requestId"].as_str().unwrap_or_default().to_owned();
        let token = Arc::new(AtomicBool::new(false));
        let cancelled = token.clone();
        std::thread::Builder::new().name("circuit-sweep".into()).spawn(move || {
            let mut reply = json!({"requestId":request["requestId"],"frozenRevision":request["frozenRevision"],"planDigest":request["planDigest"]});
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(||
                solve(&mut context, &mut request, &cancelled)
            ));
            match result {
                Ok(Ok(result)) => reply["result"] = result,
                Ok(Err(e)) => reply["error"] = json!(e.to_string()),
                Err(_) => reply["error"] = json!("小信号扫频异常终止。"),
            }
            notify.push(JobEvent::CircuitSweep(reply));
        }).context("无法启动小信号扫频线程。")?;
        self.active = Some((id, token));
        Ok(())
    }

    pub(crate) fn finish(&mut self) -> bool {
        self.active
            .take()
            .is_some_and(|(_, token)| !token.load(Ordering::Acquire))
    }
}

fn solve(ops: &mut ProjectOps, request: &mut Value, cancelled: &AtomicBool) -> Result<Value> {
    ensure!(
        request["requestId"]
            .as_str()
            .is_some_and(|id| !id.trim().is_empty()),
        "缺少扫频请求标识。"
    );
    request["circuitPlanDigest"] = request["planDigest"].clone();
    check_receipt(ops, request, &request["planDigest"]).map_err(|e| anyhow::anyhow!(e.message))?;
    let temp;
    let path = if let Some(path) = source(ops, request).map_err(|e| anyhow::anyhow!(e.message))? {
        path
    } else {
        temp = tempfile::tempdir().context("无法创建独立电路的临时目录。")?;
        temp.path().join("unsaved.ddec")
    };
    let document = request["frozenDocument"].take();
    ensure!(
        ops.verify_trust_for_run(&path, &document).is_ok(),
        "小信号分析仅支持内置执行器。"
    );
    ddea_app::circuit_sweep(
        &Project {
            source: path,
            document,
        },
        &request["planDigest"],
        &request["config"],
        cancelled,
    )
    .map_err(|e| anyhow::anyhow!(e.message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::circuit::{compile, divider};

    #[test]
    fn sweep_pins_review_and_discards_cancelled_result() -> Result<()> {
        let mut ops = ProjectOps::default();
        let mut request = json!({"requestId":"s1","frozenDocument":divider(),"frozenRevision":3,
            "config":{"sourceId":"E","amplitude":0.01,"frequenciesHz":[100.]}});
        let report = compile(&mut ops, &request);
        request["planDigest"] = report["planDigest"].clone();
        request["config"]["outputId"] = json!(r#"V["0","b"]"#);
        let cancelled = AtomicBool::new(false);
        let mut stale = request.clone();
        stale["frozenRevision"] = json!(4);
        assert!(solve(&mut ops, &mut stale, &cancelled).is_err());
        let result = solve(&mut ops, &mut request.clone(), &cancelled)?;
        assert_eq!(result["planDigest"], report["planDigest"]);
        assert_eq!(result["points"][0]["valid"], true, "{result}");
        assert!((result["points"][0]["re"].as_f64().unwrap() + 2. / 3.).abs() < 1e-8);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut runner = Sweeps::default();
        runner.submit(&request);
        runner.start(&ops, JobNotify::new(tx, None, Default::default()))?;
        runner.cancel(Some("s1"));
        assert!(matches!(
            rx.recv_timeout(std::time::Duration::from_secs(10))?,
            JobEvent::CircuitSweep(_)
        ));
        assert!(!runner.finish());
        Ok(())
    }
}
