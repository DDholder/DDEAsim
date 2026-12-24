use crate::{Result, Tick};
use std::collections::BTreeMap;

pub(crate) fn consecutive(last: Option<Tick>, tick: Tick, source: &str) -> Result<()> {
    if tick.checked_sub(1) != last {
        return Err(format!("{source} requires consecutive ticks from zero"));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub struct PeriodicClock {
    period: Tick,
    phase: Tick,
}
impl PeriodicClock {
    pub fn new(period: Tick, phase: Tick) -> Result<Self> {
        if period == 0 {
            return Err("clock period must be positive".into());
        }
        Ok(Self { period, phase })
    }
    pub fn period(&self) -> Tick {
        self.period
    }
    pub fn at(&self, sequence: u64) -> Result<Tick> {
        self.period
            .checked_mul(sequence)
            .and_then(|t| t.checked_add(self.phase))
            .ok_or_else(|| "periodic tick overflow".into())
    }
}

/// Field order defines deterministic replay order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Event {
    pub tick: Tick,
    pub microstep: u32,
    pub priority: u32,
    pub id: String,
    pub sequence: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Rising,
    Falling,
    Both,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeHit {
    pub event: Event,
    pub direction: Edge,
}

pub struct EdgeTrigger {
    id: String,
    filter: Edge,
    level: bool,
    last: (Tick, u32),
    next: Option<u64>,
}
impl EdgeTrigger {
    pub fn new(id: impl Into<String>, filter: Edge, initial_level: bool) -> Result<Self> {
        let id = id.into();
        if id.is_empty() {
            return Err("empty edge trigger id".into());
        }
        Ok(Self {
            id,
            filter,
            level: initial_level,
            last: (0, 0),
            next: Some(0),
        })
    }
    pub fn sample(
        &mut self,
        tick: Tick,
        level: bool,
        microstep: u32,
        priority: u32,
    ) -> Result<Option<EdgeHit>> {
        if (tick, microstep) < self.last {
            return Err(format!("{}: edge sample time moved backwards", self.id));
        }
        let direction = if level { Edge::Rising } else { Edge::Falling };
        let hit = if level != self.level && (self.filter == Edge::Both || self.filter == direction)
        {
            let sequence = self.next.ok_or("edge sequence overflow")?;
            self.next = sequence.checked_add(1);
            Some(EdgeHit {
                event: Event {
                    tick,
                    microstep,
                    priority,
                    id: self.id.clone(),
                    sequence,
                },
                direction,
            })
        } else {
            None
        };
        self.last = (tick, microstep);
        self.level = level;
        Ok(hit)
    }
}

#[derive(Clone, Default)]
pub struct TriggerHistory {
    last: BTreeMap<String, (Tick, u32, u64)>,
}
impl TriggerHistory {
    pub fn accept(&mut self, event: &Event, first_dt: Tick) -> Result<Tick> {
        if event.id.is_empty() {
            return Err("empty trigger id".into());
        }
        let err = |why: &str| {
            format!(
                "{}: sequence {} at tick {}: {why}",
                event.id, event.sequence, event.tick
            )
        };
        let stamp = (event.tick, event.microstep, event.sequence);
        if let Some(previous) = self.last.get_mut(&event.id) {
            let (tick, microstep, sequence) = *previous;
            if event.sequence <= sequence {
                return Err(err("duplicate trigger"));
            }
            if event.sequence != sequence + 1 {
                return Err(err(&format!("missing sequence {}", sequence + 1)));
            }
            if (event.tick, event.microstep) < (tick, microstep) {
                return Err(err("trigger time moved backwards"));
            }
            *previous = stamp;
            Ok(event.tick - tick)
        } else {
            if event.sequence != 0 {
                return Err(err("missing sequence 0"));
            }
            self.last.insert(event.id.clone(), stamp);
            Ok(first_dt)
        }
    }
}
