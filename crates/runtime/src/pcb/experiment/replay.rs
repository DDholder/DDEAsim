//! 重放只消费密封的 L1 记录和同一块 EKA 板的输入回路，不提供任何控制写回通道。
use super::*;
use report::metric;
use std::fmt::Write;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplayStudy {
    pub schema_version: u32,
    pub committed: CommittedWindow,
    pub pulse: switching::DptStudy,
    pub frozen_model: String,
}
pub fn replay_from_l1(base: &Frozen, dir: &Path, map: &WindowMap) -> Result<Experiment> {
    let committed = from_l1(dir, map)?;
    let mut pulse = switching::eka_dpt();
    pulse.load_h = committed.load_h;
    pulse.bus_v = committed.window.initial.bus_v;
    let board = base.board();
    let source = reference("original", board, &parasitics::eka_study(board)?)?;
    let study = ReplayStudy {
        schema_version: 1,
        committed,
        pulse,
        frozen_model: source.model_digest,
    };
    study.validate(board)?;
    Ok(Experiment::Replay(Box::new(study)))
}
impl ReplayStudy {
    pub(super) fn validate(&self, b: &Board) -> Result<ParasiticResult> {
        self.committed.validate()?;
        self.pulse.validate()?;
        self.committed.window.validate(&self.pulse)?;
        let network = reference("original", b, &parasitics::eka_study(b)?)?;
        if self.schema_version != 1
            || self.pulse.load_h != self.committed.load_h
            || self.frozen_model != network.model_digest
            || self.pulse.bus_v != self.committed.window.initial.bus_v
        {
            return Err(problem(
                "window",
                "重放模型、输入电位或电感值与已提交记录不符",
            ));
        }
        Ok(network)
    }
    pub(super) fn evaluate(&self, b: &Board, cancel: &AtomicBool) -> Result<Outcome> {
        let net = self.validate(b)?;
        let c = &self.committed;
        let mut result = switching::run_replay(&net, &self.pulse, &c.window, cancel)?;
        let mut rows = String::from(
            "绝对时间_s,Vds_V,Vgs_V,Ids_A,Vsw_V,负载电流_A,低侧驱动_V,高侧驱动_V,高侧Vgs_V,沟道电流_A,源极_V\n",
        );
        let mut peak = f64::NEG_INFINITY;
        for (i, p) in result.waveform.iter().enumerate() {
            if i % 4096 == 0 {
                check_cancel(cancel)?;
            }
            peak = peak.max(p.vds_v);
            writeln!(
                rows,
                "{},{},{},{},{},{},{},{},{},{},{}",
                p.time_s,
                p.vds_v,
                p.vgs_v,
                p.ids_a,
                p.vsw_v,
                p.load_a,
                p.gate_v,
                p.high_gate_v,
                p.high_vgs_v,
                p.channel_a,
                p.source_v
            )
            .unwrap();
        }
        let metrics = vec![
            metric("peakV", "Vds 峰值", "V", peak),
            metric(
                "events",
                "重放边沿数",
                "次",
                c.window.events.len().saturating_sub(1) as f64,
            ),
            metric(
                "durationS",
                "重放窗口",
                "s",
                c.window.end_s - c.window.start_s,
            ),
        ];
        result.diagnostics.push(
            problem(
                "window",
                "开环重放（不向 L1 反馈）。初态取已提交时刻右极限，窗口内母线与输出按起点电压保持",
            )
            .warning(),
        );
        let output = json!({"sourceRunId":c.run_id,"recordDigest":c.record_digest,"windowDigest":c.window_digest,"modelDigest":net.model_digest,"label":switching::REPLAY_LABEL,"window":result.window,"cases":[{"variant":"replay","waveform":result.waveform}]});
        let files = BTreeMap::from([
            ("replay.csv".into(), rows),
            ("replay.cir".into(), result.spice),
            ("network.cir".into(), net.spice),
        ]);
        Ok(Outcome {
            metrics,
            converged: true,
            output,
            diagnostics: result.diagnostics,
            files,
        })
    }
}

impl WindowMap {
    pub fn from_file(path: &Path) -> Result<Self> {
        let bytes = read_limited(path, 1 << 20)?;
        let value = ddea_project::parse_json(&bytes)
            .map_err(|_| problem("mapping", "窗口映射缺失或 JSON 存在重复字段"))?;
        serde_json::from_value(value)
            .map_err(|_| problem("mapping", "裁窗提交序号、节点或驱动字段错误"))
    }
}
