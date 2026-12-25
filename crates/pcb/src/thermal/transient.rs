//! 热时间窗与已提交电气事件。损耗表只在测量域内插值。
use super::network::Matrix;
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LossTable {
    pub temperature_c: Vec<f64>,
    pub current_a: Vec<f64>,
    /// 行按温度、列按负载电流排列。表值已包含的开关能量不得二次计入。
    pub power_w: Vec<Vec<f64>>,
}

impl LossTable {
    pub(super) fn check(&self) -> Result<()> {
        if self.temperature_c.len() < 2
            || self.current_a.len() < 2
            || !self.temperature_c.iter().copied().all(legal_temp)
            || !self.current_a.iter().copied().all(nonnegative)
            || self.power_w.len() != self.temperature_c.len()
            || self.power_w.iter().any(|row| {
                row.len() != self.current_a.len() || !row.iter().copied().all(nonnegative)
            })
            || [&self.current_a, &self.temperature_c]
                .into_iter()
                .any(|v| v.windows(2).any(|w| w[1] <= w[0]))
        {
            return Err(err(
                "lossTable",
                "损耗表需要严格递增的电流和温度轴，且每个工况的损耗均须有效",
            ));
        }
        Ok(())
    }
    pub fn interpolate(&self, t: f64, i: f64) -> Result<f64> {
        self.check()?;
        let bracket = |v: &[f64], x: f64| -> Result<(usize, f64)> {
            if !(v[0]..=v[v.len() - 1]).contains(&x) {
                return Err(err("lossTable", "温度或电流超出实测表范围，禁止外推"));
            }
            let k = v.partition_point(|a| *a <= x).min(v.len() - 1) - 1;
            Ok((k, (x - v[k]) / (v[k + 1] - v[k])))
        };
        let (r, a) = bracket(&self.temperature_c, t)?;
        let (c, b) = bracket(&self.current_a, i)?;
        let value = |row: usize| self.power_w[row][c] * (1. - b) + self.power_w[row][c + 1] * b;
        Ok(value(r) * (1. - a) + value(r + 1) * a)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoadWindow {
    pub start_s: f64,
    pub end_s: f64,
    pub load_a: f64,
    pub ambient_c: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TransientStudy {
    /// 已提交电气作业的逐器件能量。仅单向回放，逐一替换同位号的额定功率。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub committed_losses: BTreeMap<String, CommittedTrace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_drive: Option<PhaseDrive>,
    pub initial_c: f64,
    #[serde(default)]
    pub initial_field_c: Vec<f64>,
    pub feedback: bool,
    pub copper_coefficient_per_k: Option<f64>,
    pub reference_load_a: f64,
    pub reference_temperature_c: f64,
    pub windows: Vec<LoadWindow>,
    pub frame_times_s: Vec<f64>,
    pub max_step_s: f64,
    pub min_step_s: f64,
    pub tolerance_k: f64,
    pub relaxation: f64,
    pub max_iterations: usize,
    pub step_budget: usize,
}

impl TransientStudy {
    pub fn eka(feedback: bool) -> Self {
        Self {
            initial_c: 25.,
            committed_losses: BTreeMap::new(),
            phase_drive: Some(PhaseDrive::eka()),
            initial_field_c: vec![],
            feedback,
            copper_coefficient_per_k: Some(0.00393),
            reference_load_a: 8.,
            reference_temperature_c: 25.,
            windows: [(0., 60., 2.), (60., 180., 8.), (180., 300., 2.)]
                .into_iter()
                .map(|(start_s, end_s, load_a)| LoadWindow {
                    start_s,
                    end_s,
                    load_a,
                    ambient_c: Some(25.),
                })
                .collect(),
            frame_times_s: vec![0., 20., 60., 120., 180., 240., 300.],
            max_step_s: 4.,
            min_step_s: 1e-5,
            tolerance_k: 0.1,
            relaxation: 1.,
            max_iterations: 16,
            step_budget: 5000,
        }
    }

    pub(super) fn validate(&self, num_nodes: usize) -> Result<()> {
        if !legal_temp(self.initial_c)
            || !legal_temp(self.reference_temperature_c)
            || !positive(self.reference_load_a)
            || self
                .copper_coefficient_per_k
                .is_some_and(|a| !a.is_finite())
        {
            return Err(err(
                "transient.reference",
                "瞬态初温、参考电流、温度或温度系数无效",
            ));
        }
        if !self.initial_field_c.is_empty()
            && (self.initial_field_c.len() != num_nodes
                || !self.initial_field_c.iter().copied().all(legal_temp))
        {
            return Err(err(
                "transient.initialFieldC",
                "初始热场必须逐节点对应最细档且温度有效",
            ));
        }
        if !(positive(self.max_step_s)
            && positive(self.min_step_s)
            && self.max_step_s >= self.min_step_s
            && positive(self.tolerance_k)
            && positive(self.relaxation)
            && self.relaxation <= 1.
            && (1..=100).contains(&self.max_iterations)
            && (1..=200_000).contains(&self.step_budget))
        {
            return Err(err(
                "transient.maxStepS",
                "热步长、误差、松弛系数或迭代预算无效",
            ));
        }
        let mut end = 0.;
        for (i, w) in self.windows.iter().enumerate() {
            if w.start_s != end
                || !positive(w.end_s - end)
                || !nonnegative(w.load_a)
                || w.ambient_c.is_some_and(|a| !legal_temp(a))
            {
                return Err(err(
                    format!("transient.windows[{i}]"),
                    "负载窗口缺失、重叠或单位错误",
                ));
            }
            end = w.end_s;
        }
        for (reference, trace) in &self.committed_losses {
            if self.feedback
                || trace.run_id.trim().is_empty()
                || trace.input_digest.len() != 64
                || !trace.input_digest.bytes().all(|x| x.is_ascii_hexdigit())
            {
                return Err(err(
                    reference,
                    "已提交的单向电气记录须含上游运行 ID 和输入摘要，不允许隐式反馈",
                ));
            }
            bin_losses(
                &trace.continuous,
                &trace.events,
                &[0., end],
                trace.includes_switching,
            )
            .map_err(|e| e.at(reference))?;
        }
        if end == 0.
            || end / self.max_step_s > self.step_budget as f64
            || self.windows.len() > self.step_budget
            || self.frame_times_s.len().saturating_mul(num_nodes) > 16_000_000
            || self.frame_times_s.iter().any(|v| !(0.0..=end).contains(v))
            || self.frame_times_s.windows(2).any(|w| w[1] <= w[0])
        {
            return Err(err(
                "transient.frameTimesS",
                "缺少负载窗口、热场时刻乱序或预估超过时间步与热场预算",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    pub time_s: f64,
    pub load_a: f64,
    pub max_c: f64,
    pub min_c: f64,
    pub source_w: f64,
    pub energy_j: f64,
    pub stored_j: f64,
    pub out_j: f64,
    pub residual_j: f64,
    pub iterations: usize,
    pub rejected: usize,
    pub device_c: BTreeMap<String, f64>,
    pub device_w: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, Vec<u64>>,
    pub electrical: Option<ElectricalState>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    pub time_s: f64,
    pub temperature_c: Vec<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Checkpoint {
    pub input_digest: String,
    pub time_s: f64,
    pub next_step_s: f64,
    pub sequence: usize,
    pub temperature_c: Vec<f64>,
    pub energy_j: f64,
    pub stored_j: f64,
    pub out_j: f64,
    pub committed: serde_json::Value,
    pub peak_c: f64,
    pub peak_s: f64,
    pub overshoot_s: f64,
    pub rejected_steps: usize,
    pub previous_step_s: f64,
    pub velocity: Vec<f64>,
    pub checksum: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransientResult {
    pub finished: bool,
    pub feedback: bool,
    pub history: Vec<History>,
    pub frames: Vec<Frame>,
    pub checkpoint: Checkpoint,
    pub peak_c: f64,
    pub peak_s: f64,
    pub overshoot_s: f64,
    pub rejected_steps: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinuousLoss {
    pub start_s: f64,
    pub end_s: f64,
    pub power_w: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwitchingEvent {
    pub sequence: u64,
    pub time_s: f64,
    pub energy_j: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnergyBin {
    pub start_s: f64,
    pub end_s: f64,
    pub energy_j: f64,
    pub events: Vec<u64>,
}

/// 针对同一耗散支路，连续功率使用零阶保持。离散事件归属 (起点, 终点]，初始事件计入首窗。
pub fn bin_losses(
    continuous: &[ContinuousLoss],
    events: &[SwitchingEvent],
    cuts: &[f64],
    includes_switching: bool,
) -> Result<Vec<EnergyBin>> {
    if cuts.len() < 2 || cuts[0] != 0. || cuts.windows(2).any(|w| !positive(w[1] - w[0])) {
        return Err(err("cuts", "能量窗口必须从零开始严格递增"));
    }
    if includes_switching && !events.is_empty() {
        return Err(err("events", "积分记录已包含开关能量，不能叠加离散损耗"));
    }
    let mut end = 0.;
    for (i, c) in continuous.iter().enumerate() {
        if c.start_s != end || !positive(c.end_s - c.start_s) || !nonnegative(c.power_w) {
            return Err(err(
                format!("continuous[{i}]"),
                "连续损耗记录缺窗、重叠或为负",
            ));
        }
        end = c.end_s;
    }
    if end != cuts[cuts.len() - 1] {
        return Err(err("continuous", "损耗时间轴与窗口不一致"));
    }
    if events
        .iter()
        .any(|e| !(0.0..=end).contains(&e.time_s) || !nonnegative(e.energy_j))
        || events
            .windows(2)
            .any(|w| w[0].sequence >= w[1].sequence || w[0].time_s > w[1].time_s)
    {
        return Err(err("events", "开关事件超出时间范围、重复、乱序或能量无效"));
    }
    let (mut c, mut j) = (0, 0);
    let mut bins = Vec::with_capacity(cuts.len() - 1);
    for w in cuts.windows(2) {
        let mut b = EnergyBin {
            start_s: w[0],
            end_s: w[1],
            energy_j: 0.,
            events: vec![],
        };
        while c < continuous.len() && continuous[c].start_s < w[1] {
            let row = &continuous[c];
            b.energy_j += (w[1].min(row.end_s) - w[0].max(row.start_s)) * row.power_w;
            if row.end_s > w[1] {
                break;
            }
            c += 1;
        }
        while j < events.len() && events[j].time_s <= w[1] {
            b.energy_j += events[j].energy_j;
            b.events.push(events[j].sequence);
            j += 1;
        }
        if !nonnegative(b.energy_j) {
            return Err(err("energyJ", "能量积分溢出"));
        }
        bins.push(b);
    }
    Ok(bins)
}

/// 窗口内的电气求解须从同一份已提交状态开始。仅收敛步的返回状态会被接受。
pub struct ThermalTrial<'a> {
    pub start_s: f64,
    pub end_s: f64,
    pub load_a: f64,
    /// 单向重放时固定为 None，避免向上游隐式传回温度。
    pub temperature_c: Option<&'a [f64]>,
    pub committed: &'a serde_json::Value,
}

pub struct TrialPower {
    pub node_w: Vec<f64>,
    pub device_w: BTreeMap<String, f64>,
    pub candidate: serde_json::Value,
}

pub trait ElectricalDriver {
    /// 摘要必须覆盖所有外部模型、已提交的功率记录、固件和事件。
    fn identity(&self) -> &str;
    fn trial(
        &self,
        step: ThermalTrial<'_>,
        cancel: &AtomicBool,
    ) -> std::result::Result<TrialPower, Diagnostic>;
    fn initial(&self) -> serde_json::Value {
        serde_json::Value::Null
    }
    fn probes(&self, _temperature_c: &[f64]) -> BTreeMap<String, f64> {
        BTreeMap::new()
    }
    fn validate(&self, _temperature_c: &[f64]) -> std::result::Result<(), Diagnostic> {
        Ok(())
    }
    fn cell_count(&self) -> Option<usize> {
        None
    }
}

impl Checkpoint {
    fn calc_digest(&self) -> Result<String> {
        let bytes = serde_json::to_vec(&(
            &self.input_digest,
            self.time_s,
            self.next_step_s,
            self.sequence,
            &self.temperature_c,
            self.energy_j,
            self.stored_j,
            self.out_j,
            &self.committed,
            self.peak_c,
            self.peak_s,
            self.overshoot_s,
            self.rejected_steps,
            self.previous_step_s,
            &self.velocity,
        ))
        .map_err(|_| err("checkpoint", "无法校验检查点"))?;
        Ok(crate::digest(&bytes))
    }
    fn seal(&mut self) -> Result<()> {
        self.checksum = self.calc_digest()?;
        Ok(())
    }
}

fn maximum(x: &[f64]) -> f64 {
    x.iter().copied().fold(f64::NEG_INFINITY, f64::max)
}
fn minimum(x: &[f64]) -> f64 {
    x.iter().copied().fold(f64::INFINITY, f64::min)
}
fn max_diff(a: &[f64], b: &[f64]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0., f64::max)
}

struct Accepted {
    state: ThermalState,
    power: TrialPower,
    outer: usize,
    start: f64,
    end: f64,
}

pub struct Electrothermal<'a> {
    net: &'a Network,
    driver: &'a dyn ElectricalDriver,
    profile: &'a TransientStudy,
    threshold: f64,
    last: Checkpoint,
    fail_count: usize,
    factor: Option<(f64, Matrix)>,
}

impl<'a> Electrothermal<'a> {
    pub fn new(
        net: &'a Network,
        profile: &'a TransientStudy,
        driver: &'a dyn ElectricalDriver,
        threshold_c: f64,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        poll(cancel)?;
        profile.validate(net.nodes.len())?;
        if !legal_temp(threshold_c)
            || driver.identity().trim().is_empty()
            || driver
                .cell_count()
                .is_some_and(|n| n > net.nodes.len() || n == 0)
        {
            return Err(err("driver", "缺少驱动模型摘要、热测点范围或阈值无效"));
        }
        let input_digest = crate::digest(
            &serde_json::to_vec(&(net, profile, driver.identity(), threshold_c))
                .map_err(|_| err("inputDigest", "无法冻结热循环输入"))?,
        );
        let factor = Matrix::new(net, Some(profile.max_step_s), cancel)?;
        let mut temperature_c = if profile.initial_field_c.is_empty() {
            vec![profile.initial_c; net.nodes.len()]
        } else {
            profile.initial_field_c.clone()
        };
        for fixed in net
            .boundaries
            .iter()
            .filter(|b| b.conductance_wpk.is_none())
        {
            if !profile.initial_field_c.is_empty()
                && temperature_c[fixed.node] != fixed.temperature_c
            {
                return Err(err("initialFieldC", "指定初始场与定温边界冲突"));
            }
            temperature_c[fixed.node] = fixed.temperature_c;
        }
        driver.validate(&temperature_c)?;
        let mut last = Checkpoint {
            input_digest,
            time_s: 0.,
            next_step_s: profile.max_step_s,
            sequence: 0,
            peak_c: maximum(&temperature_c),
            temperature_c,
            energy_j: 0.,
            stored_j: 0.,
            out_j: 0.,
            committed: driver.initial(),
            peak_s: 0.,
            overshoot_s: 0.,
            rejected_steps: 0,
            previous_step_s: 0.,
            velocity: vec![],
            checksum: String::new(),
        };
        last.seal()?;
        Ok(Self {
            net,
            profile,
            driver,
            threshold: threshold_c,
            last,
            fail_count: 0,
            factor: Some((profile.max_step_s, factor)),
        })
    }

    /// 校验同一热网、负载、时间步选项及电气状态后恢复。禁止从试算点继续。
    pub fn restore(&mut self, state: &Checkpoint) -> Result<()> {
        if state.input_digest != self.last.input_digest
            || state.calc_digest()? != state.checksum
            || !nonnegative(state.time_s)
            || state.time_s > self.profile.windows.last().unwrap().end_s
            || !positive(state.next_step_s)
            || state.temperature_c.len() != self.net.nodes.len()
            || (!state.velocity.is_empty() && state.velocity.len() != self.net.nodes.len())
            || !state.temperature_c.iter().copied().all(legal_temp)
            || state.sequence > self.profile.step_budget
        {
            return Err(err(
                "checkpoint",
                "检查点损坏，或板、温度参数、负载与事件输入已变化",
            ));
        }
        self.driver.validate(&state.temperature_c)?;
        self.last = state.clone();
        self.fail_count = 0;
        Ok(())
    }
    pub fn checkpoint(&self) -> &Checkpoint {
        &self.last
    }

    fn attempt(
        &mut self,
        end: f64,
        w: &LoadWindow,
        cancel: &AtomicBool,
    ) -> Result<Option<Accepted>> {
        let cfg = self.profile;
        let start = self.last.time_s;
        let dt = end - start;
        if self.factor.as_ref().is_none_or(|(d, _)| *d != dt) {
            self.factor = Some((dt, Matrix::new(self.net, Some(dt), cancel)?))
        }
        let matrix = &self.factor.as_ref().unwrap().1;
        let mut guess = self.last.temperature_c.clone();
        let n = self.net.nodes.len();
        let mut previous: Option<Vec<f64>> = None;
        let mut last_state: Option<ThermalState> = None;
        for outer in 1..=cfg.max_iterations {
            poll(cancel)?;
            let power = self.driver.trial(
                ThermalTrial {
                    start_s: start,
                    end_s: end,
                    load_a: w.load_a,
                    temperature_c: cfg.feedback.then_some(&guess),
                    committed: &self.last.committed,
                },
                cancel,
            )?;
            if power.node_w.len() != n
                || !power.node_w.iter().copied().all(nonnegative)
                || !power.device_w.values().copied().all(nonnegative)
            {
                return Err(err("trial", "试算功率与热网络节点不匹配或存在无效耗散"));
            }
            let state = if previous.as_ref().is_some_and(|p| *p == power.node_w) {
                last_state.take().unwrap()
            } else {
                matrix.solve(
                    self.net,
                    &self.last.temperature_c,
                    &power.node_w,
                    w.ambient_c,
                    cancel,
                )?
            };
            self.driver.validate(&state.temperature_c)?;
            let change = max_diff(&state.temperature_c, &guess);
            let power_ok = previous.as_ref().is_some_and(|p| {
                let diff: f64 = p
                    .iter()
                    .zip(&power.node_w)
                    .map(|(a, b)| (a - b).abs())
                    .sum();
                diff <= state.input_w * 0.001 + 1e-6
            });
            if !cfg.feedback || (change <= 0.01 && power_ok) {
                return Ok(Some(Accepted {
                    state,
                    power,
                    outer,
                    start,
                    end,
                }));
            }
            for (y, x) in guess.iter_mut().zip(&state.temperature_c) {
                *y += cfg.relaxation * (x - *y);
            }
            previous = Some(power.node_w);
            last_state = Some(state);
        }
        Ok(None)
    }

    fn commit(&mut self, step: Accepted, w: &LoadWindow, dt_next: f64) -> Result<History> {
        let state = step.state;
        let (peak, low) = (maximum(&state.temperature_c), minimum(&state.temperature_c));
        let dt = step.end - step.start;
        let energy_j = state.input_w * dt;
        let stored_j = state.stored_w * dt;
        let out_j = state.boundary_w.values().sum::<f64>() * dt;
        let residual_j = energy_j - stored_j - out_j;
        let c = &mut self.last;
        let energy_total = c.energy_j + energy_j;
        let cumulative = energy_total - (c.stored_j + stored_j) - (c.out_j + out_j);
        if !energy_total.is_finite()
            || !cumulative.is_finite()
            || residual_j.abs() > 1e-6 + 0.001 * energy_j
            || cumulative.abs() > 1e-6 + 0.001 * energy_total
        {
            return Err(err("energyJ", "窗口或累计能量不守恒，已保留上一个提交点"));
        }
        let device_c = self.driver.probes(&state.temperature_c);
        if !device_c.values().copied().all(legal_temp) {
            return Err(err("deviceC", "器件温度读数无效"));
        }
        let prev = maximum(&c.temperature_c);
        let above = |x: f64| x > self.threshold;
        c.overshoot_s += dt
            * match (above(prev), above(peak)) {
                (true, true) => 1.,
                (false, false) => 0.,
                (true, false) => (prev - self.threshold) / (prev - peak),
                (false, true) => (peak - self.threshold) / (peak - prev),
            };
        if peak > c.peak_c {
            c.peak_c = peak;
            c.peak_s = step.end;
        }
        c.time_s = step.end;
        c.sequence += 1;
        c.next_step_s = dt_next;
        c.energy_j = energy_total;
        c.stored_j += stored_j;
        c.out_j += out_j;
        c.temperature_c = state.temperature_c;
        c.committed = step.power.candidate;
        c.rejected_steps += self.fail_count;
        let rejected = std::mem::take(&mut self.fail_count);
        Ok(History {
            time_s: step.end,
            load_a: w.load_a,
            max_c: peak,
            min_c: low,
            source_w: state.input_w,
            energy_j,
            stored_j,
            out_j,
            residual_j,
            iterations: step.outer,
            rejected,
            device_c,
            device_w: step.power.device_w,
            electrical: serde_json::from_value(c.committed.clone()).ok(),
            events: self
                .profile
                .committed_losses
                .iter()
                .filter_map(|(id, trace)| {
                    let part = trace.event_slice(step.start, step.end);
                    (!part.is_empty())
                        .then(|| (id.clone(), part.iter().map(|e| e.sequence).collect()))
                })
                .collect(),
        })
    }

    /// 单步隐式欧拉。用相邻时间窗热速率差估计局部截断误差，拒步时不推进电气游标。
    pub fn run_until(
        &mut self,
        stop_s: f64,
        cancel: &AtomicBool,
        mut progress: impl FnMut(&str, usize, usize),
    ) -> Result<TransientResult> {
        let cfg = self.profile;
        let end = cfg.windows.last().unwrap().end_s;
        if !positive(stop_s - self.last.time_s) || stop_s > end {
            return Err(err("stopS", "终止时间必须晚于上一个提交点且在负载表内"));
        }
        let count = self.driver.cell_count().unwrap_or(self.net.nodes.len());
        let mut frames = vec![];
        let mut history = vec![];
        let capture = |state: &Checkpoint| Frame {
            time_s: state.time_s,
            temperature_c: state.temperature_c[..count].to_vec(),
        };
        if cfg.frame_times_s.contains(&self.last.time_s) {
            frames.push(capture(&self.last))
        }
        while self.last.time_s < stop_s {
            poll(cancel)?;
            let now = self.last.time_s;
            let w = &cfg.windows[cfg.windows.partition_point(|w| w.end_s <= now)];
            let next = cfg.frame_times_s.partition_point(|t| *t <= now);
            let boundary = cfg
                .frame_times_s
                .get(next)
                .copied()
                .unwrap_or(end)
                .min(w.end_s)
                .min(stop_s);
            let dt = self.last.next_step_s.min(cfg.max_step_s);
            let target = if boundary - now <= dt + 64. * f64::EPSILON * (now + dt).max(1.) {
                boundary
            } else {
                now + dt
            };
            if target <= now || self.last.sequence >= cfg.step_budget {
                return Err(err(
                    "stepBudget",
                    "时间步无法推进或超出预算，保留已提交检查点",
                ));
            }
            let step_size = target - now;
            let reject = |s: &mut Self, reason: &str| -> Result<()> {
                if step_size <= cfg.min_step_s || s.fail_count >= 32 {
                    return Err(err(
                        "iterations",
                        format!("{now:.9} s 后{reason}，已保留上一个提交点"),
                    ));
                }
                s.fail_count += 1;
                s.last.next_step_s = (step_size * 0.5).max(cfg.min_step_s);
                s.last.seal()?;
                Ok(())
            };
            let Some(a) = self.attempt(target, w, cancel)? else {
                reject(self, "电热迭代未收敛")?;
                continue;
            };
            // 负载突变后的首步用单步温升限制局部误差，后续比较一阶差分的变化。
            let mut err_k = 0f64;
            let mut velocity = Vec::with_capacity(self.net.nodes.len());
            let new_load = w.start_s == now;
            for (i, (x, y)) in a
                .state
                .temperature_c
                .iter()
                .zip(&self.last.temperature_c)
                .enumerate()
            {
                let change = x - y;
                let error = if new_load || self.last.velocity.is_empty() {
                    change.abs() * 0.25
                } else {
                    (change - self.last.velocity[i] * step_size).abs() * step_size
                        / (step_size + self.last.previous_step_s)
                };
                err_k = err_k.max(error);
                velocity.push(change / step_size);
            }
            if err_k > cfg.tolerance_k {
                reject(self, "热步长误差超限")?;
                continue;
            }
            let next_dt = if err_k < cfg.tolerance_k * 0.3 {
                2. * step_size
            } else {
                step_size
            };
            let next_dt = next_dt.clamp(cfg.min_step_s, cfg.max_step_s);
            poll(cancel)?;
            let row = self.commit(a, w, next_dt)?;
            self.last.previous_step_s = step_size;
            self.last.velocity = velocity;
            self.last.seal()?;
            if cfg.frame_times_s.contains(&target) {
                frames.push(capture(&self.last));
            }
            history.push(row);
            progress("transient", (1000. * target / end).round() as usize, 1000);
        }
        let c = &self.last;
        Ok(TransientResult {
            finished: self.last.time_s == end,
            feedback: cfg.feedback,
            history,
            frames,
            checkpoint: c.clone(),
            peak_c: c.peak_c,
            peak_s: c.peak_s,
            overshoot_s: c.overshoot_s,
            rejected_steps: c.rejected_steps,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Continuation {
    pub stop_s: Option<f64>,
    pub resume: Option<Checkpoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommittedTrace {
    pub run_id: String,
    pub input_digest: String,
    pub includes_switching: bool,
    pub continuous: Vec<ContinuousLoss>,
    pub events: Vec<SwitchingEvent>,
}
impl CommittedTrace {
    fn event_slice(&self, start: f64, end: f64) -> &[SwitchingEvent] {
        let a = if start == 0. {
            0
        } else {
            self.events.partition_point(|e| e.time_s <= start)
        };
        let b = self.events.partition_point(|e| e.time_s <= end);
        &self.events[a..b]
    }
    fn average_w(&self, start: f64, end: f64) -> f64 {
        let lo = self.continuous.partition_point(|x| x.end_s <= start);
        let hi = self.continuous.partition_point(|x| x.start_s < end);
        let heat: f64 = self.continuous[lo..hi]
            .iter()
            .map(|x| (x.end_s.min(end) - x.start_s.max(start)) * x.power_w)
            .sum();
        let switching: f64 = self
            .event_slice(start, end)
            .iter()
            .map(|e| e.energy_j)
            .sum();
        (heat + switching) / (end - start)
    }
}

struct BoardDriver<'a> {
    model: &'a geometry::Model,
    thermal: &'a ThermalStudy,
    profile: &'a TransientStudy,
    study: &'a Study,
    id: &'a str,
}

impl ElectricalDriver for BoardDriver<'_> {
    fn identity(&self) -> &str {
        self.id
    }
    fn cell_count(&self) -> Option<usize> {
        Some(self.model.cells.len())
    }
    fn validate(&self, t: &[f64]) -> Result<()> {
        self.thermal.check_temperature(t)
    }
    fn probes(&self, t: &[f64]) -> BTreeMap<String, f64> {
        let mut temperatures = BTreeMap::new();
        for (p, d) in self.model.devices.iter().zip(&self.thermal.devices) {
            temperatures.insert(format!("{}.board", d.reference), p.board_temp(t));
            if let Some(i) = p.case {
                temperatures.insert(format!("{}.case", d.reference), t[i]);
            }
            if let Some(i) = p.junction {
                temperatures.insert(format!("{}.junction", d.reference), t[i]);
            }
        }
        temperatures
    }
    fn trial(&self, step: ThermalTrial<'_>, cancel: &AtomicBool) -> Result<TrialPower> {
        let mut node_w = vec![0.; self.model.net.nodes.len()];
        let mut device_w = BTreeMap::new();
        let temperature = step.temperature_c;
        let alpha = if !self.model.conductors.is_empty() && temperature.is_some() {
            self.profile
                .copper_coefficient_per_k
                .ok_or_else(|| err("copperCoefficientPerK", "双向模式需要铜的温度系数"))?
        } else {
            0.
        };
        let mut state = ElectricalState {
            time_s: step.end_s,
            load_a: step.load_a,
            ..ElectricalState::default()
        };
        let mut scales = BTreeMap::new();
        for (p, d) in self.model.devices.iter().zip(&self.thermal.devices) {
            if d.loss_table.is_some() {
                continue;
            }
            let scale = if let Some(t) = temperature {
                let value = p.source().map_or_else(|| p.board_temp(t), |i| t[i]);
                let c = d
                    .coefficient_per_k
                    .ok_or_else(|| err(&d.reference, "双向模式需要器件温度系数或损耗表"))?;
                1. + c * (value - self.profile.reference_temperature_c)
            } else {
                1.
            };
            if !positive(scale) {
                return Err(err(&d.reference, "器件电阻或损耗倍率变为非正值"));
            }
            scales.insert(d.reference.as_str(), scale);
        }

        let mut added = [0.; 2];
        let mut assigned = vec![];
        for conductor in &self.model.conductors {
            let path = &self.study.paths[conductor.path];
            let r = conductor.evaluate(
                temperature,
                self.study.temperature_c,
                alpha,
                0.,
                None,
                cancel,
            )?;
            let leg = self.profile.phase_drive.as_ref().and_then(|d| {
                d.output_references.iter().position(|name| {
                    *name == path.inlet.reference || *name == path.outlet.reference
                })
            });
            if let Some(index) = leg {
                added[index] += r;
            }
            assigned.push(leg);
            state.resistance_ohm.insert(path.name.clone(), r);
        }
        if let Some(drive) = &self.profile.phase_drive {
            let mut resistance = added;
            for (k, leg) in drive.legs.iter().enumerate() {
                for part in leg {
                    let r = part.resistance_ohm * scales[part.reference.as_str()];
                    state.resistance_ohm.insert(part.reference.clone(), r);
                    resistance[k] += r * part.duty;
                }
            }
            let (end, mean, rms) = reduced::phase_step(drive, &step, resistance)?;
            state.phase_current_a = Some(end);
            state.phase_rms_a = Some(rms);
            state.phase_resistance_ohm = Some(resistance);
            state.cycles = (step.end_s * drive.switching_hz).floor() as u64;
            for (k, leg) in drive.legs.iter().enumerate() {
                for part in leg {
                    let conduction =
                        rms[k].powi(2) * state.resistance_ohm[&part.reference] * part.duty;
                    // 周期平均开关损耗的电流比例只用于此处的演示模型，参考点为每相额定一半。
                    let switching = part.cycle_j
                        * drive.switching_hz
                        * scales[part.reference.as_str()]
                        * mean[k].abs()
                        / (self.profile.reference_load_a * 0.5);
                    device_w.insert(part.reference.clone(), conduction + switching);
                }
            }
        }

        let mut copper = 0.;
        for (conductor, leg) in self.model.conductors.iter().zip(assigned) {
            let path = &self.study.paths[conductor.path];
            let current = leg
                .and_then(|i| state.phase_rms_a.map(|amps| amps[i]))
                .unwrap_or(step.load_a);
            let r = conductor.evaluate(
                temperature,
                self.study.temperature_c,
                alpha,
                current,
                Some(&mut node_w),
                cancel,
            )?;
            state.voltage_drop_v.insert(path.name.clone(), r * current);
            copper += current.powi(2) * r;
        }
        device_w.insert("copper".into(), copper);
        for (p, d) in self.model.devices.iter().zip(&self.thermal.devices) {
            let temp = step
                .temperature_c
                .map_or(self.profile.reference_temperature_c, |t| {
                    p.source().map_or_else(|| p.board_temp(t), |i| t[i])
                });
            let w = if let Some(&predicted) = device_w.get(&d.reference) {
                predicted
            } else if let Some(trace) = self.profile.committed_losses.get(&d.reference) {
                trace.average_w(step.start_s, step.end_s)
            } else if let Some(table) = &d.loss_table {
                table
                    .interpolate(temp, step.load_a)
                    .map_err(|e| e.at(&d.reference))?
            } else {
                d.power_w
                    * (step.load_a / self.profile.reference_load_a).powi(2)
                    * scales[d.reference.as_str()]
            };
            if let Some(i) = p.source() {
                node_w[i] += w;
            } else {
                for &(i, f) in &p.board {
                    node_w[i] += w * f;
                }
            }
            device_w.insert(d.reference.clone(), w);
        }
        let total = device_w.values().sum::<f64>();
        if (total - node_w.iter().sum::<f64>()).abs() > 1e-6 * total + 1e-12 {
            return Err(err("trial", "电气损耗和热源投影不守恒"));
        }
        Ok(TrialPower {
            node_w,
            device_w,
            candidate: serde_json::to_value(state)
                .map_err(|_| err("phaseDrive", "无法保存电气状态"))?,
        })
    }
}

pub(super) fn run_profile(
    model: &geometry::Model,
    thermal: &ThermalStudy,
    study: &Study,
    profile: &TransientStudy,
    id: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&str, usize, usize),
) -> Result<TransientResult> {
    if let Some(d) = &profile.phase_drive {
        d.validate(thermal)?;
        if d.legs
            .iter()
            .flatten()
            .any(|p| profile.committed_losses.contains_key(&p.reference))
        {
            return Err(err(
                "committedLosses",
                "同一器件不能同时使用双相驱动模型和已提交的损耗表",
            ));
        }
    }
    let driver = BoardDriver {
        model,
        thermal,
        profile,
        study,
        id,
    };
    let mut sim = Electrothermal::new(&model.net, profile, &driver, thermal.threshold_c, cancel)?;
    for key in profile.committed_losses.keys() {
        if !thermal
            .devices
            .iter()
            .any(|d| d.reference == *key && d.loss_table.is_none())
        {
            return Err(err(key, "已提交损耗缺少对应器件或与器件损耗表重复"));
        }
    }
    let mut stop = profile.windows.last().unwrap().end_s;
    if let Some(control) = &thermal.continuation {
        if let Some(previous) = &control.resume {
            sim.restore(previous)?;
        }
        if let Some(t) = control.stop_s {
            stop = t;
        }
    }
    sim.run_until(stop, cancel, progress)
}

/// 给定恒定电流和线性正温度系数的单一铜段稳态闭环。失稳时拒绝报告稳定温升。
pub fn current_driven_rise(
    current_a: f64,
    r0_ohm: f64,
    theta_kpw: f64,
    alpha_per_k: f64,
) -> Result<f64> {
    if !current_a.is_finite()
        || !positive(r0_ohm)
        || !positive(theta_kpw)
        || !alpha_per_k.is_finite()
    {
        return Err(err("feedback", "电阻、热阻、电流和线性温度系数无效"));
    }
    let base = theta_kpw * current_a.powi(2) * r0_ohm;
    let denominator = 1. - base * alpha_per_k;
    if !positive(denominator) || !nonnegative(base / denominator) {
        return Err(err("feedback", "恒流热反馈失稳，无有限稳定温升"));
    }
    Ok(base / denominator)
}
