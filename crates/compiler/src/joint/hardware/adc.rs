//! 采样与转换所持有的值彼此独立。一次旧转换完成可以同刻接受新窗口。
use super::*;

impl Hardware {
    pub(in crate::joint) fn left(
        &self,
        t: f64,
        plant: &Transient,
        stop: Option<&ddea_kernel::AdvanceStop>,
        values: &mut Storage,
    ) -> Result<()> {
        let c = &self.config;
        if same(t, self.next())
            && (c.window == 0
                || self
                    .conversion
                    .as_ref()
                    .is_some_and(|p| self.tick - p.source == c.window))
        {
            values.insert(c.sensor.id.clone(), c.sensor.instant(self.ps, plant, stop)?);
        }
        Ok(())
    }

    fn latch(
        &self,
        sample: &mut Capture,
        plant: &Transient,
        reading: [f64; 3],
        events: &mut Vec<Value>,
    ) -> Result<()> {
        let [left, right, raw] = reading;
        sample.raw = raw;
        for input in &self.config.stimuli {
            sample
                .inputs
                .insert(input.id.clone(), input.instant(self.ps, plant, None)?);
        }
        events.push(self.log(
            "adc.latch",
            left,
            right,
            json!({"sourceTick":sample.source,"sample":raw}),
        ));
        Ok(())
    }

    pub(super) fn convert(
        &mut self,
        pwm: PwmFrame,
        plant: &Transient,
        left: &Storage,
        values: &mut Storage,
        events: &mut Vec<Value>,
    ) -> Result<Option<Capture>> {
        let c = &self.config;
        let lhs = left.get(&c.sensor.id).copied();
        let rhs = if lhs.is_some() {
            c.sensor.instant(self.ps, plant, None)?
        } else {
            0.
        };
        let a = self
            .adc
            .step(self.tick, pwm.count == 0, lhs.unwrap_or(0.), rhs)
            .map_err(|_| anyhow::anyhow!("驱动 {} 的 ADC 采样时序或数值无效。", c.id))?;
        ensure!(
            !a.latched || lhs.is_some(),
            "驱动 {} 的 ADC 缺少左极限。",
            c.id
        );
        let reading = [lhs.unwrap_or(0.), rhs, a.sample];
        let mut ready = None;
        let mut publish = |mut sample: Capture, events: &mut Vec<Value>| {
            let old = values[&c.sensor.id];
            sample.ready = self.tick;
            sample.inputs.insert(c.sensor.id.clone(), a.value);
            values.extend(sample.inputs.clone());
            events.push(self.log("adc.ready",old,a.value,json!({"sourceTick":sample.source,"sample":sample.raw,"code":a.code,"saturated":a.saturated})));
            sample
        };
        let mut conversion = self.conversion.clone();
        if let Some(mut pending) = conversion.take() {
            if a.latched && self.tick - pending.source == c.window {
                self.latch(&mut pending, plant, reading, events)?;
            }
            if a.ready {
                ready = Some(publish(pending, events));
            } else {
                conversion = Some(pending);
            }
        }
        if a.accepted {
            events.push(self.log("adc.trigger", 0, 1, json!({})));
            // 截止点是本次触发后首次有效装载，后续变频不追改已经发出的请求。
            let span = if c.load == PwmLoad::Zero {
                pwm.period
            } else {
                pwm.period / 2
            };
            let mut pending = Capture {
                source: self.tick,
                deadline: self.tick.checked_add(span).context("装载截止时刻溢出。")?,
                raw: 0.,
                inputs: Storage::new(),
                ready: 0,
            };
            if c.window == 0 {
                self.latch(&mut pending, plant, reading, events)?;
            }
            if a.ready && ready.is_none() {
                ready = Some(publish(pending, events));
            } else {
                conversion = Some(pending);
            }
        } else if a.dropped {
            events.push(self.log("adc.drop", 1, 1, json!({})));
        }
        self.conversion = conversion;
        Ok(ready)
    }
}
