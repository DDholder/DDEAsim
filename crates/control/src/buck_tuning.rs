//! Read-only L0 design probe. No project execution, firmware or record publication.
use crate::bode::{self, BodeCurve, Timing};
use crate::continuous::{BuckCcm, BuckPoint, StateSpace};
use crate::discrete::{DiscreteModel, Method, discretize};
use crate::multirate::{Schedule, Triggers};
use crate::tuning::{DutyDesign, DutyPlan};
use crate::{AdcConfig, ChannelConfig, ChannelInput, Result, TimeDecision};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Design {
    format: String,
    vin_v: f64,
    l_h: f64,
    c_f: f64,
    load_ohm: f64,
    switching_hz: f64,
    duty: f64,
    kp: f64,
    ki: f64,
    derivative: Option<Derivative>,
    limits: [f64; 2],
    method: String,
    prewarp_rad_s: Option<f64>,
    omega_rad_s: Vec<f64>,
    reference_step_v: f64,
    periods: usize,
    ticks_per_period: u64,
    multirate: Option<Schedule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Derivative {
    kd: f64,
    filter_rad_s: f64,
}

fn coefficients(s: &StateSpace) -> Value {
    json!({"a": s.a, "b": s.b, "c": s.c, "d": s.d})
}

fn curve(response: &BodeCurve) -> Value {
    Value::Array(
        response
            .points
            .iter()
            .map(|p| {
                json!({
                    "omega_rad_s": p.omega_rad_s, "gain_db": p.gain_db, "phase_deg": p.phase_deg
                })
            })
            .collect(),
    )
}

/// Shared CLI/editor entry for `ddea.buck-tuning/1`. Only return a complete
/// result: no partial Bode curves or truncated traces on a failed sample.
pub fn analyze(source: Value) -> Result<Value> {
    Ok(analyze_design(source)?.output)
}

/// Keep typed results for the desktop; `output` is exactly the CLI payload.
pub struct Analysis {
    pub output: Value,
    pub l1_pi: Option<L1Pi>,
    pub buck: BuckCcm,
    pub op: BuckPoint,
    pub held: DiscreteModel,
    pub plan: DutyPlan,
    pub continuous: (BodeCurve, BodeCurve),
    pub sampled: (BodeCurve, BodeCurve),
    pub schedule: Option<(f64, Vec<Triggers>)>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct L1Pi {
    pub kp: f64,
    pub ki: f64,
    pub bias: f64,
}

pub fn analyze_design(source: Value) -> Result<Analysis> {
    let design = Design::deserialize(&source).map_err(|e| e.to_string())?;
    if design.format != "ddea.buck-tuning/1" {
        return Err("unsupported tuning format".into());
    }
    if !(1..=4096).contains(&design.omega_rad_s.len()) {
        return Err("expected 1..4096 frequency points".into());
    }
    if !(1..=4096).contains(&design.periods)
        || !(2..=65536).contains(&design.ticks_per_period)
        || design.periods as u64 * design.ticks_per_period > 2_000_000
    {
        return Err(
            "expected 1..4096 periods and 2..65536 ticks per period, at most 2000000 ticks".into(),
        );
    }
    let mut result = design.evaluate()?;
    result.output["design"] = source;
    Ok(result)
}

impl Design {
    // C3 outputs Cx + De, then advances x += Be. G1 first integrates,
    // so its unsaturated output is I_old + (kp + ki*Ts)e. Never silently
    // truncate a PID or change the supported G1 sample time or limits.
    fn l1_pi(&self, plan: &DutyPlan) -> Option<L1Pi> {
        if self.derivative.is_some() || self.switching_hz != 100_000. || self.limits != [0.05, 0.95]
        {
            return None;
        }
        let model = plan.sampled();
        let cb = model.system.c[0] * model.system.b[0];
        let kp = model.system.d - cb;
        let ki = cb / model.ts;
        ((0.0..=1.).contains(&kp) && (0.0..=100.).contains(&ki)).then_some(L1Pi {
            kp,
            ki,
            bias: self.duty,
        })
    }

    fn evaluate(&self) -> Result<Analysis> {
        let schedule = self
            .multirate
            .as_ref()
            .map(|s| s.preview().map(|rates| (s.window_s, rates)))
            .transpose()?;
        let method = match (self.method.as_str(), self.prewarp_rad_s) {
            ("zoh", None) => Method::Zoh,
            ("tustin", prewarp_rad_s) => Method::Tustin { prewarp_rad_s },
            _ => return Err("expected zoh or tustin; prewarp requires tustin".into()),
        };
        let buck = BuckCcm {
            vin: self.vin_v,
            l: self.l_h,
            c: self.c_f,
            r: self.load_ohm,
            switching_hz: self.switching_hz,
        };
        let op = buck.operating_point(self.duty)?;
        let ts = 1. / self.switching_hz;
        let plant = buck.small_signal(self.duty)?;
        // The plant always consumes held commands, even for a Tustin controller.
        let held = discretize(&plant, ts, Method::Zoh)?;
        let plan = DutyDesign {
            kp: self.kp,
            ki: self.ki,
            derivative: self.derivative.as_ref().map(|d| (d.kd, d.filter_rad_s)),
            bias: self.duty,
            lower: self.limits[0],
            upper: self.limits[1],
        }
        .compile(ts, method)?;
        let w = &self.omega_rad_s;
        let plant_s = bode::continuous(&plant, w, Timing::default())?;
        let plant_z = bode::discrete(&held, w, Timing::default())?;
        let controller_s = bode::continuous(plan.continuous(), w, Timing::default())?;
        let controller_z = bode::discrete(plan.sampled(), w, Timing::default())?;
        let reference = op.voltage_v + self.reference_step_v;
        let period = self.ticks_per_period;
        let mut pwm = plan.channel(
            ChannelConfig {
                trigger_id: "buck/tuning/ready".into(),
                tick_seconds: ts / period as f64,
                adc: AdcConfig {
                    ideal: true,
                    ..Default::default()
                },
                period,
                initial_compare: (self.duty * period as f64).round() as u64,
                ..Default::default()
            },
            reference,
        )?;
        let mut controller = plan.start()?;
        let mut average = held.block(&[0., 0.])?;
        let mut trace = Vec::with_capacity(self.periods);
        for k in 0..self.periods {
            let voltage = op.voltage_v + average.state()[1];
            let current = op.current_a + average.state()[0];
            let cmd = controller.step(reference, voltage)?;
            buck.stage(k as f64 * ts, &[current, voltage], cmd.duty)
                .map_err(|e| format!("sample {k}: {e}"))?;
            // Replay the same measurement through the C2 channel. Its gates are
            // observed, never applied back to the already averaged plant.
            let input = ChannelInput {
                left: voltage,
                right: voltage,
                ..Default::default()
            };
            let start = k as u64 * period;
            let frame = pwm
                .step(start, input, TimeDecision::Accepted)?
                .ok_or("missing PWM load")?;
            if frame.isr.write != Some(cmd.duty) {
                return Err(format!("command mismatch at sample {k}"));
            }
            for tick in (start + 1)..(start + period) {
                pwm.step(tick, input, TimeDecision::Accepted)?;
            }
            trace.push(json!({
                "tick": start, "voltage_v": voltage, "current_a": current,
                "duty": cmd.duty, "limited": cmd.limited, "integrator_frozen": cmd.frozen,
                "linearization_valid": !cmd.limited,
                "active": frame.pwm.active, "shadow": frame.pwm.shadow
            }));
            average.step(cmd.duty - self.duty)?;
        }
        let l1_pi = self
            .l1_pi(&plan)
            .filter(|_| trace.iter().all(|p| p["linearization_valid"] == true));
        let mut output = json!({"ok":true,"scope":"buck-ccm-l0-and-ideal-pwm-replay", "l1_pi":l1_pi,
            "ts_s":ts, "upper_exclusive_rad_s":controller_z.upper_exclusive_rad_s,
            "operating_point":{"voltage_v":op.voltage_v,"current_a":op.current_a,
                "valley_current_a":op.valley_current_a},
            "plant":{"method":"zoh","sampled":coefficients(&held.system),
                "continuous_bode":curve(&plant_s),"sampled_bode":curve(&plant_z)},
            "controller":{"initial_state":vec![0.;plan.sampled().system.a.len()],
                "sampled":coefficients(&plan.sampled().system),
                "continuous_bode":curve(&controller_s),"sampled_bode":curve(&controller_z)},
            "trace":trace});
        if let Some((window, rates)) = &schedule {
            output["multirate"] = json!({"window_s":window, "rates":rates});
        }
        Ok(Analysis {
            output,
            l1_pi,
            buck,
            op,
            held,
            plan,
            continuous: (plant_s, controller_s),
            sampled: (plant_z, controller_z),
            schedule,
        })
    }
}
