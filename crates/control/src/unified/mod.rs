//! 独立离散控制任务。在同一时刻的全部微步成功后，才发布新状态和事件。
mod blocks;
mod cache;
mod compile;
mod graph;
mod models;
mod runtime;
pub use cache::{CachePolicy, CacheStats, Observation, PlanCache};
pub use models::linear_models;

use crate::{Result, Tick};
use blocks::{Memory, Operator};
use graph::Stage;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

type Inputs = BTreeMap<String, f64>;

#[derive(Clone)]
pub struct Machine {
    program: Arc<Program>,
    state: State,
    last_interrupt: Option<Tick>,
    stats: CacheStats,
    workspace: Arc<Mutex<runtime::Workspace>>,
}

struct Program {
    tasks: Vec<Task>,
    blocks: Vec<Block>,
    policy: CachePolicy,
}

struct Task {
    id: String,
    period: Tick,
    phase: Tick,
    priority: i32,
    microstep: u32,
    members: Vec<usize>,
    stages: Vec<Stage>,
    transfers: Vec<Transfer>,
}

struct Block {
    id: String,
    source: String,
    kind: String,
    task: usize,
    op: Operator,
    inputs: BTreeMap<String, Signal>,
}

impl Block {
    fn source(&self) -> String {
        self.source.clone()
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Signal {
    Local(usize),
    Held(usize),
    External(String),
}

#[derive(PartialEq)]
struct Transfer {
    source: Signal,
    window: usize,
    ratio: u64,
    phase: u64,
    average: bool,
}

#[derive(Clone, Copy, Default)]
struct Window {
    published: f64,
    sum: f64,
    count: u64,
}

#[derive(Clone)]
struct State {
    clocks: Vec<Clock>,
    memory: Vec<Memory>,
    windows: Vec<Window>,
    states: Vec<f64>,
}

#[derive(Clone, Copy)]
struct Clock {
    sequence: u64,
    next: Option<Tick>,
}

impl State {
    fn read(&self, source: &Signal, inputs: &Inputs) -> Result<f64> {
        match source {
            Signal::Local(i) => Ok(self.memory[*i].output),
            Signal::Held(i) => Ok(self.windows[*i].published),
            Signal::External(port) => inputs
                .get(port)
                .copied()
                .filter(|x| x.is_finite())
                .ok_or_else(|| format!("control.input 外部输入 {port} 缺少有限值。")),
        }
    }

    fn gather(&self, block: &Block, inputs: &Inputs) -> Result<Inputs> {
        block
            .inputs
            .iter()
            .map(|(port, source)| Ok((port.clone(), self.read(source, inputs)?)))
            .collect()
    }

    fn publish(&mut self, task: &Task, sequence: u64, inputs: &Inputs) -> Result<()> {
        for transfer in &task.transfers {
            let sample = self.read(&transfer.source, inputs)?;
            let window = &mut self.windows[transfer.window];
            if transfer.average {
                window.sum += sample;
                window.count += 1;
                if !window.sum.is_finite() {
                    return Err(format!(
                        "control.nonfinite 任务 {} 的抽取窗口累加溢出。",
                        task.id
                    ));
                }
            }
            // 序号从零起。首窗含相位所在样本，共 phase + 1 个样本。
            if sequence % transfer.ratio == transfer.phase {
                window.published = if transfer.average {
                    window.sum / window.count as f64
                } else {
                    sample
                };
                window.sum = 0.;
                window.count = 0;
            }
        }
        Ok(())
    }
}

impl Machine {
    /// 从已校验的统一结构计划编译，不解析旧实验或启动外部代码。
    pub fn compile(plan: &Value) -> Result<Self> {
        cache::local(plan, false)
    }

    pub fn next_tick(&self) -> Option<Tick> {
        self.state
            .clocks
            .iter()
            .filter_map(|clock| clock.next)
            .min()
    }

    pub fn values(&self) -> BTreeMap<String, f64> {
        self.program
            .blocks
            .iter()
            .zip(&self.state.memory)
            .filter(|(block, _)| !matches!(block.op, Operator::Scope))
            .map(|(block, memory)| (block.source(), memory.output))
            .collect()
    }

    /// 由外设在 ISR 实际开始时触发单任务实例。时刻和间隔均为整数皮秒。
    /// 第一次调用使用名义周期，之后使用两次启动的真实间隔。
    pub fn fire_interrupt(
        &mut self,
        tick: Tick,
        dt: Tick,
        inputs: &BTreeMap<String, f64>,
    ) -> Result<Vec<Value>> {
        let [task] = self.program.tasks.as_slice() else {
            return Err("control.clock 中断控制实例只允许一个任务。".into());
        };
        let sequence = self.state.clocks[0].sequence;
        let valid = match self.last_interrupt {
            Some(last) => tick.checked_sub(last) == Some(dt) && dt > 0,
            None => sequence == 0 && task.phase == 0 && dt == task.period,
        };
        if !valid {
            return Err(
                "control.clock 中断时刻与实际启动间隔不符，禁止混用周期和中断调度。".into(),
            );
        }
        if dt != task.period && self.program.blocks.iter().any(|b| b.op.fixed_period()) {
            return Err("control.clock 固定周期离散对象不能使用可变的中断间隔。".into());
        }
        if self.program.policy.workspace || self.program.policy.combinations {
            return self.dispatch(tick, Some(dt), inputs);
        }
        let mut trial = self.state.clone();
        let mut events = Vec::new();
        task.fire(
            &self.program.blocks,
            &mut trial,
            tick,
            dt,
            inputs,
            &mut events,
        )?;
        trial.clocks[0] = Clock {
            sequence: sequence
                .checked_add(1)
                .ok_or("control.clock 中断序号溢出。")?,
            next: None,
        };
        self.state = trial;
        self.last_interrupt = Some(tick);
        Ok(events)
    }

    /// 只允许推进至最早一次触发。输入为该时刻根输入端口的完整快照。
    pub fn fire(&mut self, tick: Tick, inputs: &BTreeMap<String, f64>) -> Result<Vec<Value>> {
        if self.next_tick() != Some(tick) {
            return Err(format!(
                "control.clock 时刻 {tick} ps 不是下一次控制任务触发。"
            ));
        }
        if self.program.policy.workspace || self.program.policy.combinations {
            return self.dispatch(tick, None, inputs);
        }
        self.stats.combination_builds += 1;
        let mut trial = self.state.clone();
        let mut events = Vec::new();
        let program = &self.program;
        let due: Vec<_> = trial
            .clocks
            .iter()
            .enumerate()
            .filter_map(|(i, clock)| (clock.next == Some(tick)).then_some(i))
            .collect();
        for group in due.chunk_by(|&a, &b| program.tasks[a].microstep == program.tasks[b].microstep)
        {
            // 跨任务只能从独立传输槽读取。同组按优先级执行，但组内不发布。
            for &index in group {
                let task = &program.tasks[index];
                task.fire(
                    &program.blocks,
                    &mut trial,
                    tick,
                    task.period,
                    inputs,
                    &mut events,
                )?;
            }
            for &index in group {
                let task = &program.tasks[index];
                let sequence = trial.clocks[index].sequence;
                trial.publish(task, sequence, inputs)?;
                let next_sequence = sequence
                    .checked_add(1)
                    .ok_or_else(|| format!("control.clock 任务 {} 的序号溢出。", task.id))?;
                trial.clocks[index] = Clock {
                    sequence: next_sequence,
                    next: task
                        .period
                        .checked_mul(next_sequence)
                        .and_then(|dt| task.phase.checked_add(dt)),
                };
            }
        }
        self.state = trial;
        Ok(events)
    }
}

impl Task {
    fn fire(
        &self,
        blocks: &[Block],
        state: &mut State,
        tick: Tick,
        dt: Tick,
        inputs: &Inputs,
        events: &mut Vec<Value>,
    ) -> Result<()> {
        let time = tick as f64 / 1e12;
        let mut updates = Vec::with_capacity(self.members.len());
        let evaluate = |block: &Block, old, values: &Inputs, states: &[f64]| {
            block
                .op
                .step(old, values, time, dt as f64 / 1e12, states)
                .map_err(|why| {
                    format!(
                        "control.nonfinite 控制块 {} 在 {tick} ps 求值失败，{why}",
                        block.id
                    )
                })
        };
        for stage in &self.stages {
            match stage {
                Stage::Single(i) => {
                    let block = &blocks[*i];
                    let old = state.memory[*i];
                    let mut values = if matches!(block.op, Operator::Delay) {
                        Inputs::new()
                    } else {
                        state.gather(block, inputs)?
                    };
                    if block.op.deferred_error() {
                        // 这里只发布旧状态确定的输出。真实误差在闭合反馈路径后读取。
                        values.insert("in".into(), 0.);
                        let (preview, _) = evaluate(block, old, &values, &state.states)?;
                        state.memory[*i].output = preview.output;
                        updates.push((*i, old.output, None, json!({})));
                        continue;
                    }
                    let (new, fields) = evaluate(block, old, &values, &state.states)?;
                    state.memory[*i] = new;
                    updates.push((*i, old.output, Some(values), fields));
                }
                Stage::Linear(system) => {
                    let outputs = system.solve(blocks, state, inputs)?;
                    for (&i, value) in system.members.iter().zip(outputs) {
                        let left = std::mem::replace(&mut state.memory[i].output, value);
                        updates.push((i, left, None, json!({})));
                    }
                }
            }
        }
        updates.sort_unstable_by_key(|row| row.0);
        for (i, left, values, mut fields) in updates {
            let block = &blocks[i];
            // 延时、零权重端口与线性环不建立普通直通依赖，输入须在全任务求值后记录。
            let deferred = matches!(block.op, Operator::Delay)
                || block
                    .inputs
                    .keys()
                    .any(|port| block.op.coefficient(port) == Some(0.));
            let values = match values {
                Some(values) if !deferred => values,
                _ => state.gather(block, inputs)?,
            };
            if matches!(block.op, Operator::Delay) {
                let value = values["in"];
                state.memory[i].stored = value;
                fields["stored"] = json!(value);
            }
            if block.op.deferred_error() {
                let mut old = state.memory[i];
                old.output = left;
                (state.memory[i], fields) = evaluate(block, old, &values, &state.states)?;
            }
            if let Operator::Plant(model) = &block.op {
                model
                    .advance(time, values[model.ports().0], &mut state.states)
                    .map_err(|why| format!("{why} 控制块 {}，时刻 {tick} ps。", block.id))?;
                fields["x"] = json!(&state.states[model.states.clone()]);
            }
            events.push(json!({"source":block.source(),"tick":tick,"eventTime":time,
                "clockId":self.id,"sequence":state.clocks[block.task].sequence,"microstep":self.microstep,
                "left":left,"right":state.memory[i].output,"inputs":values,"state":fields}));
        }
        Ok(())
    }
}
