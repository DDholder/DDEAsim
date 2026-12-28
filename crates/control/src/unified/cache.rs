//! 只复用任务内的求值顺序与线性环矩阵。每份新计划仍逐个绑定并校验参数、初值和端口。
use super::*;
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct CachePolicy {
    pub topology: bool,
    pub linear: bool,
    pub combinations: bool,
    pub workspace: bool,
}

impl CachePolicy {
    pub const OFF: Self = Self {
        topology: false,
        linear: false,
        combinations: false,
        workspace: false,
    };
}

impl Default for CachePolicy {
    fn default() -> Self {
        Self {
            topology: true,
            linear: true,
            combinations: true,
            workspace: true,
        }
    }
}

/// 计数属于本次编译和本运行，不写入冻结计划、事件或结果摘要。
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStats {
    pub graph_builds: u64,
    pub graph_hits: u64,
    pub linear_builds: u64,
    pub linear_hits: u64,
    pub combination_builds: u64,
    pub combination_hits: u64,
    pub bound_blocks: usize,
    pub states: usize,
    pub windows: usize,
    pub matrix_bytes: usize,
}

/// 有界编译缓存，仅保留最近一个成功编译的程序。程序不包含实例的活动状态。
#[derive(Default)]
pub struct PlanCache {
    pub(super) policy: CachePolicy,
    previous: Option<Arc<Program>>,
}

thread_local! {
    static LOCAL: RefCell<PlanCache> = RefCell::new(PlanCache::default());
}

pub(super) fn local(plan: &Value, physical_inputs: bool) -> Result<Machine> {
    LOCAL.with_borrow_mut(|cache| compile::compile_inner(plan, physical_inputs, cache))
}

impl PlanCache {
    pub fn new(policy: CachePolicy) -> Self {
        Self {
            policy,
            previous: None,
        }
    }

    pub fn compile(&mut self, plan: &Value) -> Result<Machine> {
        compile::compile_inner(plan, false, self)
    }

    pub(super) fn remember(&mut self, program: &Arc<Program>) {
        if self.policy.topology {
            self.previous = Some(program.clone());
        }
    }

    pub(super) fn lookup(&self, blocks: &[Block], tasks: &[Task]) -> Option<&[Task]> {
        let cached = self.previous.as_ref()?;
        // 不依赖调用方提供的摘要。同一连线从直通变为非直通时也必须重建 SCC。
        // Scope 的端口和跨速率传输仍在编译期完整校验，只有同任务只读接线可忽略。
        fn numerical(set: &[Block]) -> &[Block] {
            &set[..set.partition_point(|b| !matches!(b.op, Operator::Scope))]
        }
        let old = numerical(&cached.blocks);
        let blocks = numerical(blocks);
        let same = cached.tasks.len() == tasks.len()
            && old.len() == blocks.len()
            && cached.tasks.iter().zip(tasks).all(|(a, b)| {
                (
                    a.period,
                    a.phase,
                    a.priority,
                    a.microstep,
                    &a.id,
                    &a.transfers,
                ) == (
                    b.period,
                    b.phase,
                    b.priority,
                    b.microstep,
                    &b.id,
                    &b.transfers,
                )
            })
            && old.iter().zip(blocks).all(|(a, b)| {
                a.id == b.id
                    && a.kind == b.kind
                    && a.task == b.task
                    && a.inputs == b.inputs
                    && a.op.deferred_error() == b.op.deferred_error()
                    && a.inputs.keys().all(|k| {
                        (a.op.coefficient(k) == Some(0.)) == (b.op.coefficient(k) == Some(0.))
                    })
            });
        same.then_some(&cached.tasks)
    }
}

/// 只读别名绑定到特定程序，允许其快照副本共用，不能跨重编译错读同序号的块。
pub struct Observation {
    program: std::sync::Weak<Program>,
    slots: Vec<(String, usize)>,
}

impl Machine {
    /// 关闭编译与调度复用，用于逐拍对照。数值方程与事务边界保持一致。
    pub fn compile_uncached(plan: &Value) -> Result<Self> {
        PlanCache::new(CachePolicy::OFF).compile(plan)
    }

    pub fn cache_stats(&self) -> CacheStats {
        self.stats
    }

    pub fn observation(&self, aliases: &BTreeMap<String, String>) -> Result<Observation> {
        let outputs: BTreeMap<_, _> = self
            .program
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| !matches!(b.op, Operator::Scope))
            .map(|(i, b)| (b.source.as_str(), i))
            .collect();
        let slots = aliases
            .iter()
            .map(|(alias, source)| {
                let index = outputs.get(source.as_str()).ok_or_else(|| {
                    format!("control.observation 端口 {alias} 找不到输出 {source}。")
                })?;
                Ok((alias.clone(), *index))
            })
            .collect::<Result<_>>()?;
        Ok(Observation {
            program: Arc::downgrade(&self.program),
            slots,
        })
    }

    pub fn read_selected(&self, observation: &Observation) -> Result<BTreeMap<String, f64>> {
        if !std::ptr::eq(observation.program.as_ptr(), Arc::as_ptr(&self.program)) {
            return Err("control.observation 观测来自其他程序，请重新绑定。".into());
        }
        Ok(observation
            .slots
            .iter()
            .map(|(alias, i)| (alias.clone(), self.state.memory[*i].output))
            .collect())
    }
}
