//! 中断只运行一次，调用获得的命令在实际写回时才发布到根端口和影子寄存器。
use super::*;
use crate::joint::instance::Interrupt;

impl Hardware {
    fn write(
        &mut self,
        command: Command,
        period: u64,
        values: &mut Storage,
        events: &mut Vec<Value>,
    ) -> Result<()> {
        let config = &self.config;
        let compare = count(command.duty, period, config.alignment)?;
        self.pwm
            .write_shadow(period, compare)
            .map_err(|_| anyhow::anyhow!("驱动 {} 的比较值超出周期。", config.id))?;
        let old = values
            .insert(config.duty.clone(), command.duty)
            .context("占空比端口缺少初值。")?;
        if let Some(port) = &config.enable {
            values.insert(port.clone(), command.enable);
        }
        self.shadow_enable = command.enable;
        events.push(self.log("isr.write",old,command.duty,json!({
            "sourceTick":command.source,"shadow":compare,"shadowPeriod":period,"enable":command.enable
        })));
        Ok(())
    }

    pub(super) fn interrupt(
        &mut self,
        pwm: PwmFrame,
        ready: Option<Capture>,
        values: &mut Storage,
        events: &mut Vec<Value>,
        control: &mut AcceptedControl<'_>,
    ) -> Result<()> {
        let c = self.config.clone();
        let request = ready.as_ref().map(|r| IsrRequest {
            event: Event {
                tick: self.tick,
                microstep: 0,
                priority: 0,
                id: c.id.clone(),
                sequence: self.sequence,
            },
            sample: r.inputs[&c.sensor.id],
            deadline: r.deadline,
        });
        self.sequence += u64::from(request.is_some());
        let first = self.pending.as_ref().or(ready.as_ref());
        let mut algorithm = Vec::new();
        let mut command = None;
        let stats = self.isr.stats();
        let f = self
            .isr
            .step_with(self.tick, request, |r, dt| {
                let sample = first
                    .filter(|s| s.ready == r.event.tick)
                    .ok_or("中断请求找不到对应的 ADC 转换。")?;
                let outputs = Arc::make_mut(&mut self.controller)
                    .evaluate(
                        self.ps,
                        &sample.inputs,
                        Some(Interrupt {
                            drive: &c.id,
                            tick: self.tick,
                            source: sample.source,
                            dt,
                            step: c.step,
                        }),
                        &mut algorithm,
                        control,
                    )
                    .map_err(|e| e.to_string())?;
                let duty = *outputs.get(&c.duty).ok_or("中断实例缺少占空比输出。")?;
                let enable = match &c.enable {
                    Some(port) => *outputs.get(port).ok_or("中断实例缺少使能输出。")?,
                    None => 1.,
                };
                command = Some(Command {
                    source: sample.source,
                    duty,
                    enable,
                });
                Ok(duty)
            })
            .map_err(|why| {
                let reason = if why.is_ascii() {
                    "触发身份、间隔或写回时刻无效。"
                } else {
                    &why
                };
                anyhow::anyhow!(
                    "驱动 {} 在第 {} 个硬件 tick 的中断执行失败。{reason}",
                    c.id,
                    self.tick
                )
            })?;
        let writes = c.writes.get(&self.tick);
        ensure!(
            writes.is_none() || f.write.is_none(),
            "驱动 {} 同刻存在中断和外部变频写入。",
            c.id
        );
        // 同刻完成旧写回又启动新中断，先发布旧结果，不能用新暂存值覆盖旧命令。
        let old = self.staged.is_some() && f.write.is_some();
        if old {
            let finished = self.staged.take().context("中断没有到期的命令。")?;
            self.write(finished, pwm.shadow_period, values, events)?;
        }
        let queued = self.pending.is_some();
        if let Some(command) = command {
            let request = f.source.as_ref().context("中断启动缺少触发源。")?;
            events.push(self.log(
                "isr.start",
                0,
                1,
                json!({"sourceTick":command.source,
                "readyTick":request.event.tick,"dtTicks":f.dt,"writeTick":f.scheduled_write,
                "deadlineTick":request.deadline,"missedDeadline":f.missed_deadline}),
            ));
            events.extend(algorithm);
            self.pending = None;
            if f.write.is_some() && !old {
                self.write(command, pwm.shadow_period, values, events)?;
            } else {
                self.staged = Some(command);
            }
        }
        if let Some(sample) = ready.filter(|_| !f.started || queued) {
            let after = self.isr.stats();
            let fields = json!({"sourceTick":sample.source});
            if after.dropped > stats.dropped {
                events.push(self.log("isr.drop", stats.dropped, after.dropped, fields));
            } else {
                if after.coalesced > stats.coalesced {
                    events.push(self.log("isr.coalesce", stats.coalesced, after.coalesced, fields));
                } else {
                    events.push(self.log("isr.pending", 0, 1, fields));
                }
                self.pending = Some(sample);
            }
        }
        if let Some(&(period, compare)) = writes {
            self.pwm
                .write_shadow(period, compare)
                .map_err(|_| anyhow::anyhow!("驱动 {} 变频后的比较值或周期不合法。", c.id))?;
            events.push(self.log(
                "pwm.write",
                pwm.shadow,
                compare,
                json!({"shadowPeriod":period}),
            ));
        }
        Ok(())
    }
}
