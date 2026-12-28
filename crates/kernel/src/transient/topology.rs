//! 每个试验独立持有当前网络的装配表。键使用完整模式向量，拒绝按散列近似匹配。
use crate::{CircuitPlan, Mode, Modes, Network, assemble};
use anyhow::{Result, ensure};
use std::time::Duration;

const MATRIX_LIMIT: usize = 16 * 1024 * 1024;
const ENTRY_LIMIT: usize = 32;

/// 专项测量，时间只覆盖实际调用的子区间。容量按项数和稠密矩阵字节数同时限制。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransientProfile {
    pub resolutions: usize,
    pub attempts: usize,
    pub assemblies: usize,
    pub hits: usize,
    pub invalidations: usize,
    pub revisions: usize,
    pub evictions: usize,
    pub oversize: usize,
    pub peak_entries: usize,
    pub peak_matrix_bytes: usize,
    pub settle: Duration,
    pub integration: Duration,
    pub probes: Duration,
}

struct Entry {
    modes: Modes,
    plan: CircuitPlan,
    bytes: usize,
}

pub(super) struct Topology {
    entries: Vec<Entry>,
    bytes: usize,
    capacity: usize,
    pub stats: TransientProfile,
}

impl Topology {
    pub fn new(capacity: usize) -> Result<Self> {
        ensure!(
            capacity <= ENTRY_LIMIT,
            "拓扑装配缓存最多保留 {ENTRY_LIMIT} 项。"
        );
        Ok(Self {
            entries: Vec::new(),
            bytes: 0,
            capacity,
            stats: Default::default(),
        })
    }

    // 旧表仍属于旧网络。只有新参数通过同刻求解和末态观测才提交新表。
    pub fn revised(&self) -> Self {
        let mut stats = self.stats;
        stats.revisions += 1;
        stats.invalidations += self.entries.len();
        Self {
            entries: Vec::new(),
            bytes: 0,
            capacity: self.capacity,
            stats,
        }
    }

    pub fn plan(&mut self, net: &Network, modes: &[Mode]) -> Result<CircuitPlan> {
        self.stats.attempts += 1;
        if let Some(i) = self.entries.iter().position(|e| e.modes == modes) {
            self.stats.hits += 1;
            let plan = self.entries[i].plan.clone();
            self.entries[i..].rotate_left(1);
            return Ok(plan);
        }
        self.stats.assemblies += 1;
        let plan = assemble(net, modes)?;
        if self.capacity == 0 {
            return Ok(plan);
        }
        // 只保存不可变的装配结果。根的左右值、导数、时间、储能和上次试解都不入表。
        let constraints = plan.constraints();
        let bytes = [plan.e(), plan.g(), &constraints.q, &constraints.storage]
            .iter()
            .map(|m| m.nr * m.nc * size_of::<f64>())
            .sum::<usize>();
        if bytes > MATRIX_LIMIT {
            self.stats.oversize += 1;
            return Ok(plan);
        }
        while self.entries.len() >= self.capacity || self.bytes + bytes > MATRIX_LIMIT {
            self.bytes -= self.entries.remove(0).bytes;
            self.stats.evictions += 1;
        }
        self.entries.push(Entry {
            modes: modes.to_vec(),
            plan: plan.clone(),
            bytes,
        });
        self.bytes += bytes;
        self.stats.peak_entries = self.stats.peak_entries.max(self.entries.len());
        self.stats.peak_matrix_bytes = self.stats.peak_matrix_bytes.max(self.bytes);
        Ok(plan)
    }
}
