//! 载波边沿按绝对周期计算，控制回调只发生在已接受的时刻。
use super::*;
use ddea_control::{Controller, PiConfig};
use ddea_project::DutySource;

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
    pub fn map_references(&mut self, reference: impl Fn(&str) -> bool) {
        let Some((p, n)) = &mut self.feedback else {
            return;
        };
        for node in [p, n] {
            if reference(node) {
                *node = "0".into();
            }
        }
    }
    pub fn bind(snapshot: &Value, reject: bool) -> Result<Option<Self>> {
        let Some(pi) = ddea_project::sampled_pi(snapshot)? else {
            return Ok(None);
        };
        let period = pi.period;
        let duty = match &pi.source {
            Some(s) => s.sample(0.)?,
            None => pi.fixed_duty.unwrap_or(0.5),
        };
        let ctl = if pi.source.is_none() && pi.fixed_duty.is_none() {
            Some(
                Controller::with_sampled_pi(
                    PiConfig {
                        kp: pi.kp,
                        ki: pi.ki,
                        bias: pi.bias,
                        lower: pi.lower,
                        upper: pi.upper,
                    },
                    pi.target,
                    pi.initial,
                    reject,
                    period,
                )
                .map_err(anyhow::Error::msg)?,
            )
        } else {
            None
        };
        Ok(Some(Self {
            id: pi.drive,
            ctl,
            period,
            source: pi.source,
            feedback: pi.feedback,
            duty,
            active: (duty * period as f64).round() as u64,
        }))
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
    control: Option<String>,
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
    pub fn update(&mut self, t: f64, outputs: &Storage) -> Result<bool> {
        let cycle = t * self.frequency - self.phase;
        let k = (cycle + 32. * f64::EPSILON * cycle.abs().max(1.)).floor();
        let start = (k + self.phase) / self.frequency;
        if t == 0. || same(start, t) {
            self.loaded = match (&self.control, &self.duty_source) {
                (Some(id), _) => outputs
                    .get(id)
                    .with_context(|| format!("找不到驱动控制量 {id}。"))?
                    .clamp(0., 1.),
                (_, Some(source)) => source.sample(t)?,
                _ => self.duty.context("PWM 输入未连接。")?,
            };
        }
        let period = self.frequency.recip();
        let split = start + self.loaded * period;
        let end = (k + 1. + self.phase) / self.frequency;
        let (a, b) = if self.inverted {
            (split + self.dead_time, end)
        } else {
            (start + self.dead_time, split)
        };
        self.next = [a, b, end]
            .into_iter()
            .filter(|&x| x > t && !same(x, t))
            .fold(end, f64::min);
        ensure!(self.next > t, "驱动 {} 的边沿间隔低于时间分辨率。", self.id);
        Ok((t > a || same(t, a)) && t < b && !same(t, b))
    }
}
