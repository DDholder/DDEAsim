//! 周期边界联合快照。试算期间只改快照的副本，不提交中间门极或 PI 状态。
use super::{Design, PERIODS, Start};
use anyhow::{Result, anyhow, bail, ensure};
use ddea_control::{
    pfc::PfcConfig,
    pfc_replay::{Frame, Measurement, PfcDrive},
    synchronization::PllConfig,
    totem::TotemConfig,
};
use ddea_kernel::pfc_plant::{
    CYCLES_PER_LINE, CycleResult, DrivenPlant, GateSegment, Plant, State, cycle_time,
};
use serde::Serialize;

/// 连续三个完整工频周期检查同相位状态和周期均值。电流容差覆盖 1 ns
/// 门极量化（400 V / 1 mH × 1 ns ≈ 0.4 mA），不是 N4 的固定门极判据。
const STABLE_LINES: usize = 3;
const MAX_WARMUP_LINES: usize = 80;
const DELTA_A: f64 = 0.005;
const DELTA_V: f64 = 0.02;
const MEAN_ERROR_V: f64 = 0.5;

#[derive(Clone)]
struct Snapshot {
    source: Plant,
    power: DrivenPlant,
    drive: PfcDrive,
}

pub(super) struct Row {
    pub drive: Frame,
    pub power: CycleResult,
}

impl Row {
    fn matches(&self, other: &Row) -> bool {
        let (a, b) = (self.drive.sample, other.drive.sample);
        a.tick == b.tick
            && a.vac_v.to_bits() == b.vac_v.to_bits()
            && a.vdc_v == b.vdc_v
            && a.current_a == b.current_a
            && a.fault == b.fault
            && self.drive.pll == other.drive.pll
            && self.drive.control == other.drive.control
            && self.drive.gates == other.drive.gates
            && self.power == other.power
    }
}

impl Snapshot {
    fn cold(load_ohm: f64, loops: PfcConfig) -> Result<Self> {
        let source = Plant { load_ohm };
        Ok(Self {
            source,
            power: DrivenPlant::new(source, State::default())?,
            drive: PfcDrive::new(PllConfig::default(), loops, TotemConfig::default())
                .map_err(|_| anyhow!("PFC 采样时钟或控制参数无效"))?,
        })
    }

    fn trial(&self, fault: bool) -> Result<(Self, Row)> {
        let tick = self.power.cycle();
        let state = self.power.state();
        // 工频零点的极性由整数预约给定，不能用 sin(π) 的舍入残差判相。
        let vac_v = match tick % CYCLES_PER_LINE {
            0 => 0.,
            n if n == CYCLES_PER_LINE / 2 => -0.,
            phase => self.source.line_v(cycle_time(phase)),
        };
        let mut next = self.clone();
        let drive = next
            .drive
            .step(Measurement {
                tick,
                vac_v,
                vdc_v: state.bus_v,
                current_a: state.current_a,
                fault,
            })
            .map_err(|_| anyhow!("PFC 第 {tick} 拍采样或门极调制失败"))?;
        let gates: Vec<_> = drive
            .gates
            .segments
            .iter()
            .map(|g| GateSegment {
                start_ns: g.start_ns,
                end_ns: g.end_ns,
                fast_high: g.fast_high,
                fast_low: g.fast_low,
                line_high: g.line_high,
                line_low: g.line_low,
            })
            .collect();
        let power = next.power.step(&gates)?;
        Ok((next, Row { drive, power }))
    }

    fn accept(&mut self, fault: bool) -> Result<Row> {
        let (next, row) = self.trial(fault)?;
        *self = next;
        Ok(row)
    }

    fn settle(&mut self, target_v: f64) -> Result<Vec<Line>> {
        let mut history = Vec::new();
        for _ in 0..MAX_WARMUP_LINES {
            let mut rows = Vec::with_capacity(CYCLES_PER_LINE as usize);
            for _ in 0..CYCLES_PER_LINE {
                rows.push(self.accept(false)?);
            }
            history.push(Line::measure(&rows, target_v));
            if history.len() >= STABLE_LINES
                && history.iter().rev().take(STABLE_LINES).all(|l| l.stable)
            {
                return Ok(history);
            }
        }
        bail!("PFC 在 {MAX_WARMUP_LINES} 个工频周期内未建立稳态")
    }
}

#[derive(Serialize)]
pub(super) struct Line {
    first_tick: u64,
    delta_a: f64,
    delta_v: f64,
    mean_bus_v: f64,
    pub stable: bool,
}

impl Line {
    fn measure(rows: &[Row], target_v: f64) -> Self {
        let start = rows[0].drive.sample;
        let end = rows[rows.len() - 1].power.end;
        let delta_a = end.current_a - start.current_a;
        let delta_v = end.bus_v - start.vdc_v;
        let mean_bus_v = rows.iter().map(|r| r.drive.sample.vdc_v).sum::<f64>() / rows.len() as f64;
        Self {
            first_tick: start.tick,
            delta_a,
            delta_v,
            mean_bus_v,
            stable: rows.len() == CYCLES_PER_LINE as usize
                && rows.iter().all(|r| !r.drive.gates.blocked)
                && delta_a.abs() <= DELTA_A
                && delta_v.abs() <= DELTA_V
                && (mean_bus_v - target_v).abs() <= MEAN_ERROR_V,
        }
    }
}

#[derive(Serialize)]
pub(super) struct Stability {
    consecutive_lines: usize,
    max_delta_a: f64,
    max_delta_v: f64,
    max_mean_error_v: f64,
    warmup: Vec<Line>,
    pub window: Vec<Line>,
}

#[derive(Serialize)]
pub(super) struct Replay {
    identical: bool,
    split_at: u64,
    rejected_at: u64,
}

fn tripped(design: &Design, index: u64) -> bool {
    design.fault.is_some_and(|[a, b]| (a..b).contains(&index))
}

fn verify_replay(mut sim: Snapshot, design: &Design, trace: &[Row]) -> Result<Replay> {
    // 默认在跨零前保存，故障场景在跳闸前保存。重放中主动丢弃一次
    // 已完整求解的候选拍，验证预约、死区与积分器均未被提前提交。
    let split_at = design.fault.map_or(4499, |[a, _]| a);
    let rejected_at = design.fault.map_or(4500, |[a, b]| a + (b - a) / 2);
    let (prefix, suffix) = trace.split_at(split_at as usize);
    for (index, expected) in prefix.iter().enumerate() {
        ensure!(
            sim.accept(false)?.matches(expected),
            "PFC 第 {index} 拍重放不一致"
        );
    }
    let mut resumed = sim.clone();
    for (i, expected) in suffix.iter().enumerate() {
        let index = i as u64 + split_at;
        let fault = tripped(design, index);
        if index == rejected_at {
            let (_, discarded) = resumed.trial(fault)?;
            ensure!(discarded.matches(expected), "PFC 拒步试算与基线不一致");
        }
        ensure!(
            resumed.accept(fault)?.matches(expected),
            "PFC 第 {index} 拍分段重放不一致"
        );
    }
    Ok(Replay {
        identical: true,
        split_at,
        rejected_at,
    })
}

pub(super) fn simulate(design: &Design, loops: PfcConfig) -> Result<(Vec<Row>, Stability, Replay)> {
    let mut sim = Snapshot::cold(design.load_ohm, loops)?;
    let warmup = match design.start {
        Start::Warm => sim.settle(loops.target_v)?,
        Start::Cold => Vec::new(),
    };
    let checkpoint = sim.clone();
    let trace = (0..PERIODS)
        .map(|index| sim.accept(tripped(design, index)))
        .collect::<Result<Vec<_>>>()?;
    let stability = Stability {
        consecutive_lines: STABLE_LINES,
        max_delta_a: DELTA_A,
        max_delta_v: DELTA_V,
        max_mean_error_v: MEAN_ERROR_V,
        warmup,
        window: trace
            .chunks_exact(CYCLES_PER_LINE as usize)
            .map(|rows| Line::measure(rows, loops.target_v))
            .collect(),
    };
    let replay = verify_replay(checkpoint, design, &trace)?;
    Ok((trace, stability, replay))
}
