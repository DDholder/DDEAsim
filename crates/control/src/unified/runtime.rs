//! 只缓存只读调度序列和可覆盖的临时槽。每次试算从调用者自己的已提交状态开始。
use super::*;

type Due = [u64; 4];

struct Agenda {
    due: Due,
    ordered: Vec<usize>,
    ends: Vec<usize>,
    events: usize,
}

impl Agenda {
    fn new(due: Due, tasks: &[Task]) -> Self {
        let ordered: Vec<_> = (0..tasks.len())
            .filter(|i| due[i / 64] & (1 << (i % 64)) != 0)
            .collect();
        let events = ordered.iter().map(|&i| tasks[i].members.len()).sum();
        let mut end = 0;
        let ends = ordered
            .chunk_by(|&a, &b| tasks[a].microstep == tasks[b].microstep)
            .map(|g| {
                end += g.len();
                end
            })
            .collect();
        Self {
            due,
            ordered,
            ends,
            events,
        }
    }
}

#[derive(Default)]
pub(super) struct Workspace {
    trial: Option<State>,
    agendas: Vec<Agenda>,
    buffers: Buffers,
}

#[derive(Default)]
struct Buffers {
    updates: Vec<Update>,
    rhs: Vec<f64>,
    outputs: Vec<f64>,
}

#[derive(Default)]
struct Update {
    left: f64,
    values: Inputs,
    fields: Value,
}

impl State {
    fn refresh(&mut self, original: &Self) {
        self.clocks.clone_from(&original.clocks);
        self.memory.clone_from(&original.memory);
        self.windows.clone_from(&original.windows);
        self.states.clone_from(&original.states);
    }
}

impl Machine {
    pub(super) fn dispatch(
        &mut self,
        tick: Tick,
        interrupt: Option<Tick>,
        inputs: &Inputs,
    ) -> Result<Vec<Value>> {
        // 联合拒步和工作点快照会克隆执行器。共享互斥临时区而不克隆旧的输入、事件或线性环向量。
        let mut guard = self
            .workspace
            .lock()
            .map_err(|_| "control.internal 控制工作区不可用。")?;
        let Workspace {
            trial,
            agendas,
            buffers,
        } = &mut *guard;
        let p = &self.program;
        let mut due = [0; 4];
        for (i, clock) in self.state.clocks.iter().enumerate() {
            if interrupt.is_some() || clock.next == Some(tick) {
                due[i / 64] |= 1 << (i % 64);
            }
        }
        let agenda = if let Some(i) = agendas
            .iter()
            .position(|a| p.policy.combinations && a.due == due)
        {
            self.stats.combination_hits += 1;
            &agendas[i]
        } else {
            self.stats.combination_builds += 1;
            if !p.policy.combinations {
                // 不保留上次的同拍组合。
                agendas.clear();
            } else if agendas.len() == 32 {
                agendas.remove(0);
            }
            agendas.push(Agenda::new(due, &p.tasks));
            agendas.last().unwrap()
        };
        let next = match trial {
            Some(next) if p.policy.workspace => {
                next.refresh(&self.state);
                next
            }
            slot => slot.insert(self.state.clone()),
        };
        let mut events = Vec::with_capacity(agenda.events);
        let mut start = 0;
        for &end in &agenda.ends {
            let group = &agenda.ordered[start..end];
            for &i in group {
                let task = &p.tasks[i];
                let dt = interrupt.unwrap_or(task.period);
                if p.policy.workspace {
                    buffers.evaluate(task, &p.blocks, next, (tick, dt), inputs, &mut events)?;
                } else {
                    task.fire(&p.blocks, next, tick, dt, inputs, &mut events)?;
                }
            }
            for &i in group {
                let task = &p.tasks[i];
                let clock = next.clocks[i];
                if interrupt.is_none() {
                    next.publish(task, clock.sequence, inputs)?;
                }
                let seq = clock
                    .sequence
                    .checked_add(1)
                    .ok_or_else(|| format!("control.clock 任务 {} 的序号溢出。", task.id))?;
                next.clocks[i] = Clock {
                    sequence: seq,
                    next: if interrupt.is_some() {
                        None
                    } else {
                        task.period
                            .checked_mul(seq)
                            .and_then(|dt| task.phase.checked_add(dt))
                    },
                };
            }
            start = end;
        }
        std::mem::swap(&mut self.state, next);
        if interrupt.is_some() {
            self.last_interrupt = Some(tick);
        }
        Ok(events)
    }
}

impl Update {
    fn gather(&mut self, block: &Block, state: &State, inputs: &Inputs) -> Result<()> {
        for (port, signal) in &block.inputs {
            let x = state.read(signal, inputs)?;
            if let Some(slot) = self.values.get_mut(port) {
                *slot = x;
            } else {
                self.values.insert(port.clone(), x);
            }
        }
        Ok(())
    }
}

impl Buffers {
    fn evaluate(
        &mut self,
        task: &Task,
        blocks: &[Block],
        state: &mut State,
        timing: (Tick, Tick),
        inputs: &Inputs,
        events: &mut Vec<Value>,
    ) -> Result<()> {
        let (tick, dt) = timing;
        let time = tick as f64 / 1e12;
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
        self.updates.resize_with(blocks.len(), Update::default);
        for stage in &task.stages {
            match stage {
                Stage::Single(i) => {
                    let block = &blocks[*i];
                    let slot = &mut self.updates[*i];
                    let old = state.memory[*i];
                    slot.left = old.output;
                    if !matches!(block.op, Operator::Delay) {
                        slot.gather(block, state, inputs)?;
                    }
                    if block.op.deferred_error() {
                        *slot
                            .values
                            .get_mut("in")
                            .ok_or("control.input 缺少控制器输入。")? = 0.;
                        let (preview, _) = evaluate(block, old, &slot.values, &state.states)?;
                        state.memory[*i].output = preview.output;
                    } else {
                        (state.memory[*i], slot.fields) =
                            evaluate(block, old, &slot.values, &state.states)?;
                    }
                }
                Stage::Linear(system) => {
                    system.solve_into(blocks, state, inputs, &mut self.rhs, &mut self.outputs)?;
                    for (&i, &value) in system.members.iter().zip(&self.outputs) {
                        let slot = &mut self.updates[i];
                        slot.left = std::mem::replace(&mut state.memory[i].output, value);
                        slot.fields = json!({});
                    }
                }
            }
        }
        // members 的下标按构图时的 ID 排序。只在全部直通输出确定后记录最终输入。
        for &i in &task.members {
            let block = &blocks[i];
            let slot = &mut self.updates[i];
            slot.gather(block, state, inputs)?;
            if matches!(block.op, Operator::Delay) {
                let value = slot.values["in"];
                state.memory[i].stored = value;
                slot.fields["stored"] = json!(value);
            }
            if block.op.deferred_error() {
                let mut old = state.memory[i];
                old.output = slot.left;
                (state.memory[i], slot.fields) = evaluate(block, old, &slot.values, &state.states)?;
            }
            if let Operator::Plant(model) = &block.op {
                model
                    .advance(time, slot.values[model.ports().0], &mut state.states)
                    .map_err(|why| format!("{why} 控制块 {}，时刻 {tick} ps。", block.id))?;
                slot.fields["x"] = json!(&state.states[model.states.clone()]);
            }
            let mut event = json!({"source":block.source,"tick":tick,"eventTime":time,
                "clockId":task.id,"sequence":state.clocks[block.task].sequence,"microstep":task.microstep,
                "left":slot.left,"right":state.memory[i].output,"inputs":slot.values});
            event["state"] = std::mem::take(&mut slot.fields);
            events.push(event);
        }
        Ok(())
    }
}
