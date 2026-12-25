use ddea_control::injection::{self, Sample, SweepConfig};
use ddea_control::pfc::{PfcConfig, PfcInput, PfcLoops};
use ddea_control::pfc_replay::{self, Measurement, PfcDrive};
use ddea_control::sweep;
use ddea_control::totem::TotemConfig;
use serde_json::{Value, json};
use std::f64::consts::{FRAC_PI_2, TAU};

const PFC: &str = include_str!("../../../tests/control/c4/pfc.json");
const PROTECTION: &str = include_str!("../../../tests/control/c4/protection.json");
const SWEEP: &str = include_str!("../../../tests/control/c4/sweep.json");

#[test]
fn v10_warm_window_tracks_the_signed_sine_and_actual_gates() {
    let report = pfc_replay::analyze(serde_json::from_str(PFC).unwrap()).unwrap();
    assert_eq!(report["duration_ns"], 200_000_000);
    assert_eq!(report["locked_periods"], 10_000);
    assert_eq!(report["blocked_periods"], 0);
    assert_eq!(report["zero_crossings"], 20);
    let trace = report["trace"].as_array().unwrap();
    assert_eq!(trace.len(), 10_000);
    let peak = report["design"]["initial_peak_a"].as_f64().unwrap();
    for (k, frame) in trace.iter().enumerate() {
        let tick = 10_000 + k as u64;
        let c = &frame["control"];
        assert_eq!(c["tick"], tick);
        assert_eq!(c["outer_updated"], k % 50 == 0);
        assert_eq!(c["peak_tick"], (tick - 1) / 50 * 50);
        let expected = peak * (TAU * k as f64 / 1000.).sin();
        let error = c["reference_a"].as_f64().unwrap() - expected;
        assert!(error.abs() < 0.005, "reference error at {tick}: {error} A");
        let gates = &frame["gates"];
        assert_eq!(gates["zero_crossing"], k % 500 == 0);
        assert_eq!(gates["input"]["boost_duty"], c["duty"]);
        let mut cursor = tick * 20_000;
        for segment in gates["segments"].as_array().unwrap() {
            assert_eq!(segment["start_ns"], cursor);
            cursor = segment["end_ns"].as_u64().unwrap();
            assert!(!(segment["fast_high"] == true && segment["fast_low"] == true));
            assert_eq!(
                segment[if k % 1000 < 500 {
                    "line_high"
                } else {
                    "line_low"
                }],
                false
            );
        }
        assert_eq!(cursor, (tick + 1) * 20_000);
    }
}

#[test]
fn v10_cold_fault_across_zero_and_loss_of_line_require_requalification() {
    let report = pfc_replay::analyze(serde_json::from_str(PROTECTION).unwrap()).unwrap();
    let trace = report["trace"].as_array().unwrap();
    assert_eq!(trace[0]["pll"]["locked"], false);
    assert_eq!(trace[4497]["control"]["enabled"], true);
    assert_eq!(trace[4500]["gates"]["zero_crossing"], true);
    assert_eq!(trace[4503]["gates"]["fault_cleared"], true);
    assert_eq!(trace[4503]["control"]["recovered"], true);
    assert_eq!(
        trace[4503]["gates"]["segments"][0]["end_ns"],
        4503 * 20_000 + 200
    );
    assert_eq!(trace[4800]["pll"]["locked"], false);
    assert_eq!(trace[5500]["pll"]["locked"], false);
    assert_eq!(trace.last().unwrap()["control"]["enabled"], true);
    for (i, f) in trace.iter().enumerate() {
        let blocked = f["pll"]["locked"] == false || (4498..4503).contains(&i);
        assert_eq!(f["gates"]["blocked"], blocked);
        if blocked {
            let segments = f["gates"]["segments"].as_array().unwrap();
            assert_eq!(segments.len(), 1);
            for key in ["fast_high", "fast_low", "line_high", "line_low"] {
                assert_eq!(segments[0][key], false);
            }
            if i > 0 {
                for key in ["current_integral", "voltage_integral"] {
                    assert_eq!(f["control"][key], trace[i - 1]["control"][key]);
                }
            }
        }
    }
}

#[test]
fn retry_and_checkpoint_replay_preserve_pll_loop_and_dead_time() {
    let pwm = TotemConfig {
        period_ns: 10_000,
        ..Default::default()
    };
    assert!(PfcDrive::new(Default::default(), Default::default(), pwm).is_err());
    let mut drive =
        PfcDrive::new(Default::default(), Default::default(), Default::default()).unwrap();
    let sample = |tick| Measurement {
        tick,
        vac_v: 325. * (TAU * tick as f64 / 1000.).sin(),
        vdc_v: 399.,
        current_a: 0.,
        fault: tick == 5000,
    };
    for tick in 0..4999 {
        drive.step(sample(tick)).unwrap();
    }
    let mut checkpoint = drive.clone();
    assert!(drive.step(sample(5000)).is_err());
    assert!(
        drive
            .step(Measurement {
                vdc_v: 0.,
                ..sample(4999)
            })
            .is_err()
    );
    for tick in 4999..5501 {
        let a = drive.step(sample(tick)).unwrap();
        let b = checkpoint.step(sample(tick)).unwrap();
        assert_eq!(a.pll, b.pll);
        assert_eq!(a.control, b.control);
        assert_eq!(a.gates, b.gates);
    }
}

#[test]
fn injected_current_error_matches_the_actual_discrete_pi_at_fixed_crest() {
    // Freeze the operating point, NOT the PI state. Each window ends with a
    // preview of the next sample; it must not consume an extra fast tick.
    let c = PfcConfig::default();
    let mut loops = PfcLoops::new(c).unwrap();
    let mut tick = 0;
    let grid = [500., 1000., 2500.].map(|hz| hz * TAU);
    let points = injection::sweep(&grid, SweepConfig::default(), |s| {
        let count = (s.period_s() * c.sample_hz).round() as usize;
        let mut samples = Vec::new();
        for i in 0..=count {
            let t_s = i as f64 / c.sample_hz;
            let input = s.value(t_s);
            let snapshot = PfcInput {
                tick,
                vdc_v: 400.,
                vac_v: 325.,
                current_a: 10. - input,
                phase_rad: FRAC_PI_2,
                phase_valid: true,
                fault: false,
            };
            let f = if i == count {
                loops.clone().step(snapshot)?
            } else {
                tick += 1;
                loops.step(snapshot)?
            };
            samples.push(Sample {
                t_s,
                input,
                output: f.duty,
                limited: f.current_limited,
                ..Default::default()
            });
        }
        Ok(samples)
    })
    .unwrap();
    for point in points {
        let z = point.response.unwrap();
        // Kp + Ki Ts / (1 - exp(-j omega Ts)), integrate before output.
        let half = c.current_ki / (2. * c.sample_hz);
        assert!((z.re - c.current_kp - half).abs() < 1e-10);
        assert!((z.im + half / (point.omega_rad_s / (2. * c.sample_hz)).tan()).abs() < 1e-10);
    }
}

#[test]
fn v11_analytic_vs_time_domain_and_rejected_frequencies() {
    let mut input: Value = serde_json::from_str(SWEEP).unwrap();
    let r = sweep::analyze(input.clone()).unwrap();
    for row in r["injected_minus_l0"].as_array().unwrap() {
        assert!(row["gain_db"].as_f64().unwrap().abs() < 1e-4);
        assert!(row["phase_deg"].as_f64().unwrap().abs() < 1e-4);
    }
    let crossings = r["injected"]["margins"]["gain_crossings"]
        .as_array()
        .unwrap();
    assert_eq!(crossings.len(), 1);
    assert!((crossings[0]["omega_rad_s"].as_f64().unwrap() - 1000. * 3_f64.sqrt()).abs() < 0.01);
    assert!((crossings[0]["phase_margin_deg"].as_f64().unwrap() - 120.).abs() < 0.001);
    input["output_limit"] = json!(0.015);
    let clipped = sweep::analyze(input).unwrap();
    assert!(
        clipped["trials"][0]["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("Limited"))
    );
    assert!(clipped["injected_minus_l0"][0].is_null());
    assert_eq!(clipped["injected"]["margins"]["gain_crossings"], json!([]));
}
