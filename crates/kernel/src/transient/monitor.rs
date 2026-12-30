//! 阈值只读取当前模式的 MNA 解。每次换流后按稳定支路标识重新绑定行号。
use super::*;
use crate::Direction;
use std::collections::BTreeSet;

#[derive(Clone, Debug)]
pub enum Monitor {
    Voltage { p: String, n: String },
    Current { component: String, sign: f64 },
}

#[derive(Clone, Debug)]
pub struct Threshold {
    pub id: String,
    pub quantity: Monitor,
    pub direction: Direction,
    pub threshold: f64,
}

#[derive(Debug)]
pub struct ThresholdHit {
    pub id: String,
    pub left: f64,
    pub time_tolerance: f64,
}

#[derive(Debug)]
pub struct AdvanceStop {
    pub time: f64,
    /// 根搜索使用的时间容差（秒），不包括积分截断误差。
    pub time_tolerance: f64,
    pub hits: Vec<ThresholdHit>,
    /// 首个自然换流或阈值触发时的左极限。普通预约没有额外截面。
    pub left: Option<Sample>,
    /// 与左极限同一模式和阶段下的电流，含带串联寄生与漏电的电容引脚电流。
    pub left_currents: Option<Storage>,
}

#[derive(Clone)]
pub(super) enum Projection {
    Branch(usize, f64),
    Difference(Option<usize>, Option<usize>, f64),
    Variable(
        Option<usize>,
        Option<usize>,
        f64,
        std::sync::Arc<dyn Fn(f64) -> f64 + Send + Sync>,
    ),
}

impl Projection {
    fn read(&self, state: &State) -> f64 {
        let value = |i: Option<usize>| i.map_or(0., |i| state.x[i]);
        match *self {
            Self::Branch(i, sign) => state.x[i] * sign,
            Self::Difference(p, n, divisor) => (value(p) - value(n)) / divisor,
            Self::Variable(p, n, sign, ref resistance) => {
                sign * (value(p) - value(n)) / resistance(state.time)
            }
        }
    }

    // 已知各 MNA 未知量的变化界，按测点自身的线性系数换算到 V 或 A。
    // 对很小的 R 不可直接用节点电压变化界代替支路电流变化界。
    pub(super) fn excursion(&self, delta: &[f64]) -> f64 {
        let change = |i: Option<usize>| i.map_or(0., |i| delta[i]);
        match *self {
            Self::Branch(i, sign) => delta[i] * sign.abs(),
            Self::Variable(..) => f64::INFINITY,
            Self::Difference(p, n, divisor) => (change(p) + change(n)) / divisor.abs(),
        }
    }
}

impl Monitor {
    fn bind(&self, plan: &CircuitPlan) -> Result<Projection> {
        match self {
            Self::Voltage { p, n } => {
                ensure!(p != n, "比较器的电压测量端不可短接。");
                Ok(Projection::Difference(plan.node(p)?, plan.node(n)?, 1.))
            }
            Self::Current { component, sign } => {
                ensure!(matches!(*sign, 1. | -1.), "比较器电流方向必须是 1 或 −1。");
                let part = plan
                    .elements()
                    .iter()
                    .find(|e| e.id == *component)
                    .ok_or_else(|| anyhow!("比较器找不到电气支路 {component}。"))?;
                match part.kind {
                    Kind::L => Ok(Projection::Branch(plan.branch(component)?, *sign)),
                    Kind::R if part.signal.is_some() => Ok(Projection::Variable(
                        plan.node(&part.p)?,
                        plan.node(&part.n)?,
                        *sign,
                        part.signal.clone().unwrap(),
                    )),
                    Kind::R => Ok(Projection::Difference(
                        plan.node(&part.p)?,
                        plan.node(&part.n)?,
                        part.value * sign,
                    )),
                    _ => Err(anyhow!("支路 {component} 的连续电流比较仅支持电感和电阻。")),
                }
            }
        }
    }
}

impl Transient {
    /// 同刻门极或源项变化后复查右极限，不从输出帧插值。
    pub fn monitor_value(&self, quantity: &Monitor) -> Result<f64> {
        let point = &self.active.point;
        let value = quantity.bind(&point.plan)?.read(&point.state);
        ensure!(value.is_finite(), "比较器测量超出数值范围。");
        Ok(value)
    }

    /// 在首个自然换流、阈值或预约处停下，先保留原门极下的结果。
    /// 调用方处理所有同刻动作后再请求下一段，已触发的阈值必须撤销或换成释放阈值。
    pub fn advance_until(
        &mut self,
        end: f64,
        drives: &Gates,
        monitors: &[Threshold],
    ) -> Result<AdvanceStop> {
        ensure!(
            drives.keys().eq(self.gates.keys()),
            "反馈推进须提交完整的门极向量。"
        );
        self.integrate_until(end, drives, Some(monitors))
    }
}

/// 当前光滑段的比较器与器件共用同一批试步、探测点和根定位。
pub(super) struct Watch {
    pub indicators: Vec<Indicator<'static>>,
    bindings: Vec<(String, String, Projection)>,
}

impl Watch {
    fn limits(&self) -> &[Indicator<'static>] {
        &self.indicators[self.indicators.len() - self.bindings.len()..]
    }

    pub fn excludes(&self, start: &State, excursion: &[f64]) -> bool {
        self.bindings
            .iter()
            .zip(self.limits())
            .all(|((_, _, read), item)| {
                let margin = (item.value)(start);
                let limit = 1.5 * read.excursion(excursion);
                margin.is_finite() && limit.is_finite() && margin < -limit - item.value_tolerance
            })
    }

    pub fn arm(&mut self, start: &State) {
        // 自然换流在容差带内会抑制已消费的根。比较器的释放由外设回差控制，
        // 每个未触发子步的起点都必须仍在触发带外，即使前一步已逼近阈值。
        let offset = self.indicators.len() - self.bindings.len();
        for item in &mut self.indicators[offset..] {
            let margin = (item.value)(start);
            if margin < 0. {
                item.value_tolerance = 1e-10_f64.min(-margin);
            }
        }
    }

    pub fn bind(
        net: &Network,
        segment: &Segment,
        limits: &[Threshold],
        options: SwitchOptions,
    ) -> Result<Self> {
        let point = &segment.point;
        let mut indicators = monitors(net, point, options.modes);
        let mut ids = BTreeSet::new();
        let mut bindings = Vec::with_capacity(limits.len());
        for (i, limit) in limits.iter().enumerate() {
            ensure!(
                !limit.id.trim().is_empty() && ids.insert(&limit.id) && limit.threshold.is_finite(),
                "比较器标识为空、重复或阈值非有限。"
            );
            let name = format!("/threshold/{i}");
            ensure!(
                !net.devices.iter().any(|d| d.id == name),
                "比较器内部名称与器件 {name} 冲突。"
            );
            let read = limit.quantity.bind(&point.plan)?;
            // 统一变换为上升过零，满足 next_step 对所有有效模式余量的同向约束。
            let sign = limit.direction.sign();
            let target = limit.threshold;
            let measurement = read.clone();
            let item = Indicator::new(&name, move |s| sign * (measurement.read(s) - target));
            let margin = (item.value)(&point.state);
            ensure!(
                margin.is_finite(),
                "比较器 {} 的初始测量超出数值范围。",
                limit.id
            );
            indicators.push(item);
            bindings.push((name, limit.id.clone(), read));
        }
        Ok(Self {
            indicators,
            bindings,
        })
    }

    pub fn initial(&self, state: &State) -> Vec<ThresholdHit> {
        self.bindings
            .iter()
            .zip(self.limits())
            .filter(|(_, item)| (item.value)(state) >= 0.)
            .map(|((_, id, read), _)| ThresholdHit {
                id: id.clone(),
                left: read.read(state),
                time_tolerance: 0.,
            })
            .collect()
    }

    pub fn extract(
        &self,
        roots: &mut Vec<String>,
        state: &State,
        time_tolerance: f64,
    ) -> Vec<ThresholdHit> {
        let mut hits = Vec::new();
        for (name, id, read) in &self.bindings {
            if let Ok(i) = roots.binary_search(name) {
                roots.remove(i);
                hits.push(ThresholdHit {
                    id: id.clone(),
                    left: read.read(state),
                    time_tolerance,
                });
            }
        }
        hits
    }
}
