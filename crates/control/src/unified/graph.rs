//! 同任务内的直接依赖和常系数线性环。
use super::{Block, CacheStats, Inputs, Operator, Signal, State};
use crate::{Output, Result, analyze_graph, feedthrough::solve_dense};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

pub(super) enum Stage {
    Single(usize),
    Linear(Linear),
}

pub(super) struct Linear {
    pub members: Vec<usize>,
    rows: Vec<Row>,
    inverse: Arc<Vec<Vec<f64>>>,
    coefficients: Vec<(usize, usize, u64)>,
    path: String,
}

struct Row {
    terms: Vec<(Signal, f64)>,
}

fn dependencies(block: &Block) -> impl Iterator<Item = (usize, &str)> {
    block
        .inputs
        .iter()
        .filter_map(|(port, source)| match source {
            Signal::Local(i) => match &block.op {
                Operator::Delay => None,
                op if port == "in" && op.deferred_error() => None,
                op if op.coefficient(port) == Some(0.) => None,
                _ => Some((*i, port.as_str())),
            },
            _ => None,
        })
}

pub(super) fn stages(
    blocks: &[Block],
    members: &[usize],
    previous: Option<&[Stage]>,
    reuse_linear: bool,
    stats: &mut CacheStats,
) -> Result<Vec<Stage>> {
    if let Some(stages) = previous {
        stats.graph_hits += 1;
        return stages
            .iter()
            .map(|stage| match stage {
                Stage::Single(i) => Ok(Stage::Single(*i)),
                Stage::Linear(system) => Linear::compile(
                    blocks,
                    system.members.clone(),
                    reuse_linear.then_some(system),
                    stats,
                )
                .map(Stage::Linear),
            })
            .collect();
    }
    stats.graph_builds += 1;
    // 分配临时整数名，工程标识本身允许点号或空格。
    let name = |i| format!("{i:04}.out");
    let outputs: Vec<_> = members
        .iter()
        .map(|&i| Output {
            id: name(i),
            dependencies: dependencies(&blocks[i])
                .map(|(j, _)| name(j))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
        })
        .collect();
    let groups = analyze_graph(&outputs).map_err(|_| "control.schema 任务内部的信号依赖无效。")?;
    let mut stages = Vec::new();
    for group in groups {
        let slots: Vec<_> = group.members.iter().map(|&i| members[i]).collect();
        if group.cycle.is_empty() {
            stages.push(Stage::Single(slots[0]));
            continue;
        }
        if let Some(&i) = slots
            .iter()
            .find(|&&i| matches!(&blocks[i].op,Operator::Unsupported(kind) if kind=="ISR"))
        {
            return Err(format!(
                "control.loop_isr 含 ISR 的直通环无法执行，闭合路径为 {}。",
                path(blocks, &slots, i)
            ));
        }
        if let Some(&i) = slots
            .iter()
            .find(|&&i| !matches!(blocks[i].op, Operator::Linear { .. } | Operator::Plant(_)))
        {
            return Err(format!(
                "control.loop_nonlinear 不支持非线性直通环，闭合路径为 {}。",
                path(blocks, &slots, i)
            ));
        }
        stages.push(Stage::Linear(Linear::compile(blocks, slots, None, stats)?));
    }
    Ok(stages)
}

// 从需要诊断的块沿输入反查到自身，保证多重环中展示的路径经过该块。
fn path(blocks: &[Block], members: &[usize], root: usize) -> String {
    let mut next = BTreeMap::new();
    let mut queue = VecDeque::from([root]);
    let included: BTreeSet<_> = members.iter().copied().collect();
    while let Some(index) = queue.pop_front() {
        for (source, port) in dependencies(&blocks[index]) {
            if !included.contains(&source) || next.contains_key(&source) {
                continue;
            }
            next.insert(source, (index, port));
            if source == root {
                let mut parts = vec![blocks[root].source()];
                let mut i = root;
                loop {
                    let (dest, input) = next[&i];
                    parts.push(format!("{}.{}", blocks[dest].id, input));
                    parts.push(blocks[dest].source());
                    if dest == root {
                        return parts.join(" → ");
                    }
                    i = dest;
                }
            }
            queue.push_back(source);
        }
    }
    blocks[root].source()
}

impl Linear {
    fn compile(
        blocks: &[Block],
        members: Vec<usize>,
        previous: Option<&Self>,
        stats: &mut CacheStats,
    ) -> Result<Self> {
        let path = previous.map_or_else(
            || path(blocks, &members, members[0]),
            |old| old.path.clone(),
        );
        let n = members.len();
        // 稠密矩阵与多右端单位阵的总数据区上界，先检查再分配。
        stats.matrix_bytes += 2 * n * n * size_of::<f64>();
        if stats.matrix_bytes > 16 * 1024 * 1024 {
            return Err("control.limit 直通环矩阵超过 16 MiB 工作区上限。".into());
        }
        let positions: BTreeMap<_, _> = members
            .iter()
            .enumerate()
            .map(|(i, &slot)| (slot, i))
            .collect();
        let mut coefficients = Vec::new();
        let mut rows = Vec::new();
        for (i, &slot) in members.iter().enumerate() {
            let mut row = Row { terms: Vec::new() };
            for (port, source) in &blocks[slot].inputs {
                let weight = blocks[slot]
                    .op
                    .coefficient(port)
                    .ok_or_else(|| format!("control.loop_nonlinear 非线性直通环 {path}。"))?;
                if weight == 0. {
                    continue;
                }
                if let Signal::Local(j) = source
                    && let Some(&col) = positions.get(j)
                {
                    coefficients.push((i, col, weight.to_bits()));
                } else {
                    row.terms.push((source.clone(), weight));
                }
            }
            rows.push(row);
        }
        // 系数在计划生命周期内固定。复用带缩放和奇异判定的求解器，一次求出全部基向量响应。
        let inverse = if let Some(old) = previous.filter(|old| old.coefficients == coefficients) {
            stats.linear_hits += 1;
            old.inverse.clone()
        } else {
            stats.linear_builds += 1;
            let mut matrix = vec![vec![0.; n]; n];
            for (i, row) in matrix.iter_mut().enumerate() {
                row[i] = 1.;
            }
            let identity = matrix.clone();
            for &(i, col, bits) in &coefficients {
                matrix[i][col] -= f64::from_bits(bits);
            }
            Arc::new(solve_dense(matrix, identity).map_err(|_| {
                format!("control.loop_singular 直通环矩阵奇异或不可解，闭合路径为 {path}。")
            })?)
        };
        Ok(Self {
            members,
            rows,
            inverse,
            coefficients,
            path,
        })
    }

    pub fn solve(&self, blocks: &[Block], state: &State, inputs: &Inputs) -> Result<Vec<f64>> {
        let mut outputs = Vec::with_capacity(self.rows.len());
        self.solve_into(
            blocks,
            state,
            inputs,
            &mut Vec::with_capacity(self.rows.len()),
            &mut outputs,
        )?;
        Ok(outputs)
    }

    pub fn solve_into(
        &self,
        blocks: &[Block],
        state: &State,
        inputs: &Inputs,
        rhs: &mut Vec<f64>,
        outputs: &mut Vec<f64>,
    ) -> Result<()> {
        rhs.clear();
        outputs.clear();
        for (row, &i) in self.rows.iter().zip(&self.members) {
            let mut sum = match &blocks[i].op {
                Operator::Linear { bias, .. } => *bias,
                Operator::Plant(model) => model.bias(&state.states),
                _ => {
                    return Err(format!(
                        "control.loop_nonlinear 非线性直通环 {}。",
                        self.path
                    ));
                }
            };
            for (signal, gain) in &row.terms {
                sum += gain * state.read(signal, inputs)?;
            }
            rhs.push(sum);
        }
        for row in self.inverse.iter() {
            let result: f64 = row.iter().zip(rhs.iter()).map(|(a, b)| a * b).sum();
            if !result.is_finite() {
                return Err(format!(
                    "control.nonfinite 直通环 {} 的求解结果溢出。",
                    self.path
                ));
            }
            outputs.push(result);
        }
        Ok(())
    }
}
