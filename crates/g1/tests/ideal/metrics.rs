#[derive(Debug, Default)]
pub struct Metrics {
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub rms: f64,
}

#[derive(Default)]
pub struct Meter {
    first: f64,
    last: Option<(f64, f64)>,
    min: f64,
    max: f64,
    area: f64,
    energy: f64,
}

impl Meter {
    pub fn add(&mut self, t: f64, v: f64) -> Option<()> {
        if !t.is_finite() || !v.is_finite() {
            return None;
        }
        if let Some((time, u)) = self.last {
            let dt = t - time;
            if dt < 0.0 {
                return None;
            }
            self.area += dt * (u + v) / 2.0;
            self.energy += dt * (u * u + u * v + v * v) / 3.0;
            self.min = self.min.min(v);
            self.max = self.max.max(v);
        } else {
            self.first = t;
            self.min = v;
            self.max = v;
        }
        self.last = Some((t, v));
        Some(())
    }

    pub fn result(&self) -> Option<Metrics> {
        let dt = self.last?.0 - self.first;
        (dt > 0.0).then(|| Metrics {
            min: self.min,
            max: self.max,
            mean: self.area / dt,
            rms: (self.energy / dt).sqrt(),
        })
    }
}

// Independent Simpson replay in reverse order. Same-time jumps contribute
// extrema but neither area nor energy.
pub fn recompute(samples: &[(f64, f64)]) -> Option<Metrics> {
    let &(mut end, mut b) = samples.last()?;
    let duration = end - samples.first()?.0;
    if !end.is_finite() || !b.is_finite() || duration <= 0.0 {
        return None;
    }
    let (mut min, mut max, mut area, mut energy) = (b, b, 0.0, 0.0);
    for &(start, a) in samples.iter().rev().skip(1) {
        let dt = end - start;
        if dt < 0.0 || !start.is_finite() || !a.is_finite() {
            return None;
        }
        min = min.min(a);
        max = max.max(a);
        let mid = (a + b) / 2.0;
        area += dt * (a + 4.0 * mid + b) / 6.0;
        energy += dt * (a * a + 4.0 * mid * mid + b * b) / 6.0;
        (end, b) = (start, a);
    }
    Some(Metrics {
        min,
        max,
        mean: area / duration,
        rms: (energy / duration).sqrt(),
    })
}

#[test]
fn discontinuities_and_signed_ramps() {
    let check = |rows: &[(f64, f64)], min, max, mean: f64, rms: f64| {
        let mut meter = Meter::default();
        for &(t, v) in rows {
            meter.add(t, v).unwrap();
        }
        for m in [meter.result().unwrap(), recompute(rows).unwrap()] {
            assert_eq!((m.min, m.max), (min, max));
            assert!((m.mean - mean).abs() < 1e-12 && (m.rms - rms).abs() < 1e-12);
        }
    };
    check(&[(1., 0.), (2., 6.), (5., 6.)], 0., 6., 5.25, 30f64.sqrt());
    check(&[(0., -2.), (2., 2.)], -2., 2., 0., (4f64 / 3.).sqrt());
    check(
        &[(0., 2.), (1., 2.), (1., 10.), (1., -2.), (3., -2.)],
        -2.,
        10.,
        -2. / 3.,
        2.,
    );
}

#[test]
fn invalid_samples_do_not_advance_meter() {
    let mut meter = Meter::default();
    assert!(meter.result().is_none() && recompute(&[]).is_none());
    meter.add(1., 4.).unwrap();
    assert!(meter.result().is_none() && recompute(&[(1., 4.), (1., 5.)]).is_none());
    for (t, v) in [
        (0., 2.),
        (f64::NAN, 2.),
        (f64::INFINITY, 2.),
        (2., f64::NAN),
        (2., f64::NEG_INFINITY),
    ] {
        assert!(meter.add(t, v).is_none());
        assert!(recompute(&[(1., 4.), (t, v), (3., 4.)]).is_none());
    }
    meter.add(3., 4.).unwrap();
    assert_eq!(meter.result().unwrap().rms, 4.0);
}

#[test]
fn nonuniform_waveform_replay() {
    let mut meter = Meter::default();
    let mut rows = Vec::new();
    for i in 0..=2000 {
        let t = i as f64 * 1e-5;
        let v = 12.0 + 0.1 * (5000.0 * t).sin();
        rows.push((t, v));
        if i < 2000 {
            rows.push((t + 2e-6, v - 0.05));
        }
    }
    for &(t, v) in &rows {
        meter.add(t, v).unwrap();
    }
    let a = meter.result().unwrap();
    let b = recompute(&rows).unwrap();
    assert_eq!((a.min, a.max), (b.min, b.max));
    assert!((a.rms - b.rms).abs() <= 1e-4 * a.rms && (a.mean - b.mean).abs() < 1e-11);
}
