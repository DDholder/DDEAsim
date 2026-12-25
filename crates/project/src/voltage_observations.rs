//! 只读测点计划独立于功率模型。宿主、工作进程和重放均从冻结端子检查请求。
use crate::BuckTiming;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VoltagePair {
    pub p: String,
    pub n: String,
}

impl VoltagePair {
    pub fn channel(&self) -> String {
        format!("V{}", serde_json::json!([self.p, self.n]))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VoltageObservations {
    version: u8,
    pub pairs: Vec<VoltagePair>,
}

impl VoltageObservations {
    pub fn parse(request: &Value, model: &Value) -> Result<Self> {
        ensure!(
            model["kind"] == "circuit" && model["experiment"]["workload"]["kind"] == "buck-g1",
            "当前执行路径不支持追加电压测点。"
        );
        let count = request["pairs"]
            .as_array()
            .context("电压测点须提供端子对。")?
            .len();
        // 每个观测量与原始轨迹逐拍对齐，限制单帧宽度及整次作业额外占用。
        let rows = BuckTiming::from_model(model)?.end() + 1;
        ensure!(
            (1..=16).contains(&count) && rows * count as u64 <= BuckTiming::MAX_TICK + 1,
            "电压测点过多，请减少测点或缩短仿真时间。"
        );
        let plan: Self = serde_json::from_value(request.clone()).context("电压测点格式无效。")?;
        ensure!(plan.version == 1, "不支持此电压测点版本。");
        let nodes: BTreeSet<_> = model["components"]
            .as_array()
            .context("冻结工程缺少元件。")?
            .iter()
            .flat_map(|part| [part["p"].as_str(), part["n"].as_str()])
            .flatten()
            .collect();
        let mut seen = BTreeSet::new();
        for pair in &plan.pairs {
            for node in [&pair.p, &pair.n] {
                ensure!(
                    !node.is_empty() && nodes.contains(node.as_str()),
                    "电压测点引用了冻结工程中不存在的节点「{node}」。"
                );
            }
            ensure!(seen.insert((&pair.p, &pair.n)), "电压测点重复。");
        }
        Ok(plan)
    }

    pub fn valid_rows(&self, frame: &Value, row_count: usize) -> bool {
        frame["voltageTrace"].as_array().is_some_and(|rows| {
            rows.len() == row_count
                && rows.iter().all(|row| {
                    row.as_array().is_some_and(|values| {
                        values.len() == self.pairs.len()
                            && values
                                .iter()
                                .all(|v| v.as_f64().is_some_and(f64::is_finite))
                    })
                })
        })
    }
}
