//! 独立进程的已接受控制拍接口。电路描述、编译和内置作业均不保存或解析回调。
use super::*;

/// 依次传入实例路径、物理时刻（ps）、本地输入和内置输出。
/// 允许替换驱动命令并返回一次调用事件，内置算法的状态和事件始终独立保留。
pub type AcceptedControl<'a> =
    dyn FnMut(&[String], u64, &Storage, &mut Storage) -> Result<Option<Value>> + 'a;

pub(super) fn builtin(_: &[String], _: u64, _: &Storage, _: &mut Storage) -> Result<Option<Value>> {
    Ok(None)
}

/// 只能由负责授权和隔离的调用方使用，内核不加载任何外部模块。
pub struct FeedbackRun {
    run: Option<CircuitRun>,
}

impl FeedbackRun {
    pub fn new(snapshot: &Value, root: &Path) -> Result<Self> {
        Self::initialize(snapshot, root, false)
    }

    /// 专项验证插入一次被舍弃的试采样。工程和工作进程协议不提供该选项。
    pub fn with_rejection(snapshot: &Value, root: &Path) -> Result<Self> {
        Self::initialize(snapshot, root, true)
    }

    fn initialize(snapshot: &Value, root: &Path, reject: bool) -> Result<Self> {
        let run = Workspace::new(snapshot, root)?.initialize(reject)?.run;
        ensure!(run.joint.is_some(), "外部控制需要统一联合电路。");
        Ok(Self { run: Some(run) })
    }

    /// 接受零时刻也要等到第一帧的实际步进。外部状态不可回滚，失败后不归还作业。
    pub fn step(&mut self, control: &mut AcceptedControl<'_>) -> Result<Value> {
        let mut run = self
            .run
            .take()
            .context("联合控制作业已经终止，不得重试。")?;
        if run.seq == 0 {
            let mut initial = Vec::new();
            run.apply(0., None, &mut initial, control)?;
            run.initial = initial;
        }
        let frame = run.step_with(control)?;
        if run.seq < run.count {
            self.run = Some(run);
        }
        Ok(frame)
    }
}
