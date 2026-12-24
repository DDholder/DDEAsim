//! Compile once for analysis, then start independent average-model and PWM runs.
use crate::continuous::StateSpace;
use crate::discrete::{self, DiscreteBlock, DiscreteModel, Method};
use crate::{ChannelConfig, ControlChannel, Result};

#[derive(Clone, Copy, Debug)]
pub struct DutyDesign {
    pub kp: f64,
    pub ki: f64,
    /// (Kd, filter pole in rad/s). None selects a PI without a filter state.
    pub derivative: Option<(f64, f64)>,
    pub bias: f64,
    pub lower: f64,
    pub upper: f64,
}

#[derive(Clone, Debug)]
pub struct DutyPlan {
    design: DutyDesign,
    continuous: StateSpace,
    sampled: DiscreteModel,
}

impl DutyDesign {
    pub fn compile(self, ts: f64, method: Method) -> Result<DutyPlan> {
        if !(0. <= self.lower
            && self.lower < self.upper
            && self.upper <= 1.
            && (self.lower..=self.upper).contains(&self.bias))
        {
            return Err("expected 0 <= lower <= bias <= upper <= 1 and lower < upper".into());
        }
        let continuous = match self.derivative {
            Some((kd, pole)) => discrete::filtered_pid(self.kp, self.ki, kd, pole)?,
            None => discrete::pi(self.kp, self.ki)?,
        };
        let sampled = discrete::discretize(&continuous, ts, method)?;
        Ok(DutyPlan {
            design: self,
            continuous,
            sampled,
        })
    }
}

impl DutyPlan {
    pub fn continuous(&self) -> &StateSpace {
        &self.continuous
    }
    pub fn sampled(&self) -> &DiscreteModel {
        &self.sampled
    }

    pub fn start(&self) -> Result<DutyRun> {
        let block = self.sampled.block(&vec![0.; self.sampled.system.a.len()])?;
        Ok(DutyRun {
            design: self.design,
            block,
        })
    }

    /// The C2 channel owns sampling, write delay, shadow load and dead time.
    /// No equivalent delay or second modulator is inserted here.
    pub fn channel(
        &self,
        config: ChannelConfig,
        reference_v: f64,
    ) -> Result<ControlChannel<'static>> {
        let period = config.period as f64;
        let dt = config.tick_seconds * period;
        if !reference_v.is_finite()
            || !dt.is_finite()
            || (dt - self.sampled.ts).abs() > 8. * f64::EPSILON * self.sampled.ts
        {
            return Err("invalid reference or sampling period does not match PWM clock".into());
        }
        if (period * self.design.upper).round() >= period {
            return Err("upper duty not representable by PWM counter".into());
        }
        let mut run = self.start()?;
        ControlChannel::new(config, move |_, elapsed, v| {
            if elapsed != dt {
                return Err("missed sample in fixed-rate controller".into());
            }
            Ok(run.step(reference_v, v)?.duty)
        })
    }
}

#[derive(Clone, Debug)]
pub struct DutyRun {
    design: DutyDesign,
    block: DiscreteBlock,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DutySample {
    pub duty: f64,
    pub limited: bool,
    pub frozen: bool,
}

impl DutyRun {
    pub fn reset(&mut self) {
        self.block.reset();
    }

    /// Only call on accepted samples. Unsaturated output is exactly the linear
    /// design plus bias; saturation freezes the integrator, not the filter.
    pub fn step(&mut self, reference_v: f64, measurement_v: f64) -> Result<DutySample> {
        let c = self.design;
        let error = reference_v - measurement_v;
        let raw = c.bias + self.block.output(error)?;
        if !raw.is_finite() {
            return Err("non-finite duty command".into());
        }
        let previous = self.block.state()[0];
        let increasing = c.ki.is_sign_positive() == error.is_sign_positive();
        let frozen = c.ki != 0.
            && error != 0.
            && ((raw > c.upper && increasing) || (raw < c.lower && !increasing));
        // Tustin's direct term contains half the current integral increment.
        // A frozen integrator must not contribute that half-step either.
        let model = self.block.model();
        let command = if frozen && matches!(model.method, Method::Tustin { .. }) {
            raw - 0.5 * model.system.b[0] * error
        } else {
            raw
        };
        if !command.is_finite() {
            return Err("non-finite anti-windup command".into());
        }
        self.block.step(error)?;
        if frozen {
            self.block.state_mut()[0] = previous;
        }
        let duty = command.clamp(c.lower, c.upper);
        Ok(DutySample {
            duty,
            limited: frozen || duty != command,
            frozen,
        })
    }
}
