//! 逐拍交叉检查 ADC 量化、忙策略、算法事件及影子寄存器的因果关系。
use super::*;

impl Hardware {
    fn finish_conversion(&mut self, p: &mut Packet<'_>) -> Result<Option<Sample>> {
        let Some(sample) = &mut self.adc else {
            return Ok(None);
        };
        let c = &self.cfg;
        let cfg = &c.driver["adc"];
        if sample.latch == p.index {
            let e = p.read("adc.latch")?;
            let side = cfg["side"].as_str().ok_or_else(bad)?;
            sample.analog = number(e, side)?;
            check(
                e["sourceTick"] == sample.source
                    && number(e, "sample")? == sample.analog
                    && e["left"].is_number()
                    && e["right"].is_number(),
            )?;
            for (id, table) in &c.sources {
                sample.inputs.insert(
                    id.clone(),
                    table[table.partition_point(|&(t, _)| t <= p.tick) - 1].1,
                );
            }
        }
        if sample.ready != p.index {
            return Ok(None);
        }
        let e = p.read("adc.ready")?;
        let mut sample = self.adc.take().ok_or_else(bad)?;
        let (lo, hi) = (number(cfg, "lower")?, number(cfg, "upper")?);
        let max = ((1u64 << integer(cfg, "bits")?) - 1) as f64;
        let clamped = sample.analog.clamp(lo, hi);
        let fraction = (clamped - lo) / (hi - lo) * max;
        let code = if cfg["rounding"] == "floor" {
            fraction.floor()
        } else {
            fraction.round()
        };
        let ratio = code / max;
        let value = if lo <= 0. && hi >= 0. {
            ratio * hi + (1. - ratio) * lo
        } else if ratio == 1. {
            hi
        } else {
            (lo + ratio * (hi - lo)).min(hi)
        };
        check(
            e["code"] == code as u64
                && e["saturated"] == (clamped != sample.analog)
                && number(e, "left")? == self.visible[&c.adc]
                && number(e, "right")? == value
                && number(e, "sample")? == sample.analog
                && e["sourceTick"] == sample.source,
        )?;
        sample.inputs.insert(c.adc.clone(), value);
        self.visible.clone_from(&sample.inputs);
        Ok(Some(sample))
    }

    pub(super) fn convert(&mut self, p: &mut Packet<'_>) -> Result<Option<Sample>> {
        let mut ready = self.finish_conversion(p)?;
        if self.phase == 0 {
            if self.adc.is_some() {
                let e = p.read("adc.drop")?;
                check(e["left"] == 1 && e["right"] == 1)?;
            } else {
                let e = p.read("adc.trigger")?;
                check(e["left"] == 0 && e["right"] == 1)?;
                let d = &self.cfg.driver;
                let latch = p.index + integer(&d["adc"], "windowTicks")?;
                let span = if d["loadPoint"] == "zero" {
                    self.active.period
                } else {
                    self.active.period / 2
                };
                self.adc = Some(Sample {
                    source: p.index,
                    deadline: p.index + span,
                    latch,
                    ready: latch + integer(&d["adc"], "conversionTicks")?,
                    analog: 0.,
                    inputs: BTreeMap::new(),
                });
                if let Some(s) = self.finish_conversion(p)? {
                    check(ready.is_none())?;
                    ready = Some(s);
                }
            }
        }
        Ok(ready)
    }

    fn publish(&mut self, p: &mut Packet<'_>) -> Result<()> {
        let Some(w) = self.next.take() else {
            return Err(bad());
        };
        let e = p.read("isr.write")?;
        let cmp = compare(self.shadow.period, self.cfg.center, w.duty)?;
        check(
            w.tick == p.index
                && number(e, "left")? == self.duty
                && number(e, "right")? == w.duty
                && e["sourceTick"] == w.source
                && number(e, "enable")? == w.enable
                && e["shadow"] == cmp
                && e["shadowPeriod"] == self.shadow.period,
        )?;
        self.duty = w.duty;
        self.shadow.compare = cmp;
        self.shadow.enable = w.enable;
        Ok(())
    }

    fn start(&mut self, p: &mut Packet<'_>, s: Sample) -> Result<()> {
        let c = &self.cfg;
        let dt = self.last.map_or(c.nominal, |t| p.index - t);
        let finish = p.index + integer(&c.driver["isr"], "writeDelayTicks")?;
        let e = p.read("isr.start")?;
        check(
            e["left"] == 0
                && e["right"] == 1
                && e["sourceTick"] == s.source
                && e["readyTick"] == s.ready
                && e["dtTicks"] == dt
                && e["writeTick"] == finish
                && e["deadlineTick"] == s.deadline
                && e["missedDeadline"] == (finish >= s.deadline),
        )?;
        let row = p.read("control.sample")?;
        let i = p.instance;
        let matches = |out: &Value, held: &[f64]| {
            out.as_object().is_some_and(|m| {
                m.len() == i.outputs.len()
                    && i.outputs
                        .iter()
                        .all(|(id, &j)| out[id].as_f64() == Some(held[j]))
            })
        };
        check(
            row["path"] == i.path
                && row["sourceTick"] == s.source
                && row["dtTicks"] == dt
                && matches(&row["left"], &p.held)
                && row["right"] == row["outputs"]
                && row["inputs"].as_object().is_some_and(|m| {
                    m.len() == i.inputs.len()
                        && i.sensors.iter().all(|(k, r)| {
                            s.inputs
                                .get(r)
                                .is_some_and(|x| row["inputs"][k].as_f64() == Some(*x))
                        })
                }),
        )?;
        for &e in p
            .rows
            .as_slice()
            .iter()
            .take(i.trace.tasks[0].outputs.len())
        {
            check(e["path"] == i.path)?;
            let (block, _) = e["source"]
                .as_str()
                .and_then(|v| v.rsplit_once('.'))
                .ok_or_else(bad)?;
            if let Some(links) = i.consumers.get(block) {
                for (port, src) in links {
                    check(e["inputs"][port] == row["inputs"][src])?;
                }
            }
        }
        i.trace
            .observe_task(p.tick, 0, self.sequence, &mut p.rows, &mut p.held, 11)?;
        check(matches(&row["right"], &p.held))?;
        let command = |id: &str| -> Result<f64> {
            number(&row["outputs"], i.aliases.get(id).ok_or_else(bad)?)
        };
        let enable = c.enable.as_deref().map(command).transpose()?.unwrap_or(1.);
        self.next = Some(PendingWrite {
            source: s.source,
            tick: finish,
            duty: command(&c.duty)?,
            enable,
        });
        self.last = Some(p.index);
        self.sequence += 1;
        Ok(())
    }

    pub(super) fn interrupt(
        &mut self,
        p: &mut Packet<'_>,
        mut request: Option<Sample>,
    ) -> Result<bool> {
        let mut wrote = self.next.is_some_and(|w| w.tick == p.index);
        if wrote {
            self.publish(p)?;
        }
        if self.next.is_none()
            && let Some(sample) = self.pending.take().or_else(|| request.take())
        {
            self.start(p, sample)?;
            if self.next.is_some_and(|w| w.tick == p.index) {
                self.publish(p)?;
                wrote = true;
            }
        }
        if let Some(sample) = request {
            let drop = self.cfg.driver["isr"]["busy"] == "drop";
            let kind = if drop {
                "isr.drop"
            } else if self.pending.is_none() {
                "isr.pending"
            } else {
                "isr.coalesce"
            };
            let e = p.read(kind)?;
            let old = if kind == "isr.pending" {
                0
            } else {
                self.busy_count
            };
            check(e["sourceTick"] == sample.source && e["left"] == old && e["right"] == old + 1)?;
            if kind != "isr.pending" {
                self.busy_count += 1;
            }
            if !drop {
                self.pending = Some(sample);
            }
        }
        Ok(wrote)
    }
}
