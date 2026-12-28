//! 同步驱动先装载影子寄存器，理想驱动在同刻控制发布后装载。
use super::*;

const COUNT_PS: u64 = 100_000;

#[derive(Clone)]
pub(super) struct Carrier {
    id: String,
    duty: String,
    enable: Option<String>,
    cycle: u64,
    boundary: u64,
    fall: Option<f64>,
    counts: Option<u64>,
    active: f64,
    shadow: f64,
    high: bool,
}

impl Carrier {
    pub(super) fn new(v: &Value) -> Result<Self> {
        let cycle = control_ticks(1. / v["frequency"].as_f64().context("缺少载波频率。")?)?;
        let counts = match key(v, "mode")? {
            "synchronous" if cycle >= 2 * COUNT_PS && cycle.is_multiple_of(COUNT_PS) => {
                Some(cycle / COUNT_PS)
            }
            "ideal" => None,
            _ => anyhow::bail!("无效的联合驱动模式或周期。"),
        };
        let mut drive = Self {
            id: key(v, "id")?.into(),
            duty: key(v, "dutyPort")?.into(),
            enable: v["enablePort"].as_str().map(str::to_owned),
            cycle,
            boundary: 0,
            fall: None,
            counts,
            active: 0.,
            shadow: v["initialDuty"].as_f64().context("驱动缺少初始占空比。")?,
            high: false,
        };
        drive.active = drive.compare(drive.shadow)?;
        drive.high = drive.active > 0.;
        Ok(drive)
    }

    pub(super) fn synchronous(&self) -> bool {
        self.counts.is_some()
    }

    pub(super) fn modulation(&self, values: &mut Modulation) {
        let loaded = self.counts.map_or(self.active, |n| self.active / n as f64);
        values.set(&self.id, self.shadow, loaded);
    }

    fn compare(&self, duty: f64) -> Result<f64> {
        ensure!(
            (0.0..=1.).contains(&duty),
            "驱动 {} 的占空比 {duty} 超出 0 至 1。",
            self.id
        );
        let Some(n) = self.counts else {
            return Ok(duty);
        };
        let count = (duty * n as f64).round();
        ensure!(
            count < n as f64,
            "驱动 {} 的占空比 {duty} 量化后达到周期上限 {n}。",
            self.id
        );
        Ok(count)
    }

    pub(super) fn next(&self) -> f64 {
        self.fall.unwrap_or_else(|| seconds(self.boundary))
    }

    pub(super) fn gate(&self, enabled: &Gates) -> Result<(String, bool)> {
        let allowed = enabled
            .get(&self.id)
            .with_context(|| format!("驱动 {} 没有关联开关。", self.id))?;
        Ok((self.id.clone(), self.high && *allowed))
    }

    fn log(&self, source: &str, left: f64, right: f64) -> Value {
        json!({"source":source,"drive":self.id,"tick":self.boundary,"eventTime":seconds(self.boundary),"left":left,"right":right})
    }

    fn load(&mut self, events: &mut Vec<Value>) -> Result<()> {
        let next = self.compare(self.shadow)?;
        events.push(self.log("pwm.load", self.active, next));
        self.active = next;
        Ok(())
    }

    pub(super) fn before_sample(&mut self, t: f64, events: &mut Vec<Value>) -> Result<()> {
        if self.fall.is_some_and(|f| same(f, t)) {
            self.fall = None;
            self.high = false;
        }
        if self.synchronous() && same(t, seconds(self.boundary)) {
            self.load(events)?;
        }
        Ok(())
    }

    pub(super) fn after_sample(
        &mut self,
        t: f64,
        values: &Storage,
        events: &mut Vec<Value>,
    ) -> Result<()> {
        let start = seconds(self.boundary);
        if !same(t, start) {
            return Ok(());
        }
        // 工程层已核对占空比、使能、载波同周期且零相位。
        let get = |port: &str| {
            values
                .get(port)
                .copied()
                .with_context(|| format!("驱动 {} 缺少端口 {port}。", self.id))
        };
        let duty = get(&self.duty)?;
        let enabled = self
            .enable
            .as_deref()
            .map(get)
            .transpose()?
            .is_none_or(|v| v != 0.);
        self.compare(duty)?;
        events.push(self.log("isr.write", self.shadow, duty));
        self.shadow = duty;
        if !self.synchronous() {
            self.load(events)?;
        }
        self.high = enabled && self.active > 0.;
        let next = self
            .boundary
            .checked_add(self.cycle)
            .context("联合载波时刻溢出。")?;
        self.fall = if !self.high || (self.counts.is_none() && self.active == 1.) {
            None
        } else {
            let edge = match self.counts {
                Some(_) => seconds(self.boundary + self.active as u64 * COUNT_PS),
                None => start + self.active * seconds(self.cycle),
            };
            ensure!(
                edge > start && !same(edge, start) && !same(edge, seconds(next)),
                "驱动 {} 的脉宽超出可分辨范围。",
                self.id
            );
            Some(edge)
        };
        self.boundary = next;
        Ok(())
    }
}
