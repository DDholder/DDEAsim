use crate::{
    AdcConfig, Callback, ChannelConfig, ChannelInput, ControlChannel, DiscretePi, PiConfig, Result,
    Tick, TimeDecision,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ControlOutput {
    pub high: bool,
    pub low: bool,
    /// Last published command, not the quantized active compare.
    pub duty: f64,
    pub active: Tick,
    pub shadow: Tick,
    pub latched: bool,
    pub ready: bool,
    pub written: bool,
}

fn make_pi(native: bool) -> Result<Callback<'static>> {
    if native {
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        {
            let mut firmware = crate::firmware::Firmware::load()?;
            return Ok(Box::new(move |t, dt, v| firmware.step(t, dt, v)));
        }
        #[cfg(not(all(windows, target_arch = "x86_64", target_env = "msvc")))]
        return Err("Native G1 firmware requires Windows x64 MSVC".into());
    }
    pi_callback(PiConfig {
        kp: 0.01,
        ki: 10.,
        bias: 0.5,
        lower: 0.05,
        upper: 0.95,
    })
}

fn pi_callback(config: PiConfig) -> Result<Callback<'static>> {
    let mut pi = DiscretePi::new(config, 0.)?;
    Ok(Box::new(move |_, dt, v| Ok(pi.step(12., v, dt)?.duty)))
}

pub struct Controller {
    channel: ControlChannel<'static>,
    inject_rejected: bool,
    duty: f64,
}
impl Controller {
    pub fn new(
        hardware: bool,
        native_firmware: bool,
        inject_rejected: bool,
        dead_ticks: Tick,
    ) -> Result<Self> {
        Self::with_period(hardware, native_firmware, inject_rejected, dead_ticks, 100)
    }

    pub fn with_period(
        hardware: bool,
        native_firmware: bool,
        inject_rejected: bool,
        dead_ticks: Tick,
        period: Tick,
    ) -> Result<Self> {
        Self::channel(
            hardware,
            inject_rejected,
            dead_ticks,
            period,
            make_pi(native_firmware)?,
        )
    }

    /// Ideal G1 channel with a per-run PI. A project cannot select firmware.
    pub fn with_pi(config: PiConfig, inject_rejected: bool) -> Result<Self> {
        Self::with_pi_period(config, inject_rejected, 100)
    }

    pub fn with_pi_period(config: PiConfig, inject_rejected: bool, period: Tick) -> Result<Self> {
        Self::channel(false, inject_rejected, 0, period, pi_callback(config)?)
    }

    /// 同步采样的 PI 通道使用实例自己的给定值与积分初态。
    pub fn with_sampled_pi(
        config: PiConfig,
        target: f64,
        initial: f64,
        inject_rejected: bool,
        period: Tick,
    ) -> Result<Self> {
        let mut pi = DiscretePi::new(config, initial)?;
        Self::channel(
            false,
            inject_rejected,
            0,
            period,
            Box::new(move |_, dt, v| Ok(pi.step(target, v, dt)?.duty)),
        )
    }

    fn channel(
        hardware: bool,
        inject_rejected: bool,
        dead_ticks: Tick,
        period: Tick,
        callback: Callback<'static>,
    ) -> Result<Self> {
        let config = ChannelConfig {
            trigger_id: "buck/pi/ready".into(),
            tick_seconds: 1e-7,
            adc: AdcConfig {
                ideal: !hardware,
                window: 1,
                conversion: 2,
                lower: 0.,
                upper: 24.,
                bits: 12,
                ..Default::default()
            },
            period,
            initial_compare: period.div_ceil(2),
            dead_time: dead_ticks,
            write_delay: 8,
            ..Default::default()
        };
        let channel = ControlChannel::new(config, callback)?;
        Ok(Self {
            channel,
            inject_rejected,
            duty: 0.5,
        })
    }
    /// Consecutive accepted ticks from zero; gates apply to [tick, tick + 1).
    pub fn step(&mut self, tick: Tick, vout: f64, fault: bool) -> Result<ControlOutput> {
        if self.inject_rejected {
            let calls = self.calls();
            let trial = ChannelInput {
                fault: true,
                ..Default::default()
            };
            if self
                .channel
                .step(tick, trial, TimeDecision::Rejected)?
                .is_some()
                || self.calls() != calls
            {
                return Err("Rejected G1 tick advanced control".into());
            }
        }
        let input = ChannelInput {
            left: vout,
            right: vout,
            fault,
            clear_fault: false,
        };
        let frame = self
            .channel
            .step(tick, input, TimeDecision::Accepted)?
            .unwrap();
        if let Some(command) = frame.isr.write {
            self.duty = command;
        }
        Ok(ControlOutput {
            high: frame.pwm.high,
            low: frame.pwm.low,
            duty: self.duty,
            active: frame.pwm.active,
            shadow: frame.pwm.shadow,
            latched: frame.adc.latched,
            ready: frame.adc.ready,
            written: frame.isr.write.is_some(),
        })
    }
    pub fn calls(&self) -> u64 {
        self.channel.calls()
    }
}
