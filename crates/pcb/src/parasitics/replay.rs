//! L1 事件重放以只读窗口为边界，绝不回写控制状态。
use super::*;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GateEvent {
    pub time_s: f64,
    pub high_on: bool,
    pub low_on: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplayInitial {
    pub bus_v: f64,
    pub output_v: f64,
    /// 正向电流从开关点流入输出电感。
    pub load_a: f64,
    pub switch_v: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplayWindow {
    pub start_s: f64,
    pub end_s: f64,
    pub initial: ReplayInitial,
    /// 首项给出窗口起点已经提交的门极电平，后续项仅列真实电平变化。
    pub events: Vec<GateEvent>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayReport {
    pub schema_version: u32,
    pub label: String,
    pub input_digest: String,
    pub board_sha256: String,
    pub model_digest: String,
    pub window: ReplayWindow,
    pub waveform: Vec<DptSample>,
    pub diagnostics: Vec<Diagnostic>,
    pub spice: String,
}

pub const REPLAY_LABEL: &str = "开环重放（不向 L1 反馈）";

struct Ramp(Vec<(f64, f64)>);
impl Ramp {
    fn at(&self, time: f64) -> f64 {
        let right = self.0.partition_point(|p| p.0 <= time);
        let (t, v) = self.0[right.saturating_sub(1)];
        if let Some(&(t1, v1)) = self.0.get(right).filter(|_| right > 0) {
            v + (v1 - v) * ((time - t) / (t1 - t))
        } else {
            v
        }
    }

    fn from_events(gates: &[GateEvent], study: &DptStudy, high: bool) -> Self {
        let get = |e: &GateEvent| if high { e.high_on } else { e.low_on };
        let mut on = get(&gates[0]);
        let voltage = |on| if on { study.gate_v } else { 0. };
        let mut wave = Self(vec![(gates[0].time_s, voltage(on))]);
        for edge in &gates[1..] {
            if get(edge) == on {
                continue;
            }
            on = get(edge);
            let time = edge.time_s;
            // 新边沿打断尚未完成的门极爬升时，从当时实际电平转向。
            let v = wave.at(time);
            if wave.0.last().is_some_and(|q| q.0 >= time) {
                wave.0.pop();
            }
            wave.0.push((time, v));
            let rate_time = if on { study.rise_s } else { study.fall_s };
            let end = time + rate_time * ((voltage(on) - v) / study.gate_v).abs();
            if end > time {
                wave.0.push((end, voltage(on)));
            }
        }
        wave
    }
}

impl ReplayWindow {
    pub fn validate(&self, study: &DptStudy) -> Result<()> {
        let initial = &self.initial;
        if !positive(initial.bus_v)
            || ![initial.output_v, initial.load_a, initial.switch_v]
                .iter()
                .all(|x| x.is_finite())
        {
            return Err(problem(
                "initial",
                "缺少有效的母线、输出、开关点电位或电感电流初态",
            ));
        }
        if !self.start_s.is_finite()
            || self.start_s < 0.
            || !positive(self.end_s - self.start_s)
            || !positive(study.step_s)
            || self.start_s + study.step_s == self.start_s
            || !positive(study.rise_s)
            || !positive(study.fall_s)
            || study.step_s * 5. > study.rise_s.min(study.fall_s)
            || (self.end_s - self.start_s) / study.step_s + self.events.len() as f64 > 400_000.
            || self.events.len() > 8192
        {
            return Err(problem(
                "window",
                "时间范围、步长或门极边沿无效，或超过 40 万步和 8192 个事件的预算",
            ));
        }
        if self.events.first().is_none_or(|p| p.time_s != self.start_s)
            || self.events.iter().any(|p| {
                !(self.start_s..=self.end_s).contains(&p.time_s) || (p.high_on && p.low_on)
            })
            || self.events.windows(2).any(|w| {
                w[0].time_s >= w[1].time_s
                    || (w[0].high_on, w[0].low_on) == (w[1].high_on, w[1].low_on)
            })
        {
            return Err(problem(
                "events",
                "缺首个提交状态、门极时间不连续或重复、事件越界或上下管同时导通",
            ));
        }
        Ok(())
    }

    pub(super) fn state(&self, study: &DptStudy) -> State {
        let i = &self.initial;
        let gate = &self.events[0];
        let mut x = [0.; SIZE];
        x[18] = i.output_v;
        for k in [1, 2, 8] {
            x[k] = i.bus_v;
        }
        for k in [3, 4, 10, 11] {
            x[k] = i.switch_v;
        }
        x[9] = x[10] + if gate.high_on { study.gate_v } else { 0. };
        x[12] = if gate.low_on { study.gate_v } else { 0. };
        // 死区初态沿体二极管续流，截面未知的局部电流相应取稳态分流。
        let high = gate.high_on || (!gate.low_on && i.load_a < 0.);
        x[14] = if high { i.load_a } else { 0. };
        for k in [15, 16, 17] {
            x[k] = x[14] - i.load_a;
        }
        x
    }

    pub(super) fn write_drivers(&self, study: &DptStudy, s: &mut String, reference: &str) {
        for (high, node, source) in [(true, "drv_h", "sh"), (false, "drv", reference)] {
            write!(s, "V{node} {node} {source} PWL(").unwrap();
            for (time, v) in Ramp::from_events(&self.events, study, high).0 {
                write!(s, " {:.16e} {v:.16e}", time - self.start_s).unwrap();
            }
            s.push_str(")\n");
        }
    }
}

impl Circuit<'_> {
    // 每个提交事件都位于完整时间步的末端。跨事件改步长时，重新离散伴随模型，
    // 继承已收敛的各支路电流与输入，避免丢失已存储的电场、磁场能量。
    fn inherit(&mut self, previous: &Self) {
        self.currents = previous.currents;
        self.last = previous.last;
        for (state, old) in self.states.iter_mut().zip(&previous.states) {
            state.initialize(&self.last, old.current);
        }
    }
}

/// 用同一半桥模型重放 L1 已提交的半桥驱动。窗口初态中的母线值覆盖双脉冲额定值。
/// 时间用绝对秒，网表 PWL 和 .tran 用相对秒。载荷电流从 SW 到输出为正。
pub fn run_replay(
    result: &ParasiticResult,
    study: &DptStudy,
    window: &ReplayWindow,
    cancel: &AtomicBool,
) -> Result<ReplayReport> {
    poll(cancel)?;
    window.validate(study)?;
    let mut cfg = study.clone();
    cfg.bus_v = window.initial.bus_v;
    cfg.measurement = None;
    cfg.validate()?;
    let network = &result.reduced_model;
    let plan = eka_merge_plan(result)?;
    let merged = merge(result, &plan)?;
    if network.frequency_hz[0] > 0.
        || network.frequency_hz[1] < 0.35 / cfg.rise_s.min(cfg.fall_s)
        || result.temperature_c != cfg.temperature_c
    {
        return Err(problem(
            "frequencyHz",
            "模型频带未覆盖直流与驱动边沿，或器件温度和板温不一致",
        ));
    }
    let variant = Variant::Extracted(network);
    let high = Ramp::from_events(&window.events, &cfg, true);
    let low = Ramp::from_events(&window.events, &cfg, false);
    let mut circuit = Circuit::start(&cfg, &variant, cfg.step_s, Some(window))?;
    let mut waveform = vec![circuit.sample(
        window.start_s,
        high.at(window.start_s),
        low.at(window.start_s),
    )];
    let mut prev_step = cfg.step_s;
    let mut t = window.start_s;
    for end in window.events[1..]
        .iter()
        .map(|p| p.time_s)
        .chain([window.end_s])
    {
        poll(cancel)?;
        if end == t {
            continue;
        }
        let n = ((end - t) / cfg.step_s).ceil().max(1.) as usize;
        let step = (end - t) / n as f64;
        if t + step == t || !positive(step) || waveform.len() + n > 400_001 {
            return Err(problem(
                "stepS",
                "事件间隔小于时间轴分辨率或超出短窗步数预算",
            ));
        }
        if prev_step != step {
            let mut rescaled = Circuit::start(&cfg, &variant, step, Some(window))?;
            rescaled.inherit(&circuit);
            circuit = rescaled;
            prev_step = step;
        }
        for index in 1..=n {
            if index % 256 == 0 {
                poll(cancel)?;
            }
            let time = if index == n {
                end
            } else {
                t + step * index as f64
            };
            if waveform.last().is_some_and(|last| last.time_s >= time) {
                return Err(problem("stepS", "重放采样时刻无法严格递增"));
            }
            waveform.push(circuit.drive(time, high.at(time), low.at(time))?);
        }
        t = end;
    }
    let x = window.state(&cfg);
    let initial_voltages = PORTS.map(|[p, _]| x[p]);
    let initial_model = network.spice_with_initial(Some((&initial_voltages, &x[14..18])))?;
    let binding = merged
        .spice
        .strip_prefix(&result.spice)
        .ok_or_else(|| problem("spice", "子电路与板级端口表不一致"))?;
    let net = spice(&cfg, &variant, &(initial_model + binding), Some(window));
    Ok(ReplayReport {
        schema_version:1,
        label:REPLAY_LABEL.into(),
        input_digest:frozen(&(&result.input_digest,&result.model_digest,&cfg,window))?,
        board_sha256:result.board_sha256.clone(),
        model_digest:result.model_digest.clone(),
        window:window.clone(),
        waveform,
        diagnostics:vec![
            problem("replay",REPLAY_LABEL).warning(),
            problem("initial","窗口内母线和输出电压按初值保持。封装与铜段电感初始电流按门极和续流方向分配，未观测的介质与趋肤状态取稳态。").warning(),
            problem("device","采用演示等效器件，未求解反向恢复、非线性电容和自热。").warning(),
        ],
        spice:net,
    })
}
