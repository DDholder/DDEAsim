//! Closed form for one forced-synchronous segment. Unlike the N2 plant,
//! this test circuit permits reverse inductor current at all times.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub i: f64,
    pub v: f64,
}

pub const INITIAL: Point = Point { i: 1.0, v: 12.0 };

pub struct ReferenceStep {
    drive: f64,
    conductance: f64,
    delta: f64,
    k: f64,
}

const L: f64 = 100e-6;
const C: f64 = 220e-6;

impl ReferenceStep {
    pub fn new(dt: f64, load: f64, high: bool) -> Option<Self> {
        if !(dt.is_finite() && dt > 0.0 && load.is_finite() && load > 0.0) {
            return None;
        }
        let conductance = load.recip();
        let alpha = conductance / (2.0 * C);
        let omega = (1.0 / (L * C) - alpha * alpha).sqrt();
        let phase = omega * dt;
        if !phase.is_finite() || omega == 0.0 {
            return None;
        }
        // exp(A dt) - I = delta I + k A. Avoid subtracting nearly equal
        // numbers at short times: the initial voltage response is O(dt²).
        let decay = (-alpha * dt).exp();
        let k = decay * phase.sin() / omega;
        let delta = (-alpha * dt).exp_m1() + alpha * k - 2.0 * decay * (phase / 2.0).sin().powi(2);
        Some(Self {
            drive: if high { 24.0 } else { 0.0 },
            conductance,
            delta,
            k,
        })
    }

    pub fn advance(&self, Point { i, v }: Point) -> Option<Point> {
        let di = self.delta * (i - self.drive * self.conductance) + self.k / L * (self.drive - v);
        let dv = self.delta * (v - self.drive) + self.k / C * (i - self.conductance * v);
        let end = Point {
            i: i + di,
            v: v + dv,
        };
        (end.i.is_finite() && end.v.is_finite()).then_some(end)
    }
}

fn close(a: Point, b: Point) {
    assert!(
        (a.i - b.i).abs() < 1e-13 && (a.v - b.v).abs() < 1e-13,
        "{a:?} vs {b:?}"
    );
}

#[test]
fn equilibrium_and_composition() {
    for load in [12.0, 6.0] {
        for high in [false, true] {
            let full = ReferenceStep::new(100e-6, load, high).unwrap();
            let half = ReferenceStep::new(50e-6, load, high).unwrap();
            let drive = if high { 24.0 } else { 0.0 };
            let eq = Point {
                i: drive / load,
                v: drive,
            };
            close(full.advance(eq).unwrap(), eq);
            close(
                half.advance(half.advance(INITIAL).unwrap()).unwrap(),
                full.advance(INITIAL).unwrap(),
            );
        }
    }
}

#[test]
fn switching_reverse_current_and_tiny_step() {
    // Independently tabulated 60-digit Taylor series in the G1 fixture.
    let on = ReferenceStep::new(5e-6, 12.0, true)
        .unwrap()
        .advance(INITIAL)
        .unwrap();
    close(
        on,
        Point {
            i: 1.5998864238734483,
            v: 12.006813234299954,
        },
    );
    let off = ReferenceStep::new(5e-6, 6.0, false)
        .unwrap()
        .advance(on)
        .unwrap();
    close(
        off,
        Point {
            i: 0.9998870223114337,
            v: 11.990_900_107_217_28,
        },
    );
    let reverse = ReferenceStep::new(5e-6, 12.0, false)
        .unwrap()
        .advance(Point { i: 0.0, v: 12.0 })
        .unwrap();
    assert!(reverse.i < 0.0 && reverse.v < 12.0);
    let tiny = ReferenceStep::new(1e-12, 12.0, true)
        .unwrap()
        .advance(Point { i: 0.0, v: 0.0 })
        .unwrap();
    assert!((tiny.i - 2.4e-7).abs() < 1e-21);
    assert!((tiny.v - 5.454545453856749e-16).abs() < 1e-23);
}

#[test]
fn invalid_segments_and_overflow() {
    for bad in [0.0, -1.0, f64::INFINITY, f64::NAN] {
        assert!(ReferenceStep::new(bad, 12.0, true).is_none());
        assert!(ReferenceStep::new(1e-6, bad, false).is_none());
    }
    assert!(ReferenceStep::new(1e-6, 0.1, false).is_none());
    assert!(ReferenceStep::new(f64::MAX, 12.0, true).is_none());
    let step = ReferenceStep::new(5e-6, 12.0, true).unwrap();
    for (i, v) in [
        (f64::NAN, 12.0),
        (1.0, f64::INFINITY),
        (f64::MAX, -f64::MAX),
    ] {
        assert!(step.advance(Point { i, v }).is_none());
    }
}
