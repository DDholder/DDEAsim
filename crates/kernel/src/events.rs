//! Locate natural events by reintegration. No prediction or trial is published.
use crate::{
    Bracket, Direction, RootOptions, State, StepOptions, Stepper, Trial,
    bracket::{checked, refine, search},
    clip_step, positive,
};
use anyhow::{Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

pub struct Indicator<'a> {
    pub id: String,
    pub value: Box<dyn Fn(&State) -> f64 + Send + Sync + 'a>,
    pub direction: Direction,
    pub value_tolerance: f64,
}
impl<'a> Indicator<'a> {
    pub fn new(id: &str, value: impl Fn(&State) -> f64 + Send + Sync + 'a) -> Self {
        Self {
            id: id.into(),
            value: Box::new(value),
            direction: Direction::Rising,
            value_tolerance: 1e-10,
        }
    }
    fn at(&self, state: &State) -> Result<f64> {
        checked((self.value)(state))
    }
}
#[derive(Debug)]
pub struct LocatedStep {
    pub trial: Trial,
    pub roots: Vec<String>,
    pub retries: usize,
}
fn survey(min_step: f64) -> StepOptions {
    StepOptions {
        rtol: 0.,
        voltage_atol: f64::MAX,
        current_atol: f64::MAX,
        min_step,
        max_retries: 0,
    }
}
// Relax only LTE, never residual checks. A shortened trial would evaluate the
// indicator at the wrong time. All indicators share the same probe cache.
struct Probes<'a, 'b> {
    stepper: &'a mut Stepper<'b>,
    start: &'a State,
    end: &'a State,
    cache: BTreeMap<u64, State>,
}
impl Probes<'_, '_> {
    fn at(&mut self, t: f64) -> Result<&State> {
        if t == self.end.time {
            return Ok(self.end);
        }
        if t == self.start.time
            || t - self.start.time < 5. * (self.start.time.next_up() - self.start.time)
        {
            return Ok(self.start);
        }
        let entry = self.cache.entry(t.to_bits());
        Ok(match entry {
            std::collections::btree_map::Entry::Occupied(o) => o.into_mut(),
            std::collections::btree_map::Entry::Vacant(v) => {
                let h = clip_step(self.start.time, t - self.start.time, t)?;
                v.insert(
                    self.stepper
                        .trial(self.start, h, survey(h))?
                        .second_half
                        .end,
                )
            }
        })
    }
    fn candidate(
        &mut self,
        item: &Indicator<'_>,
        trial: &Trial,
        o: RootOptions,
    ) -> Result<Option<f64>> {
        let points = [
            self.start,
            &trial.first_half.stage,
            &trial.first_half.end,
            &trial.full.stage,
            &trial.second_half.stage,
            self.end,
        ];
        let mut values = [0.; 6];
        let mut scale = 1f64;
        for (i, s) in points.iter().enumerate() {
            values[i] = item.at(s)?;
            scale = scale.max(values[i].abs());
        }
        let tol = item.value_tolerance;
        let roundoff = tol.min(64. * f64::EPSILON * scale);
        let sign = item.direction.sign();
        let value = |probes: &mut Self, t: f64| -> Result<f64> {
            if t == probes.end.time && values[5].abs() <= roundoff {
                return Ok(0.);
            }
            item.at(probes.at(t)?)
        };
        let mut from = self.start.time;
        let end = self.end.time;
        // Disarm a consumed root until the pre-crossing noise band is left.
        if values[0].abs() < tol {
            let Some(release) = search(
                |t| Ok(sign * value(self, t)? + tol),
                from,
                end,
                Direction::Falling,
                o,
            )?
            else {
                return Ok(None);
            };
            from = release.hi;
        }
        for i in 1..points.len() {
            let to = points[i].time;
            if to <= from {
                continue;
            }
            let turning = i > 1 && (values[i] < values[i - 1]) != (values[i - 1] < values[i - 2]);
            let mut grid = o;
            if !turning && (values[i] < 0.) == (values[i - 1] < 0.) {
                grid.subdivisions = (o.subdivisions / (points.len() - 1)).max(2);
            }
            if let Some(mut b) = search(|t| value(self, t), from, to, item.direction, grid)? {
                if b.fhi != 0. && b.hi - b.lo > o.time_tolerance {
                    let left = self.at(b.lo)?.clone();
                    let right = self.at(b.hi)?.clone();
                    if left.time == b.lo && right.time == b.hi {
                        // Interpolated storage may be inconsistent with an ideal
                        // constraint. Fall back to the actual bracket in that case.
                        let mut failed = false;
                        let estimate = refine(
                            |t| {
                                let state = self
                                    .stepper
                                    .interpolate(&left, &right, t)
                                    .inspect_err(|_| failed = true)?;
                                item.at(&state)
                            },
                            b,
                            o,
                        );
                        if !failed {
                            let t = estimate?;
                            if t > b.lo && t < b.hi {
                                let f = value(self, t)?;
                                if f == 0. {
                                    return Ok(Some(t));
                                }
                                if (f < 0.) == (b.flo < 0.) {
                                    b.lo = t;
                                    b.flo = f;
                                } else {
                                    b.hi = t;
                                    b.fhi = f;
                                }
                            }
                        }
                    }
                }
                return crossing(|t| value(self, t), b, o, sign, tol).map(Some);
            }
            from = to;
        }
        Ok(None)
    }
}
fn crossing(
    mut value: impl FnMut(f64) -> Result<f64>,
    b: Bracket,
    o: RootOptions,
    sign: f64,
    tol: f64,
) -> Result<f64> {
    let t = refine(&mut value, b, o)?;
    if t >= b.hi || sign * value(t)? >= 0. {
        return Ok(t);
    }
    // Prefer the first representable point on the far side. A tiny current
    // residual on the near side can be magnified by a nS off conductance.
    let (mut lo, mut hi) = (t, b.hi);
    for i in 0..o.max_iterations {
        let x = if i == 0 {
            lo.next_up()
        } else {
            lo.midpoint(hi)
        };
        if !(lo < x && x < hi) {
            break;
        }
        if sign * value(x)? >= 0. {
            hi = x;
        } else {
            lo = x;
        }
    }
    Ok(if hi - t <= o.time_tolerance && value(hi)?.abs() <= tol {
        hi
    } else {
        t
    })
}

pub fn locate_step(
    stepper: &mut Stepper<'_>,
    start: &State,
    max_step: f64,
    indicators: &[Indicator<'_>],
    mut steps: StepOptions,
    opts: RootOptions,
) -> Result<LocatedStep> {
    opts.validate()?;
    steps.validate()?;
    let mut ids = BTreeSet::new();
    for item in indicators {
        ensure!(
            !item.id.is_empty() && ids.insert(&item.id) && positive(item.value_tolerance),
            "events: invalid or duplicate indicator {}",
            item.id
        );
    }
    if indicators.is_empty() {
        let trial = stepper.trial(start, max_step, steps)?;
        return Ok(LocatedStep {
            retries: trial.retries,
            trial,
            roots: vec![],
        });
    }
    let mut trial = stepper.trial(start, max_step, survey(steps.min_step))?;
    let mut retries = 0;
    let mut accepted = false;
    let mut roots = vec![];
    loop {
        let end = &trial.second_half.end;
        let mut probes = Probes {
            stepper,
            start,
            end,
            cache: BTreeMap::new(),
        };
        let mut times = vec![];
        let mut earliest = end.time;
        for item in indicators {
            if let Some(t) = probes.candidate(item, &trial, opts)? {
                earliest = earliest.min(t);
                times.push((t, item));
            }
        }
        if times.is_empty() && accepted {
            break;
        }
        let h = if earliest == end.time {
            trial.step
        } else {
            clip_step(start.time, earliest - start.time, earliest)?
        };
        trial = stepper.trial(start, h, steps)?;
        accepted = true;
        retries += trial.retries;
        steps.max_retries -= trial.retries;
        if trial.retries > 0 {
            continue;
        }
        let mut valid = true;
        for (time, item) in times {
            if time - earliest > opts.time_tolerance {
                continue;
            }
            if item.at(&trial.second_half.end)?.abs() <= item.value_tolerance {
                roots.push(item.id.clone());
            } else if time == earliest {
                valid = false;
            }
        }
        if valid {
            roots.sort();
            break;
        }
        ensure!(steps.max_retries != 0, "events: root residual retry limit");
        roots.clear();
        steps.max_retries -= 1;
        retries += 1;
        trial = stepper.trial(start, trial.step / 2., steps)?;
        retries += trial.retries;
        steps.max_retries -= trial.retries;
    }
    Ok(LocatedStep {
        trial,
        roots,
        retries,
    })
}
