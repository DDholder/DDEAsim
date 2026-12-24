//! Directional bracketing and safeguarded Illinois root refinement.
use crate::positive;
use anyhow::{Result, bail, ensure};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Rising,
    Falling,
}
impl Direction {
    pub(crate) fn sign(self) -> f64 {
        if self == Self::Rising { 1. } else { -1. }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct RootOptions {
    pub time_tolerance: f64,
    pub subdivisions: usize,
    pub max_iterations: usize,
}
impl Default for RootOptions {
    fn default() -> Self {
        Self {
            time_tolerance: 1e-13,
            subdivisions: 16,
            max_iterations: 64,
        }
    }
}
impl RootOptions {
    pub(crate) fn validate(self) -> Result<()> {
        ensure!(
            positive(self.time_tolerance) && self.subdivisions != 0 && self.max_iterations != 0,
            "events: invalid root search options"
        );
        Ok(())
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Bracket {
    pub lo: f64,
    pub hi: f64,
    pub flo: f64,
    pub fhi: f64,
}
pub fn clip_step(time: f64, max_step: f64, boundary: f64) -> Result<f64> {
    ensure!(
        time.is_finite() && positive(max_step) && boundary >= time,
        "events: invalid step or past appointment"
    );
    if boundary == time {
        return Ok(0.);
    }
    let mut h = max_step.min(boundary - time);
    if time + h > boundary {
        h = h.next_down();
    }
    ensure!(
        (time + h).is_finite() && time + h > time,
        "events: step cannot advance time"
    );
    Ok(h)
}
pub(crate) fn checked(v: f64) -> Result<f64> {
    ensure!(v.is_finite(), "events: non-finite indicator");
    Ok(v)
}
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    if t == 1. {
        b
    } else if a <= 0. && b >= 0. {
        a * (1. - t) + b * t
    } else {
        (a + (b - a) * t).min(b)
    }
}
#[derive(Clone, Copy)]
struct Point {
    t: f64,
    f: f64,
}
// A fitted extremum is only a proposal. Sample the actual function around
// it to distinguish an interior pair of roots from a tangent contact.
fn extremum(
    mut a: Point,
    mut b: Point,
    mut c: Point,
    tol: f64,
    sample: &mut impl FnMut(f64) -> Result<Point>,
) -> Result<()> {
    if a.f == 0. || b.f == 0. || c.f == 0. || (a.f < 0.) != (b.f < 0.) || (b.f < 0.) != (c.f < 0.) {
        return Ok(());
    }
    let sign = b.f.signum();
    let (left, right) = (sign * (a.f - b.f), sign * (c.f - b.f));
    if left + right <= 32. * f64::EPSILON * b.f.abs() {
        return Ok(());
    }
    let offset = (left - right) / (2. * (left + right));
    if !offset.is_finite() || offset.abs() >= 1. {
        return Ok(());
    }
    let vertex = sample(lerp(a.t, c.t, (1. + offset) / 2.))?;
    if sign * vertex.f <= 0. {
        return Ok(());
    }
    if sign * vertex.f < sign * b.f {
        b = vertex;
    }
    if sign * b.f >= (sign * a.f).min(sign * c.f) {
        return Ok(());
    }
    while c.t - a.t > tol {
        let (l, r) = (a.t.midpoint(b.t), b.t.midpoint(c.t));
        if !(a.t < l && l < b.t && b.t < r && r < c.t) {
            break;
        }
        let (p, q) = (sample(l)?, sample(r)?);
        if sign * p.f <= 0. || sign * q.f <= 0. {
            break;
        }
        if sign * p.f < sign * b.f {
            c = b;
            b = p;
        } else if sign * q.f < sign * b.f {
            a = b;
            b = q;
        } else {
            a = p;
            c = q;
        }
    }
    Ok(())
}
pub fn first_bracket(
    mut probe: impl FnMut(f64) -> f64,
    start: f64,
    end: f64,
    direction: Direction,
    o: RootOptions,
) -> Result<Option<Bracket>> {
    search(|t| Ok(probe(t)), start, end, direction, o)
}
pub(crate) fn search(
    mut probe: impl FnMut(f64) -> Result<f64>,
    start: f64,
    end: f64,
    direction: Direction,
    o: RootOptions,
) -> Result<Option<Bracket>> {
    ensure!(
        start.is_finite()
            && end.is_finite()
            && start < end
            && positive(o.time_tolerance)
            && o.subdivisions > 0,
        "events: invalid bracket search"
    );
    let mut points: Vec<Point> = vec![];
    let mut sample = |t: f64| -> Result<Point> {
        match points.binary_search_by(|p| p.t.total_cmp(&t)) {
            Ok(i) => Ok(points[i]),
            Err(i) => {
                let p = Point {
                    t,
                    f: checked(probe(t)?)?,
                };
                points.insert(i, p);
                Ok(p)
            }
        }
    };
    let n = o.subdivisions.max(2);
    let mut a = sample(start)?;
    let mut b = a;
    for i in 1..=n {
        let c = sample(lerp(start, end, i as f64 / n as f64))?;
        if a.t < b.t && b.t < c.t {
            extremum(a, b, c, o.time_tolerance, &mut sample)?;
        }
        a = b;
        b = c;
    }
    let sign = direction.sign();
    for (i, pair) in points.windows(2).enumerate() {
        let (a, b) = (pair[0], pair[1]);
        if sign * a.f >= 0. || sign * b.f < 0. {
            continue;
        }
        if b.f == 0. {
            if let Some(after) = points.get(i + 2) {
                if sign * after.f <= 0. {
                    continue;
                }
            } else {
                // Compare one-sided slopes; never probe past an appointment.
                let near = lerp(a.t, end, 0.999);
                let mid = near.midpoint(end);
                if near < mid
                    && mid < end
                    && -sign * checked(probe(mid)?)? <= 0.375 * checked(probe(near)?)?.abs()
                {
                    return Ok(None);
                }
            }
        }
        return Ok(Some(Bracket {
            lo: a.t,
            hi: b.t,
            flo: a.f,
            fhi: b.f,
        }));
    }
    Ok(None)
}
fn secant(b: Bracket, l: f64, r: f64) -> f64 {
    let scale = l.abs().max(r.abs());
    let (l, r) = (l.abs() / scale, r.abs() / scale);
    lerp(b.lo, b.hi, l / (l + r))
}
pub fn refine_root(mut probe: impl FnMut(f64) -> f64, b: Bracket, o: RootOptions) -> Result<f64> {
    refine(|t| Ok(probe(t)), b, o)
}
pub(crate) fn refine(
    mut probe: impl FnMut(f64) -> Result<f64>,
    mut b: Bracket,
    o: RootOptions,
) -> Result<f64> {
    o.validate()?;
    ensure!(
        [b.lo, b.hi, b.flo, b.fhi].into_iter().all(f64::is_finite) && b.lo < b.hi,
        "events: invalid root bracket"
    );
    if b.flo == 0. {
        return Ok(b.lo);
    }
    if b.fhi == 0. {
        return Ok(b.hi);
    }
    ensure!((b.flo < 0.) != (b.fhi < 0.), "events: root not bracketed");
    // Track Illinois weights separately from the real endpoint values.
    let (mut l, mut r) = (b.flo, b.fhi);
    let (mut previous, mut bisect) = (0, false);
    for i in 0..=o.max_iterations {
        let width = b.hi - b.lo;
        let mut x = secant(b, l, r);
        if bisect || !(b.lo < x && x < b.hi) {
            x = b.lo.midpoint(b.hi);
        }
        if width <= o.time_tolerance || !(b.lo < x && x < b.hi) {
            let x = secant(b, b.flo, b.fhi);
            let (t, f) = if b.flo.abs() < b.fhi.abs() {
                (b.lo, b.flo)
            } else {
                (b.hi, b.fhi)
            };
            if b.lo < x && x < b.hi && checked(probe(x)?)?.abs() < f.abs() {
                return Ok(x);
            }
            return Ok(t);
        }
        if i == o.max_iterations {
            break;
        }
        let f = checked(probe(x)?)?;
        if f == 0. {
            return Ok(x);
        }
        let side = if (f < 0.) == (b.flo < 0.) { -1 } else { 1 };
        if side < 0 {
            b.lo = x;
            b.flo = f;
            l = f;
            r = if previous == side { r / 2. } else { b.fhi };
        } else {
            b.hi = x;
            b.fhi = f;
            r = f;
            l = if previous == side { l / 2. } else { b.flo };
        }
        bisect = previous == side && b.hi - b.lo > 0.75 * width;
        previous = side;
    }
    bail!("events: root iteration limit")
}
