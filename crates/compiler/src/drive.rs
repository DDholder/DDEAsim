//! 载波边沿按绝对周期计算，控制回调只发生在已接受的时刻。
use super::*;
use ddea_control::{Controller, DiscretePi, PiConfig};
use ddea_project::{DutySource, SampledPi};

fn config(pi: &SampledPi) -> PiConfig {
    PiConfig {
        kp: pi.kp,
        ki: pi.ki,
        bias: pi.bias,
        lower: pi.lower,
        upper: pi.upper,
    }
}

pub(super) fn initial_duty(pi: &SampledPi) -> Result<f64> {
    match &pi.source {
        Some(s) => s.sample(0.),
        None => Ok(pi.fixed_duty.unwrap_or(0.5)),
    }
}

/// 只核对内置同步 PI 的数值与比较寄存器范围。独立的算术副本不构造控制通道、
/// 不调用 ISR。首个载波装载既有半周期初值，新命令只写影子寄存器。
pub(super) fn preview_sampled(pi: &SampledPi, sample: &Sample) -> Result<(f64, bool)> {
    if pi.source.is_some() || pi.fixed_duty.is_some() {
        let duty = initial_duty(pi)?;
        return Ok((duty, (duty * pi.period as f64).round() > 0.));
    }
    let (p, n) = pi.feedback.as_ref().context("PI 缺少电压测量输入。")?;
    let measurement = voltage(sample, p)? - voltage(sample, n)?;
    let period = pi.period as f64;
    let duty = DiscretePi::new(config(pi), pi.initial)
        .and_then(|mut trial| trial.step(pi.target, measurement, period * TICK))
        .map_err(anyhow::Error::msg)?
        .duty;
    ensure!(
        duty >= 0. && (duty * period).round() < period,
        "同步 PI 初始占空比超出 PWM 可表示的范围。"
    );
    Ok((duty, true))
}

pub struct SampledPwm {
    pub id: String,
    ctl: Option<Controller>,
    period: u64,
    source: Option<DutySource>,
    feedback: Option<(String, String)>,
    pub duty: f64,
    active: u64,
}
impl SampledPwm {
    pub fn bind(pi: SampledPi, reject: bool) -> Result<Self> {
        let period = pi.period;
        let duty = initial_duty(&pi)?;
        let ctl = if pi.source.is_none() && pi.fixed_duty.is_none() {
            Some(
                Controller::with_sampled_pi(config(&pi), pi.target, pi.initial, reject, period)
                    .map_err(anyhow::Error::msg)?,
            )
        } else {
            None
        };
        Ok(Self {
            id: pi.drive,
            ctl,
            period,
            source: pi.source,
            feedback: pi.feedback,
            duty,
            active: (duty * period as f64).round() as u64,
        })
    }
    pub fn sample(&mut self, tick: u64, sample: &Sample, events: &mut Vec<Value>) -> Result<bool> {
        let t = tick as f64 * TICK;
        let old = self.active;
        let before = self.duty;
        let mut log = |s: &str, l: f64, r: f64| events.push(event(s, t, l, r));
        if let Some(ctl) = &mut self.ctl {
            let (p, n) = self.feedback.as_ref().context("PI 缺少电压测量输入。")?;
            let v = voltage(sample, p)? - voltage(sample, n)?;
            let out = ctl.step(tick, v, false).map_err(anyhow::Error::msg)?;
            self.duty = out.duty;
            self.active = out.active;
            if tick.is_multiple_of(self.period) {
                log("pwm.load", old as f64, self.active as f64);
            }
            if out.latched {
                log("adc.latch", v, v);
            }
            if out.ready {
                log("adc.ready", 0., 1.);
            }
            if out.written {
                log("isr.write", before, out.duty);
            }
        } else if tick.is_multiple_of(self.period)
            && let Some(source) = &self.source
        {
            self.duty = source.sample(t)?;
            self.active = (self.duty * self.period as f64).round() as u64;
        }
        if self.ctl.is_none() && tick.is_multiple_of(self.period) {
            log("pwm.load", old as f64, self.active as f64);
        }
        Ok(tick % self.period < self.active)
    }
}

fn duty_source<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<DutySource>, D::Error> {
    let raw = <Value as serde::Deserialize>::deserialize(d)?;
    DutySource::parse(&raw, "/experiment/drives/dutySource")
        .map(Some)
        .map_err(serde::de::Error::custom)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pwm {
    pub id: String,
    frequency: f64,
    duty: Option<f64>,
    pub(super) control: Option<String>,
    #[serde(default, deserialize_with = "duty_source")]
    duty_source: Option<DutySource>,
    #[serde(default)]
    phase: f64,
    #[serde(default)]
    dead_time: f64,
    #[serde(default)]
    inverted: bool,
    #[serde(skip)]
    pub next: f64,
    #[serde(skip)]
    loaded: f64,
}
impl Pwm {
    pub fn parse(v: &Value, end: f64) -> Result<Self> {
        let pwm: Self = serde_json::from_value(v.clone()).context("PWM 驱动参数无效。")?;
        ensure!(
            pwm.frequency > 0.
                && pwm.frequency * end <= 1e6
                && (0.0..1.).contains(&pwm.phase)
                && (0.0..1.).contains(&(pwm.dead_time * pwm.frequency))
                && [
                    pwm.duty.is_some(),
                    pwm.control.is_some(),
                    pwm.duty_source.is_some()
                ]
                .into_iter()
                .filter(|present| *present)
                .count()
                    == 1
                && pwm.duty.is_none_or(|d| (0.0..=1.).contains(&d)),
            "驱动 {} 的频率、死区、相位或占空比无效。",
            pwm.id
        );
        Ok(pwm)
    }
    pub fn initial(&self, outputs: &Storage) -> Result<bool> {
        Ok(self.evaluate(0., outputs)?.2)
    }
    pub fn update(&mut self, t: f64, outputs: &Storage) -> Result<bool> {
        let (loaded, next, high) = self.evaluate(t, outputs)?;
        self.loaded = loaded;
        self.next = next;
        Ok(high)
    }
    fn evaluate(&self, t: f64, outputs: &Storage) -> Result<(f64, f64, bool)> {
        let cycle = t * self.frequency - self.phase;
        let k = (cycle + 32. * f64::EPSILON * cycle.abs().max(1.)).floor();
        let start = (k + self.phase) / self.frequency;
        let loaded = if t == 0. || same(start, t) {
            match (&self.control, &self.duty_source) {
                (Some(id), _) => outputs
                    .get(id)
                    .with_context(|| format!("找不到驱动控制量 {id}。"))?
                    .clamp(0., 1.),
                (_, Some(source)) => source.sample(t)?,
                _ => self.duty.context("PWM 输入未连接。")?,
            }
        } else {
            self.loaded
        };
        let period = self.frequency.recip();
        let split = start + loaded * period;
        let end = (k + 1. + self.phase) / self.frequency;
        let (a, b) = if self.inverted {
            (split + self.dead_time, end)
        } else {
            (start + self.dead_time, split)
        };
        let next = [a, b, end]
            .into_iter()
            .filter(|&x| x > t && !same(x, t))
            .fold(end, f64::min);
        ensure!(next > t, "驱动 {} 的边沿间隔低于时间分辨率。", self.id);
        Ok((loaded, next, (t > a || same(t, a)) && t < b && !same(t, b)))
    }
}
