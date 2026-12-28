//! 联合离散执行器。连续实例已装配进电气方程，不在此重复调度。
mod carrier;
mod hardware;
mod instance;
mod measurement;
mod protection;

use super::*;
use carrier::Carrier;
use ddea_control::TimeDecision;
use ddea_project::control_ticks;
use hardware::Hardware;
use instance::Instance;
use measurement::Measurement;
pub(crate) use protection::Protection;
use std::sync::Arc;

fn seconds(tick: u64) -> f64 {
    tick as f64 / 1e12
}

fn key<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().with_context(|| format!("联合绑定缺少 {k}。"))
}

fn rows<'a>(v: &'a Value, k: &str) -> Result<&'a [Value]> {
    v[k].as_array()
        .map(Vec::as_slice)
        .with_context(|| format!("联合计划缺少 {k}。"))
}

fn root(endpoint: &Value) -> bool {
    endpoint["path"].as_array().is_some_and(Vec::is_empty)
}

#[derive(Clone)]
pub(super) struct Joint {
    instances: Vec<Instance>,
    drivers: Vec<Carrier>,
    hardware: Vec<Hardware>,
    sensors: Arc<[Measurement]>,
    pub(super) values: Storage,
    pub(super) synchronous: bool,
    pub(super) reject: bool,
}

impl Joint {
    pub(super) fn compile(plan: &Value) -> Result<Option<Self>> {
        let Some(binding) = plan.get("coupling") else {
            return Ok(None);
        };
        let control = &plan["controlPlan"];
        let mut instances = Vec::new();
        let mut values = Storage::new();
        for instance in rows(control, "instances")?
            .iter()
            .filter(|v| v["kind"] == "control")
        {
            if let Some(slot) = Instance::new(control, instance)? {
                values.extend(slot.initial()?);
                instances.push(slot);
            }
        }
        let drivers = rows(binding, "drivers")?
            .iter()
            .filter(|v| v["mode"] != "hardware")
            .map(Carrier::new)
            .collect::<Result<Vec<_>>>()?;
        let mut sensors = rows(binding, "measurements")?
            .iter()
            .map(|m| Measurement::new(plan, m))
            .collect::<Result<Vec<_>>>()?;
        // 硬件实例由 ADC 就绪后的中断调度，不得留在零相位的普通周期队列内。
        let hardware = rows(binding, "drivers")?
            .iter()
            .filter(|v| v["mode"] == "hardware")
            .map(|v| Hardware::new(v, &mut instances, &mut sensors, &mut values))
            .collect::<Result<Vec<_>>>()?;
        let synchronous = drivers.iter().any(Carrier::synchronous);
        Ok(Some(Self {
            instances,
            drivers,
            hardware,
            sensors: sensors.into(),
            values,
            synchronous,
            reject: false,
        }))
    }

    pub(super) fn gates(&self, enabled: &Gates) -> Result<Gates> {
        let mut out = self
            .drivers
            .iter()
            .map(|drive| drive.gate(enabled))
            .collect::<Result<Gates>>()?;
        for h in &self.hardware {
            h.gates(enabled, &mut out)?;
        }
        Ok(out)
    }

    pub(super) fn hardware(&self) -> bool {
        !self.hardware.is_empty()
    }

    pub(super) fn modulation(&self, values: &mut Modulation) {
        for drive in &self.drivers {
            drive.modulation(values);
        }
        for hw in &self.hardware {
            hw.modulation(values, &self.values);
        }
    }

    pub(super) fn protect(&mut self, fault: &Gates, protection: &Protection) {
        for h in &mut self.hardware {
            h.protect(fault, protection);
        }
    }

    pub(super) fn left(
        &self,
        t: f64,
        plant: &Transient,
        stop: Option<&ddea_kernel::AdvanceStop>,
    ) -> Result<Storage> {
        let mut values = Storage::new();
        for h in &self.hardware {
            h.left(t, plant, stop, &mut values)?;
        }
        Ok(values)
    }

    pub(super) fn finish(
        &mut self,
        t: f64,
        plant: &Transient,
        left: &Storage,
        events: &mut Vec<Value>,
        control: &mut AcceptedControl<'_>,
    ) -> Result<()> {
        for h in &mut self.hardware {
            h.finish(t, plant, left, &mut self.values, events, control)?;
        }
        Ok(())
    }

    pub(super) fn preview(&self, plant: &Transient) -> Result<Storage> {
        let mut values = self.values.clone();
        measurement::capture(&self.sensors, 0, plant, &mut values)?;
        Ok(values)
    }

    fn next_tick(&self) -> Option<u64> {
        self.instances.iter().filter_map(Instance::next).min()
    }

    pub(super) fn next(&self) -> f64 {
        self.drivers
            .iter()
            .map(Carrier::next)
            .chain(self.hardware.iter().map(Hardware::next))
            .fold(self.next_tick().map_or(f64::INFINITY, seconds), f64::min)
    }

    /// 返回的副本要等电气侧的同刻换流成功才可提交。
    pub(super) fn trial(
        &self,
        t: f64,
        plant: &Transient,
        events: &mut Vec<Value>,
        control: &mut AcceptedControl<'_>,
    ) -> Result<Self> {
        if self.reject {
            let discarded = self.stage(t, plant, TimeDecision::Rejected, events, control)?;
            ensure!(discarded.is_none(), "被拒绝的候选不能进入联合提交。");
        }
        self.stage(t, plant, TimeDecision::Accepted, events, control)?
            .context("已接受的候选没有联合提交结果。")
    }

    fn stage(
        &self,
        t: f64,
        plant: &Transient,
        decision: TimeDecision,
        events: &mut Vec<Value>,
        control: &mut AcceptedControl<'_>,
    ) -> Result<Option<Self>> {
        let mut draft = self.clone();
        let due = self.next_tick().filter(|&tick| same(t, seconds(tick)));
        if let Some(tick) = due {
            measurement::capture(&draft.sensors, tick, plant, &mut draft.values)?;
        }
        // 被拒绝的候选只可试采样，不进入执行器或触碰影子寄存器。
        if decision == TimeDecision::Rejected {
            return Ok(None);
        }
        for h in &mut draft.hardware {
            h.begin(t, events)?;
        }
        for drive in &mut draft.drivers {
            drive.before_sample(t, events)?;
        }
        if let Some(tick) = due {
            for instance in &mut draft.instances {
                if instance.next() == Some(tick) {
                    instance.fire(tick, &mut draft.values, events, control)?;
                }
            }
        }
        for drive in &mut draft.drivers {
            drive.after_sample(t, &draft.values, events)?;
        }
        Ok(Some(draft))
    }
}
