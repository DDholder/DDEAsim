//! Independent V08 oracle. Uses SI units and no circuit solver or device models.
use std::f64::consts::TAU;

#[derive(Debug)]
pub struct Reference {
    pub gain: f64,
    pub phase_deg: f64,
    pub high: Probe,
    pub low: Probe,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Probe {
    pub vds: f64,
    pub current: f64,
    pub charge: f64,
    pub required: f64,
    pub clamp: f64,
}

const CR: f64 = 100e-9;
const Q_BUS: f64 = 185e-9;
pub const MAX_STEP: f64 = 0.5e-9;

// q(v) = Qoss(v) + Qoss(100) - Qoss(100-v) + Cstray*v. Integrate q,
// not v, to conserve charge across the two changes of differential C.
fn sw(q: f64) -> f64 {
    let q = q.clamp(0.0, Q_BUS);
    if q < 55e-9 {
        q / 2.75e-9
    } else if q < 130e-9 {
        20.0 + (q - 55e-9) / 1.25e-9
    } else {
        100.0 - (Q_BUS - q) / 2.75e-9
    }
}

// State is [ir, vcr, im, q]. None denotes both switches off (dead time).
type State = [f64; 4];

fn rk4(x: State, h: f64, primary_r: f64, gate: Option<f64>) -> State {
    let rhs = |[ir, vcr, im, q]: State| {
        let vs = sw(q);
        let vp = primary_r * (ir - im);
        let ig = gate.map_or(0.0, |rail| rail - vs); // 1 ohm
        [(vs - vcr - vp) / 25e-6, ir / CR, vp / 150e-6, ig - ir]
    };
    let stage = |k: State, dt: f64| std::array::from_fn(|i| x[i] + dt * k[i]);
    let a = rhs(x);
    let b = rhs(stage(a, h / 2.0));
    let c = rhs(stage(b, h / 2.0));
    let d = rhs(stage(c, h));
    std::array::from_fn(|i| x[i] + (h / 6.0) * (a[i] + 2.0 * (b[i] + c[i]) + d[i]))
}

pub fn simulate(hz: f64, load: f64, dead: f64, cycles: usize) -> Reference {
    integrate(hz, load, dead, cycles, MAX_STEP)
}

fn integrate(hz: f64, load: f64, dead: f64, cycles: usize, max_step: f64) -> Reference {
    let half = 0.5 / hz;
    assert!(cycles > 0 && load > 0.0 && half.is_finite() && dead >= 0.0 && dead < half);
    integrate_windows(
        load,
        &vec![[dead, half - dead, dead, half - dead]; cycles],
        max_step,
    )
}

/// Last cycle from zero energy, using four interval lengths (seconds) per
/// cycle: both off, high, both off, low. Only for the synthetic V08 fixture.
/// Inputs must be finite, with positive load, drive spans and step size.
pub fn simulate_windows(load: f64, windows: &[[f64; 4]]) -> Reference {
    integrate_windows(load, windows, MAX_STEP)
}

fn integrate_windows(load: f64, windows: &[[f64; 4]], max_step: f64) -> Reference {
    assert!(!windows.is_empty() && load.is_finite() && load > 0.);
    let primary_r = 4.0 * load;
    let mut x = [0.0; 4];
    let mut probes = [Probe::default(); 2];
    let (mut sr, mut si, mut pr, mut pi) = (0.0, 0.0, 0.0, 0.0);

    // Subdivide each interval separately so no RK stage straddles a gate edge.
    for (cycle, spans) in windows.iter().enumerate() {
        assert!(spans.iter().all(|s| s.is_finite() && *s >= 0.) && spans[1] > 0. && spans[3] > 0.);
        let last = cycle + 1 == windows.len();
        let hz = spans.iter().sum::<f64>().recip();
        let mut start = 0.;
        for (j, &span) in spans.iter().enumerate() {
            let gate = [None, Some(100.), None, Some(0.)][j];
            let measuring = last && gate.is_none();
            // Signed distance in charge to the incoming rail, before projection.
            let remaining = |q: f64| if j == 0 { Q_BUS - q } else { q };
            let required = remaining(x[3]);
            let vcr_start = x[1];
            let mut clamp = 0.;
            let n = ((span / max_step).ceil() as usize).max(1);
            let h = span / n as f64;
            for i in 0..=n {
                if last {
                    // Trapezoidal Fourier integral; common normalization cancels.
                    let (sin, cos) = (TAU * hz * (start + i as f64 * h)).sin_cos();
                    let weight = if i == 0 || i == n { h / 2.0 } else { h };
                    let vs = weight * sw(x[3]);
                    let vp = weight * primary_r * (x[0] - x[2]);
                    sr += vs * cos;
                    si -= vs * sin;
                    pr += vp * cos;
                    pi -= vp * sin;
                }
                if i == n {
                    break;
                }
                let mut next = rk4(x, h, primary_r, gate);
                if measuring {
                    // Use the unprojected increment for a fractional rail hit.
                    // Losing contact resets the *continuous* pre-turn-on dwell.
                    let (before, after) = (remaining(x[3]), remaining(next[3]));
                    if after > 0. {
                        clamp = 0.0;
                    } else if before == 0. {
                        clamp += h;
                    } else {
                        clamp = h * (-after) / (before - after);
                    }
                }
                next[3] = next[3].clamp(0.0, Q_BUS); // body diodes discard excess q
                x = next;
            }
            if measuring {
                let sign = if j == 0 { -1. } else { 1. };
                probes[j / 2] = Probe {
                    vds: if j == 0 { 100. - sw(x[3]) } else { sw(x[3]) },
                    current: sign * x[0],
                    charge: sign * CR * (x[1] - vcr_start),
                    required,
                    clamp,
                };
            }
            start += span;
        }
    }
    Reference {
        gain: pr.hypot(pi) / sr.hypot(si),
        phase_deg: (pi * sr - pr * si).atan2(pr * sr + pi * si).to_degrees(),
        high: probes[0],
        low: probes[1],
    }
}

#[test]
fn charge_curve_and_rails() {
    for (q_nc, volts) in [
        (-1., 0.),
        (55., 20.),
        (92.5, 50.),
        (130., 80.),
        (186., 100.),
    ] {
        assert!((sw(q_nc * 1e-9) - volts).abs() < 1e-12);
    }
}

#[test]
fn zvs_boundary_is_stable_under_step_halving() {
    let hz = 100e3;
    let load = 10.0;
    // At steady state the linear tank must also satisfy the impedance divider
    // sw/vp = 1 + jX * (1/Rp + 1/(jwLm)), whatever the drive waveform.
    let w = TAU * hz;
    let reactance = w * 25e-6 - 1.0 / (w * CR);
    let re = 1.0 + reactance / (w * 150e-6);
    let im = reactance / (4.0 * load);
    for (dead, zvs) in [(145e-9, false), (146e-9, true)] {
        let a = simulate(hz, load, dead, 16);
        let b = integrate(hz, load, dead, 16, MAX_STEP / 2.0);
        assert!((a.gain - 1.0 / re.hypot(im)).abs() < 1e-6, "{a:?}");
        assert!(
            (a.phase_deg + im.atan2(re).to_degrees()).abs() < 1e-4,
            "{a:?}"
        );
        for (a, b) in [(a.high, b.high), (a.low, b.low)] {
            assert!((a.vds - b.vds).abs() < 1e-4);
            assert!((a.charge - b.charge).abs() < 1e-12);
            assert!((a.clamp - b.clamp).abs() < 1e-12);
            assert_eq!(a.vds == 0.0, zvs, "{a:?}");
            assert_eq!(a.clamp > 0.0, zvs, "{a:?}");
            assert!((181e-9..183e-9).contains(&a.charge));
        }
    }
}

#[test]
fn rail_contact_can_end_before_turn_on() {
    let a = simulate(90e3, 5.0, 500e-9, 12).high;
    // Current reverses after contact: even excess net charge cannot prove ZVS.
    assert!(a.charge > Q_BUS);
    assert!((14.0..15.0).contains(&a.vds));
    assert_eq!(a.clamp, 0.0);
}
