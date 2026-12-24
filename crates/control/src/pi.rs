use crate::Result;

#[derive(Debug, Clone, Copy)]
pub struct PiConfig {
    pub kp: f64,
    pub ki: f64,
    pub bias: f64,
    pub lower: f64,
    pub upper: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PiResult {
    pub error: f64,
    pub integral: f64,
    pub unclamped: f64,
    pub duty: f64,
    pub frozen: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct DiscretePi {
    config: PiConfig,
    integral: f64,
}

impl DiscretePi {
    pub fn new(config: PiConfig, initial_integral: f64) -> Result<Self> {
        if config.lower >= config.upper
            || ![
                config.kp,
                config.ki,
                config.bias,
                config.lower,
                config.upper,
                initial_integral,
            ]
            .into_iter()
            .all(f64::is_finite)
        {
            return Err("PI requires finite parameters and lower < upper".into());
        }
        Ok(Self {
            config,
            integral: initial_integral,
        })
    }

    pub fn integral(&self) -> f64 {
        self.integral
    }

    /// Conditional integration: clamp only after deciding whether to commit.
    pub fn step(&mut self, reference: f64, measurement: f64, dt: f64) -> Result<PiResult> {
        if dt < 0.0 || ![reference, measurement, dt].into_iter().all(f64::is_finite) {
            return Err("PI requires finite inputs and nonnegative dt".into());
        }
        let c = self.config;
        let error = reference - measurement;
        let delta = c.ki * dt * error;
        let base = c.bias + c.kp * error;
        let trial = base + self.integral + delta;
        if !trial.is_finite() {
            return Err("Non-finite PI trial output".into());
        }
        let frozen = (trial > c.upper && delta > 0.) || (trial < c.lower && delta < 0.);
        let integral = if frozen {
            self.integral
        } else {
            self.integral + delta
        };
        let unclamped = base + integral;
        if !unclamped.is_finite() {
            return Err("Non-finite PI output".into());
        }
        self.integral = integral;
        Ok(PiResult {
            error,
            integral,
            unclamped,
            duty: unclamped.clamp(c.lower, c.upper),
            frozen,
        })
    }
}
