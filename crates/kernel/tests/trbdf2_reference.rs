//! Independent scalar checks for the TR-BDF2 amplification factor. Do not call
//! the integrator: a stale factor is intentionally used as the negative control.
use std::f64::consts::{SQRT_2, TAU};

const GAMMA: f64 = 2.0 - SQRT_2;
const A: f64 = GAMMA / 2.0;
const B: f64 = 1.0 / (GAMMA * (2.0 - GAMMA));

#[test]
fn changing_the_step_must_invalidate_the_factor() {
    fn gain(z: f64, factored_z: f64) -> f64 {
        let denominator = 1.0 - A * factored_z;
        let stage = (1.0 + A * z) / denominator;
        (B * stage + (1.0 - B)) / denominator
    }
    let (first, second) = (-0.1, -0.01);
    let initial = gain(first, first);
    let exact = (first + second).exp();
    assert!((initial * gain(second, second) / exact - 1.0).abs() < 1e-4);
    assert!((initial * gain(second, first) / exact - 1.0).abs() > 0.01);
}

#[test]
fn oscillatory_mode_converges_over_one_hundred_cycles() {
    let mut previous = (100.0, f64::INFINITY);
    for steps in [20, 50, 100, 200] {
        let angle = TAU / f64::from(steps);
        // For z = i*angle, R(z) = (1 + (2B-1)Az) / (1 - Az)^2.
        let a = A * angle;
        let b = (2.0 * B - 1.0) * a;
        let magnitude = 1.0_f64.hypot(b) / (1.0 + a * a);
        let phase = b.atan() + 2.0 * a.atan();
        let count = 100 * steps;
        let loss = 100.0 * (1.0 - magnitude.powi(count));
        let lag = (angle - phase).to_degrees() * f64::from(count);
        assert!(loss > 0.0 && loss < previous.0);
        assert!(lag > 0.0 && lag < previous.1);
        previous = (loss, lag);
    }
}
