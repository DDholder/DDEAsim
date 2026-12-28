//! G2/V08 synthetic fixture. C3 produces the gates once; N3 and the independent
//! charge-space RK4 reference both consume those physical intervals.
pub mod unified;
use anyhow::{Context, Result, anyhow, ensure};
use ddea_control::{
    AdcSide,
    llc::{LlcConfig, LlcGate, LlcPfm},
};
use ddea_kernel::{
    BridgeGate::{High, Low, Off},
    LlcCycle, LlcModel, LlcSample, PfmEdge, TurnOn, Zvs, llc_reference, run_llc_edges,
};
use serde_json::{Value, json};

const CLOCK: f64 = 10e9; // 0.1 ns resolution at the rail-contact boundary
const BEFORE: usize = 5;
const CYCLES: usize = BEFORE + 60;
const COARSE: f64 = 50e-9;
const FINE: f64 = 25e-9;
// Resolve sub-mV cycle drift even on incomplete, hard commutations.
const DEAD_STEPS: usize = 10;
fn seconds(tick: u64) -> f64 {
    tick as f64 / CLOCK
}

struct Drive {
    edges: Vec<PfmEdge>,
    windows: Vec<[f64; 4]>,
    loads: Vec<Value>,
    actual_hz: f64,
}

// Only unmasked, complete complementary cycles are measurements for this
// fixture. A pulse missing in C2 must not silently become a predicted edge.
fn drive(requested_hz: f64, dead_ticks: u64, cycles: usize) -> Result<Drive> {
    let initial_hz = if requested_hz == 100e3 { 120e3 } else { 100e3 };
    let mut pfm = LlcPfm::new(LlcConfig {
        timer_hz: CLOCK,
        min_hz: 80e3,
        max_hz: 130e3,
        initial_hz,
        slew_hz_per_s: None,
        dead_time: dead_ticks,
        latch_fault: true,
    })
    .map_err(anyhow::Error::msg)?;
    let mut edges = vec![];
    let mut windows = vec![];
    let mut loads = vec![];
    let mut tick = 0;
    let mut previous = None;
    let mut actual_hz = 0.;
    let mut write_tick = None;
    for cycle in 0..cycles {
        // Write at counter zero: this load must still use the *old* shadow.
        let command = (cycle == BEFORE - 1).then_some(requested_hz);
        let first = pfm
            .step(tick, command, false, false)
            .map_err(anyhow::Error::msg)?;
        let p = first.pwm;
        ensure!(
            p.load
                && first.active_write_tick == write_tick
                && p.version == u64::from(cycle >= BEFORE),
            "C3: inconsistent timer load at tick {tick}"
        );
        if command.is_some() {
            write_tick = Some(tick);
        }
        let end = tick + p.period;
        let mut ticks = Vec::with_capacity(4);
        for t in tick..end {
            let frame = if t == tick {
                first
            } else {
                pfm.step(t, None, false, false)
                    .map_err(anyhow::Error::msg)?
            };
            let pwm = frame.pwm;
            let gate = match (pwm.high, pwm.low) {
                (false, false) => Off,
                (true, false) => High,
                (false, true) => Low,
                (true, true) => return Err(anyhow!("C3: overlapping gates at {t}")),
            };
            ensure!(
                !pwm.blocked && pwm.load == (t == tick) && pwm.version == p.version,
                "C3: unexpected mask or reload at {t}"
            );
            if Some(gate) == previous {
                ensure!(
                    frame.pre_turn_on.is_none(),
                    "C3: stale turn-on probe at {t}"
                );
                continue;
            }
            let dead_time_start = match frame.pre_turn_on {
                Some(probe) => {
                    ensure!(
                        probe.tick == t
                            && probe.side == AdcSide::Left
                            && probe.version == p.version
                            && matches!(
                                (gate, probe.gate),
                                (High, LlcGate::High) | (Low, LlcGate::Low)
                            )
                            && ticks.last() == Some(&probe.dead_time_start),
                        "C3: wrong turn-on window at {t}"
                    );
                    Some(seconds(probe.dead_time_start))
                }
                None => {
                    ensure!(gate == Off, "C3: missing left probe at {t}");
                    None
                }
            };
            edges.push(PfmEdge {
                time: seconds(t),
                gate,
                version: p.version,
                cycle_end: seconds(end),
                dead_time_start,
            });
            ticks.push(t);
            previous = Some(gate);
        }
        let &[start, high, off, low] = ticks.as_slice() else {
            return Err(anyhow!("C3: incomplete pulses in cycle {cycle}"));
        };
        ensure!(
            start == tick
                && high - start == dead_ticks
                && low - off == dead_ticks
                && previous == Some(Low),
            "C3: invalid dead time in cycle {cycle}"
        );
        windows.push([high - start, off - high, low - off, end - low].map(seconds));
        actual_hz = first.actual_hz;
        loads.push(json!({"load_tick":tick,"time_s":seconds(tick),"period_ticks":p.period,"version":p.version,
            "active_write_tick":first.active_write_tick,"actual_hz":actual_hz,"shadow_hz":first.shadow_hz,
            "write_hz":command,"high_tick":high,"high_off_tick":off,"low_tick":low}));
        tick = end;
    }
    Ok(Drive {
        edges,
        windows,
        loads,
        actual_hz,
    })
}

#[derive(Clone, Copy)]
struct Probe {
    vds_v: f64,
    current_a: f64,
    available_nc: f64,
    required_nc: f64,
    clamp_ns: f64,
    margin_ns: f64,
    verdict: Zvs,
}
impl From<TurnOn> for Probe {
    fn from(a: TurnOn) -> Self {
        Self {
            vds_v: a.vds,
            current_a: a.current,
            available_nc: a.available * 1e9,
            required_nc: a.required() * 1e9,
            clamp_ns: a.clamp * 1e9,
            margin_ns: a.margin.expect("synthetic limits") * 1e9,
            verdict: a.verdict,
        }
    }
}
impl From<llc_reference::Probe> for Probe {
    fn from(a: llc_reference::Probe) -> Self {
        // Apply the fixed synthetic card independently, not N3's verdict.
        let excess = a.charge - a.required;
        let verdict = if a.current <= 0. || a.vds > 0.5 || excess < -2e-9 {
            Zvs::Failed
        } else if a.current <= 0.01 || excess <= 2e-9 || a.clamp <= 10e-9 {
            Zvs::Critical
        } else {
            Zvs::Established
        };
        Self {
            vds_v: a.vds,
            current_a: a.current,
            available_nc: a.charge * 1e9,
            required_nc: a.required * 1e9,
            clamp_ns: a.clamp * 1e9,
            margin_ns: a.clamp * 1e9 - 5.,
            verdict,
        }
    }
}
impl Probe {
    fn json(self) -> Value {
        json!({"vds_v":self.vds_v,"current_a":self.current_a,"available_nc":self.available_nc,
            "required_nc":self.required_nc,"clamp_ns":self.clamp_ns,"margin_ns":self.margin_ns,
            "verdict":format!("{:?}",self.verdict)})
    }
}

#[derive(Clone, Copy)]
struct Measurement {
    gain: f64,
    phase_deg: f64,
    high: Probe,
    low: Probe,
}
impl From<LlcCycle> for Measurement {
    fn from(c: LlcCycle) -> Self {
        Self {
            gain: c.gain,
            phase_deg: c.phase_deg,
            high: c.high.into(),
            low: c.low.into(),
        }
    }
}
impl From<llc_reference::Reference> for Measurement {
    fn from(c: llc_reference::Reference) -> Self {
        Self {
            gain: c.gain,
            phase_deg: c.phase_deg,
            high: c.high.into(),
            low: c.low.into(),
        }
    }
}
impl Measurement {
    fn json(self) -> Value {
        json!({"gain":self.gain,"phase_deg":self.phase_deg,"high":self.high.json(),"low":self.low.json()})
    }
}

struct Limits {
    gain: f64,
    phase_deg: f64,
    volts: f64,
    amps: f64,
    ns: f64,
    nc: f64,
}
const STEP: Limits = Limits {
    gain: 2e-5,
    phase_deg: 0.001,
    volts: 0.002,
    amps: 1e-4,
    ns: 0.005,
    nc: 0.01,
};
const REFERENCE: Limits = Limits {
    gain: 3e-5,
    phase_deg: 0.002,
    volts: 0.01,
    amps: 1e-4,
    ns: 0.02,
    nc: 0.05,
};
const SETTLED: Limits = Limits {
    gain: 1e-7,
    phase_deg: 1e-5,
    volts: 1e-4,
    amps: 1e-5,
    ns: 0.001,
    nc: 0.001,
};
impl Limits {
    fn json(&self) -> Value {
        json!({"gain":self.gain,"phase_deg":self.phase_deg,"vds_v":self.volts,"current_a":self.amps,
            "available_nc":self.nc,"required_nc":self.nc,"clamp_ns":self.ns,"margin_ns":self.ns})
    }
    fn compare(&self, a: Measurement, b: Measurement) -> (Value, bool) {
        let gain = (a.gain - b.gain).abs();
        let phase = (a.phase_deg - b.phase_deg).abs();
        let probe = |x: Probe, y: Probe| {
            let vds = (x.vds_v - y.vds_v).abs();
            let current = (x.current_a - y.current_a).abs();
            let available = (x.available_nc - y.available_nc).abs();
            let required = (x.required_nc - y.required_nc).abs();
            let clamp = (x.clamp_ns - y.clamp_ns).abs();
            let margin = (x.margin_ns - y.margin_ns).abs();
            let same = x.verdict == y.verdict && x.verdict != Zvs::Unverified;
            (
                json!({"vds_v":vds,"current_a":current,"available_nc":available,"required_nc":required,
              "clamp_ns":clamp,"margin_ns":margin,"verdict_match":same}),
                same && vds <= self.volts
                    && current <= self.amps
                    && available <= self.nc
                    && required <= self.nc
                    && clamp <= self.ns
                    && margin <= self.ns
                    && (x.clamp_ns > 0.) == (y.clamp_ns > 0.),
            )
        };
        let (high, h) = probe(a.high, b.high);
        let (low, l) = probe(a.low, b.low);
        (
            json!({"gain":gain,"phase_deg":phase,"high":high,"low":low}),
            gain <= self.gain && phase <= self.phase_deg && h && l,
        )
    }
}

fn waveform(d: &Drive, trace: &[LlcSample], bus: f64) -> Result<Vec<Value>> {
    trace.iter().map(|s| {
        let k = d.edges.partition_point(|e| e.time <= s.time) - 1;
        let edge = d.edges[k];
        let left = if s.time == edge.time { d.edges[k-1].gate } else { edge.gate };
        ensure!(s.gate == left,"N3/C3 gate mismatch at {}",s.time);
        let clamp = match s.clamp { Some(High) => 1, Some(Low) => -1, _ => 0 };
        Ok(json!({"time_s":s.time,"frequency_hz":d.loads[k/4]["actual_hz"],
            "high":u8::from(edge.gate==High),"low":u8::from(edge.gate==Low),"clamp":clamp,
            "high_left":u8::from(left==High),"low_left":u8::from(left==Low),
            "switch_v":s.switch_voltage,"primary_v":s.primary_voltage,"ir_a":s.resonant_current,
            "im_a":s.magnetizing_current,"vds_high_v":bus-s.switch_voltage,"vds_low_v":s.switch_voltage}))
    }).collect()
}

struct Point {
    report: Value,
    fine: Measurement,
    passed: bool,
    waveform: Vec<Value>,
    loads: Vec<Value>,
}

fn measure(d: &Drive, load: f64, capture: bool) -> Result<Point> {
    let model = LlcModel {
        load,
        ..LlcModel::synthetic()
    };
    let mut trace = vec![];
    let start = d.edges[4 * (BEFORE - 3)].time;
    let stop = d.edges[4 * (BEFORE + 4)].time;
    let coarse = run_llc_edges(&model, &d.edges, COARSE, 16, DEAD_STEPS, |_| {})?;
    let fine = run_llc_edges(&model, &d.edges, FINE, 16, 2 * DEAD_STEPS, |s| {
        if capture && (start..=stop).contains(&s.time) {
            trace.push(s);
        }
    })?;
    let last = CYCLES - 1;
    let c = Measurement::from(coarse.cycles[last]);
    let f = Measurement::from(fine.cycles[last]);
    let r = Measurement::from(llc_reference::simulate_windows(load, &d.windows));
    let (step_error, step_ok) = STEP.compare(c, f);
    let (reference_error, ref_ok) = REFERENCE.compare(f, r);
    let (coarse_reference_error, coarse_ok) = REFERENCE.compare(c, r);
    let (fine_drift, fine_settled) = SETTLED.compare(f, fine.cycles[last - 1].into());
    let (coarse_drift, coarse_settled) = SETTLED.compare(c, coarse.cycles[last - 1].into());
    let passed = step_ok && ref_ok && coarse_ok && fine_settled && coarse_settled;
    let report = json!({"actual_hz":d.actual_hz,"load_ohm":load,"coarse":c.json(),"fine":f.json(),
        "reference":r.json(),"step_error":step_error,"reference_error":reference_error,
        "coarse_reference_error":coarse_reference_error,"fine_drift":fine_drift,"coarse_drift":coarse_drift,
        "accepted_steps":{"coarse":coarse.accepted_steps,"fine":fine.accepted_steps},
        "settled":fine_settled && coarse_settled,"passed":passed});
    let mut loads = vec![];
    if capture {
        for (load, cycle) in d.loads.iter().zip(fine.cycles) {
            let mut entry = load.clone();
            entry["measurement"] = Measurement::from(cycle).json();
            loads.push(entry);
        }
    }
    Ok(Point {
        report,
        fine: f,
        waveform: waveform(d, &trace, model.bus)?,
        loads,
        passed,
    })
}

/// Full fixed-card sweep. The top-level waveform is an unthinned window of
/// accepted endpoints from the 100 -> 120 kHz, 10 ohm, 200 ns fine run.
pub fn report() -> Result<Value> {
    let mut points = vec![];
    let mut loads = vec![];
    let mut samples = vec![];
    let mut boundaries = vec![];
    let mut passed = true;
    let mut previous = None::<(f64, Probe)>;
    for requested_hz in [100e3, 90e3, 120e3] {
        let dead_ticks: &[u64] = if requested_hz == 100e3 {
            &[500, 1430, 1440, 1451, 1452, 1500, 1550, 1560, 2000]
        } else if requested_hz == 90e3 {
            &[2000, 5000]
        } else {
            &[2000]
        };
        for &dead in dead_ticks {
            let d = drive(requested_hz, dead, CYCLES)?;
            let ns = dead as f64 / 10.;
            let resistances: &[f64] = match dead {
                2000 => &[5., 10., 20.],
                5000 => &[5.],
                _ => &[10.],
            };
            for &load in resistances {
                let capture = requested_hz == 120e3 && dead == 2000 && load == 10.;
                let result = measure(&d, load, capture)
                    .with_context(|| format!("V08: {requested_hz} Hz, {load} ohm, {ns} ns"))?;
                let mut point = result.report;
                point["requested_hz"] = json!(requested_hz);
                point["dead_time_ns"] = json!(ns);
                point["period_ticks"] = d.loads[BEFORE]["period_ticks"].clone();
                passed &= result.passed;
                if capture {
                    samples = result.waveform;
                    loads = result.loads;
                }
                if requested_hz == 100e3 && load == 10. {
                    let f = result.fine;
                    let a = f.high;
                    passed &=
                        a.verdict == f.low.verdict && (a.clamp_ns > 0.) == (f.low.clamp_ns > 0.);
                    if let Some((prior, b)) = previous {
                        let kind = match (b.verdict, a.verdict) {
                            (Zvs::Failed, Zvs::Critical) => Some("failed_to_critical"),
                            (Zvs::Critical, Zvs::Established) => Some("critical_to_established"),
                            _ if b.clamp_ns == 0. && a.clamp_ns > 0. => Some("first_clamp"),
                            _ => None,
                        };
                        if let Some(kind) = kind {
                            boundaries.push(json!({"kind":kind,"actual_hz":d.actual_hz,"load_ohm":load,"lower_ns":prior,"upper_ns":ns}));
                        }
                    }
                    previous = Some((ns, a));
                }
                points.push(point);
            }
        }
    }
    passed &= boundaries.iter().map(|b| b["kind"].as_str()).eq([
        Some("failed_to_critical"),
        Some("first_clamp"),
        Some("critical_to_established"),
    ]) && !samples.is_empty();
    let m = LlcModel::synthetic();
    Ok(
        json!({"schema":"ddea.llc/1","synthetic":true,"passed":passed,"tick_s":CLOCK.recip(),
        "coarse_step_ns":COARSE*1e9,"fine_step_ns":FINE*1e9,"reference_step_ns":llc_reference::MAX_STEP*1e9,
        "coarse_dead_subdivisions":DEAD_STEPS,"fine_dead_subdivisions":2*DEAD_STEPS,
        "model":{"bus_v":m.bus,"temperature_c":m.temperature_c,"lr_h":m.lr,"cr_f":m.cr,"lm_h":m.lm,
            "turns_ratio":m.turns,"ron_ohm":m.ron,"stray_f":m.stray,"termination":"secondary_ac_resistor",
            "qoss_high_v_c":m.high.points(),"qoss_low_v_c":m.low.points()},
        "step_limits":STEP.json(),"reference_limits":REFERENCE.json(),"settled_limits":SETTLED.json(),
        "cycles_before_change":BEFORE,"cycles_after_change":CYCLES-BEFORE,
        "points":points,"boundaries":boundaries,"loads":loads,"waveform":samples,
        "waveform_case":{"requested_hz":120e3,"load_ohm":10.,"dead_time_ns":200.,
            "gate_side":"right","clamp_side":"left","probe_side":"left"}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifted_period_uses_old_shadow_and_retains_tank_state() -> Result<()> {
        let d = drive(120e3, 2000, BEFORE + 1)?;
        let write = &d.loads[BEFORE - 1];
        let loaded = &d.loads[BEFORE];
        assert_eq!(write["period_ticks"], 100000);
        assert_eq!(write["shadow_hz"], loaded["actual_hz"]);
        assert_eq!(loaded["active_write_tick"], write["load_tick"]);
        assert_eq!(loaded["period_ticks"], 83334);
        assert_eq!(loaded["high_tick"], 502000);
        assert_ne!(d.actual_hz, 120e3);
        let m = LlcModel::synthetic();
        let run = run_llc_edges(&m, &d.edges, FINE, 16, 2 * DEAD_STEPS, |_| {})?;
        let changed = run.cycles[BEFORE];
        assert_eq!(changed.high.time, seconds(502000));
        assert_ne!(changed.high.vds, run.cycles[0].high.vds);
        let oracle = llc_reference::simulate_windows(m.load, &d.windows);
        let (errors, ok) = REFERENCE.compare(changed.into(), oracle.into());
        assert!(ok, "first cycle after reload: {errors}");
        Ok(())
    }

    #[test]
    fn incomplete_gate_windows_are_not_measured() {
        assert!(drive(120e3, 0, 1).is_err());
        assert!(drive(120e3, 50000, 1).is_err());
    }
}
