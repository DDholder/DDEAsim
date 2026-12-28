//! 独立按计数器、转换窗口和中断队列还原应有事件，不调用控制库或用户代码。
//! 每帧只复制寄存器和少量待发布值，验收整帧后才推进可用前缀。
use super::*;
use std::sync::Arc;
mod interrupt;

fn check(valid: bool) -> Result<()> {
    if !valid {
        return Err(bad());
    }
    Ok(())
}
fn integer(v: &Value, k: &str) -> Result<u64> {
    v[k].as_u64().ok_or_else(bad)
}
fn number(v: &Value, k: &str) -> Result<f64> {
    v[k].as_f64().ok_or_else(bad)
}

struct Config {
    driver: Value,
    base: u64,
    nominal: u64,
    center: bool,
    sources: BTreeMap<String, Vec<(u64, f64)>>,
    adc: String,
    duty: String,
    enable: Option<String>,
    writes: BTreeMap<u64, (u64, u64)>,
}

#[derive(Clone, Copy)]
struct Registers {
    compare: u64,
    period: u64,
    enable: f64,
}
#[derive(Clone)]
struct Sample {
    source: u64,
    deadline: u64,
    latch: u64,
    ready: u64,
    analog: f64,
    inputs: BTreeMap<String, f64>,
}
#[derive(Clone, Copy)]
struct PendingWrite {
    tick: u64,
    source: u64,
    duty: f64,
    enable: f64,
}

#[derive(Clone)]
pub(super) struct Hardware {
    cfg: Arc<Config>,
    active: Registers,
    shadow: Registers,
    phase: u64,
    version: u64,
    adc: Option<Sample>,
    visible: BTreeMap<String, f64>,
    pending: Option<Sample>,
    last: Option<u64>,
    next: Option<PendingWrite>,
    busy_count: u64,
    sequence: u64,
    duty: f64,
    high: bool,
    low: bool,
    trip: bool,
    fault: bool,
}

struct Packet<'a> {
    rows: std::vec::IntoIter<&'a Value>,
    instance: &'a Instance,
    held: Vec<f64>,
    index: u64,
    tick: u64,
    drive: &'a Value,
}
impl<'a> Packet<'a> {
    fn read(&mut self, source: &str) -> Result<&'a Value> {
        let e = self.rows.next().ok_or_else(bad)?;
        check(
            e["source"] == source
                && e["drive"] == *self.drive
                && e["hardwareTick"] == self.index
                && e["tick"] == self.tick
                && e["eventTime"].as_f64() == Some(seconds(self.tick)),
        )?;
        Ok(e)
    }
}
fn compare(period: u64, center: bool, duty: f64) -> Result<u64> {
    let scale = if center { period / 2 } else { period };
    let n = (duty * scale as f64).round() as u64;
    check((0.0..=1.).contains(&duty) && (center || n < period))?;
    Ok(n)
}

impl Hardware {
    pub(super) fn id(&self) -> &Value {
        &self.cfg.driver["id"]
    }
    pub(super) fn new(d: &Value, period: u64, exp: &Value, i: &Instance) -> Result<Self> {
        let base = ticks(&d["tickSeconds"], "/experiment/coupling", false)?;
        let nominal = period / base;
        let center = d["alignment"] == "center";
        let duty = number(d, "initialDuty")?;
        let active = Registers {
            period: nominal,
            compare: compare(nominal, center, duty)?,
            enable: 1.,
        };
        let mut sources = BTreeMap::new();
        let mut visible = BTreeMap::new();
        for id in i.sensors.values() {
            visible.insert(id.clone(), 0.);
            if d["adc"]["portId"] == *id {
                continue;
            }
            let m = exp["coupling"]["measurements"]
                .as_array()
                .ok_or_else(bad)?
                .iter()
                .find(|v| v["portId"] == *id && v["kind"] == "stimulus")
                .ok_or_else(bad)?;
            let mut changes = vec![(0, number(m, "initial")?)];
            for v in m["changes"].as_array().into_iter().flatten() {
                changes.push((
                    ticks(&v["time"], "/experiment/coupling", false)?,
                    number(v, "value")?,
                ));
            }
            sources.insert(id.clone(), changes);
        }
        let mut writes = BTreeMap::new();
        for w in d["periodWrites"].as_array().into_iter().flatten() {
            writes.insert(
                integer(w, "tick")?,
                (integer(w, "periodTicks")?, integer(w, "compareTicks")?),
            );
        }
        let cfg = Arc::new(Config {
            driver: d.clone(),
            base,
            nominal,
            center,
            sources,
            writes,
            adc: d["adc"]["portId"].as_str().ok_or_else(bad)?.into(),
            duty: d["dutyPort"].as_str().ok_or_else(bad)?.into(),
            enable: d["enablePort"].as_str().map(str::to_owned),
        });
        Ok(Self {
            cfg,
            active,
            shadow: active,
            phase: 0,
            version: 0,
            adc: None,
            visible,
            pending: None,
            last: None,
            next: None,
            busy_count: 0,
            sequence: 0,
            duty,
            high: false,
            low: false,
            trip: false,
            fault: false,
        })
    }

    pub(super) fn observe(
        &mut self,
        i: &Instance,
        frame: &Value,
        start: u64,
        end: u64,
    ) -> Result<Vec<f64>> {
        let c = self.cfg.clone();
        let id = &c.driver["id"];
        let events = frame["events"].as_array().ok_or_else(bad)?;
        let rows = events
            .iter()
            .filter(|e| e["drive"] == *id || e["path"] == i.path)
            .collect::<Vec<_>>()
            .into_iter();
        let mut p = Packet {
            rows,
            instance: i,
            held: i.trace.held.clone(),
            index: 0,
            tick: 0,
            drive: id,
        };
        for t in start.div_ceil(c.base)..=end / c.base {
            p.index = t;
            p.tick = t * c.base;
            self.counter(&mut p)?;
            let request = self.convert(&mut p)?;
            let wrote = self.interrupt(&mut p, request)?;
            if let Some(&(period, compare)) = c.writes.get(&t) {
                let e = p.read("pwm.write")?;
                check(
                    !wrote
                        && e["left"] == self.shadow.compare
                        && e["right"] == compare
                        && e["shadowPeriod"] == period,
                )?;
                self.shadow.period = period;
                self.shadow.compare = compare;
            }
            self.phase = (self.phase + 1) % self.active.period;
        }
        check(p.rows.next().is_none())?;
        let matches = |name: &str, value: f64| {
            frame["values"][format!("Y{}", json!([name]))].as_f64() == Some(value)
        };
        check(
            self.visible.iter().all(|(k, &x)| matches(k, x))
                && matches(&c.duty, self.duty)
                && c.enable
                    .as_ref()
                    .is_none_or(|id| matches(id, self.shadow.enable)),
        )?;
        self.gates(frame, events)?;
        Ok(p.held)
    }

    fn counter(&mut self, p: &mut Packet<'_>) -> Result<()> {
        let d = &self.cfg.driver;
        let peak = self.cfg.center && self.phase == self.active.period / 2;
        if (self.phase == 0 && d["loadPoint"] != "peak") || (peak && d["loadPoint"] != "zero") {
            let e = p.read("pwm.load")?;
            if self.active.period != self.shadow.period {
                self.version += 1;
                if peak {
                    self.phase = self.shadow.period / 2;
                }
            }
            check(
                e["left"] == self.active.compare
                    && e["right"] == self.shadow.compare
                    && e["period"] == self.shadow.period
                    && e["version"] == self.version
                    && number(e, "enable")? == self.shadow.enable
                    && e.get("lowDrive") == d.get("lowDrive"),
            )?;
            self.active = self.shadow;
        }
        let down = self.cfg.center && self.phase >= self.active.period / 2;
        let count = if down {
            self.active.period - self.phase
        } else {
            self.phase
        };
        if count == self.active.compare {
            let e = p.read("pwm.compare")?;
            check(e["left"] == count && e["right"] == count && e["down"] == down)?;
        }
        Ok(())
    }

    fn gates(&mut self, frame: &Value, events: &[Value]) -> Result<()> {
        let id = self.id().as_str().ok_or_else(bad)?.to_owned();
        let low = self.cfg.driver["lowDrive"].as_str();
        let gate = format!("gate.{id}");
        let other = low.map(|name| format!("gate.{name}"));
        let fault = format!("fault.{id}");
        let trip = format!("protection.{id}");
        let protection = &self.cfg.driver["protection"];
        let mut time = None;
        for e in events {
            let s = &e["source"];
            let t = number(e, "eventTime")?;
            if time != Some(t) {
                check(
                    !(self.high && self.low)
                        && (!(self.trip || self.fault) || !(self.high || self.low)),
                )?;
                time = Some(t);
            }
            let state = if s == &gate {
                &mut self.high
            } else if other.as_ref().is_some_and(|v| s == v) {
                &mut self.low
            } else if s == &fault {
                &mut self.fault
            } else if s == &trip {
                let field = if self.trip { "release" } else { "threshold" };
                check(
                    e["kind"] == "protection"
                        && e["quantity"] == protection["kind"]
                        && e["threshold"].as_f64() == protection[field].as_f64()
                        && e["threshold"].is_number()
                        && e["value"].is_number()
                        && number(e, "timeTolerance")? >= 0.
                        && (!self.trip || protection["latched"] == false),
                )?;
                &mut self.trip
            } else {
                continue;
            };
            let right = number(e, "right")?;
            check(number(e, "left")? == u8::from(*state) as f64 && matches!(right, 0. | 1.))?;
            *state = right == 1.;
        }
        let value = |v: &str| frame["values"][format!("G{}", json!([v]))].as_f64();
        check(
            !(self.high && self.low)
                && (!(self.trip || self.fault) || !(self.high || self.low))
                && value(&id) == Some(u8::from(self.high) as f64)
                && low.is_none_or(|k| value(k) == Some(u8::from(self.low) as f64)),
        )?;
        Ok(())
    }
}
