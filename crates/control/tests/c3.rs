//! C3f: compare public interfaces, not copies of the module implementations.
use ddea_control::bode::{self, Timing};
use ddea_control::continuous::StateSpace;
use ddea_control::discrete::{Method, discretize};
use ddea_control::llc::{LlcConfig, LlcPfm};
use ddea_control::multirate::{RatePlan, Task, Transfer};
use ddea_control::tuning::DutyDesign;
use ddea_control::{AdcConfig, ChannelConfig, ChannelInput, PeriodicClock, TimeDecision};

#[test]
fn v07_from_transfer_through_frequency_and_time_domains() -> Result<(), String> {
    let plant = StateSpace::from_transfer(&[1.], &[0.001, 1.])?;
    let point = bode::continuous(&plant, &[1000.], Timing::default())?.points[0];
    assert!((point.gain_db + 3.0103).abs() < 0.01);
    assert!((point.phase_deg + 45.).abs() < 0.1);
    for ts in [1e-5, 2e-4] {
        let z = discretize(&plant, ts, Method::Zoh)?;
        let pole = (-ts / 0.001).exp();
        assert!((z.system.a[0][0] - pole).abs() < 1e-12);
        let mut run = z.block(&[0.])?;
        for k in 0..100 {
            assert!((run.step(1.)? - (1. - pole.powi(k))).abs() < 1e-11);
        }
    }
    Ok(())
}

fn design() -> DutyDesign {
    DutyDesign {
        kp: 0.01,
        ki: 10.,
        derivative: None,
        bias: 0.5,
        lower: 0.05,
        upper: 0.95,
    }
}

#[test]
fn v07_clamp_reset_and_independent_fixed_rate_runs() -> Result<(), String> {
    for method in [
        Method::Zoh,
        Method::Tustin {
            prewarp_rad_s: Some(1000.),
        },
    ] {
        let plan = design().compile(1e-5, method)?;
        let mut run = plan.start()?;
        let mut linear = plan.sampled().block(&[0.])?;
        for _ in 0..50 {
            let sample = run.step(120., 0.)?;
            assert!(sample.limited && sample.frozen);
            assert_eq!(sample.duty, 0.95);
        }
        assert_eq!(run.step(12., 12.)?.duty, 0.5);
        for v in [11., 11., 13., 13., 12.] {
            assert!(run.step(12., f64::NAN).is_err());
            assert_eq!(run.step(12., v)?.duty, 0.5 + linear.step(12. - v)?);
        }
        run.reset();
        assert_eq!(run.step(12., 11.)?, plan.start()?.step(12., 11.)?);
    }
    Ok(())
}

#[test]
fn v07_hardware_writes_once_and_loads_on_the_next_period() -> Result<(), String> {
    let mut pid = design();
    pid.derivative = Some((1e-6, 20_000.));
    let plan = pid.compile(
        1e-5,
        Method::Tustin {
            prewarp_rad_s: None,
        },
    )?;
    let mut config = ChannelConfig {
        trigger_id: "buck/ready".into(),
        tick_seconds: 1e-7,
        period: 100,
        initial_compare: 50,
        write_delay: 8,
        dead_time: 2,
        adc: AdcConfig {
            window: 1,
            conversion: 2,
            bits: 12,
            lower: 0.,
            upper: 24.,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut channel = plan.channel(config.clone(), 12.)?;
    config.period = 99;
    assert!(plan.channel(config, 12.).is_err());
    let mut direct = plan.start()?;
    let mut pending = None;
    let mut expected = 50;
    let mut writes = vec![];
    for tick in 0..400 {
        let v = if tick < 200 { 11. } else { 13. };
        let input = ChannelInput {
            left: v,
            right: v,
            ..Default::default()
        };
        assert!(channel.step(tick, input, TimeDecision::Rejected)?.is_none());
        let frame = channel.step(tick, input, TimeDecision::Accepted)?.unwrap();
        assert!(!(frame.pwm.high && frame.pwm.low));
        if frame.adc.ready {
            assert_eq!(tick % 100, 3);
            pending = Some(direct.step(12., frame.adc.value)?.duty);
        }
        if frame.pwm.load {
            assert_eq!(frame.pwm.active, expected);
        }
        if let Some(value) = frame.isr.write {
            assert_eq!(Some(value), pending.take());
            expected = (100. * value).round() as u64;
            assert_eq!(frame.pwm.shadow, expected);
            writes.push(tick);
        }
    }
    assert_eq!(channel.calls(), 4);
    assert_eq!(writes, [11, 111, 211, 311]);
    Ok(())
}

#[test]
fn v07_slow_reference_is_held_by_the_sampled_controller() -> Result<(), String> {
    let plan = design().compile(1e-5, Method::Zoh)?;
    let tasks = RatePlan::new(vec![
        Task {
            id: "outer".into(),
            clock: PeriodicClock::new(200, 0)?,
            microstep: 0,
            priority: 0,
            inputs: Default::default(),
            output: "reference".into(),
            initial: 12.,
            state: None,
        },
        Task {
            id: "inner".into(),
            clock: PeriodicClock::new(10, 0)?,
            microstep: 0,
            priority: 1,
            inputs: [("reference".into(), Transfer::Hold)].into(),
            output: "duty".into(),
            initial: 0.5,
            state: Some(plan.start()?),
        },
    ])?;
    let mut run = tasks.start();
    let mut expected = plan.start()?;
    let mut counts = (0, 0);
    while run.next_tick().is_some_and(|tick| tick < 1000) {
        let frames = run.step(|event, inputs, state| match state {
            Some(controller) => Ok(controller.step(inputs["reference"], 12.)?.duty),
            None => Ok(13. + event.sequence as f64),
        })?;
        for frame in frames {
            if frame.event.id == "outer" {
                counts.0 += 1;
            } else {
                // A same-tick update is not visible until the next inner sample.
                let published = frame.event.tick.div_ceil(200);
                assert_eq!(
                    frame.output,
                    expected.step(12. + published as f64, 12.)?.duty
                );
                counts.1 += 1;
            }
        }
    }
    assert_eq!(counts, (5, 100));
    Ok(())
}

#[test]
fn v08_multirate_table_drives_one_llc_modulator() -> Result<(), String> {
    // 2 MHz timer. Both tasks fire at tick 0; the fast task sees the old value.
    let task = |id: &str, period, inputs| -> Result<Task<()>, String> {
        Ok(Task {
            id: id.into(),
            clock: PeriodicClock::new(period, 0)?,
            microstep: 0,
            priority: 0,
            inputs,
            output: id.into(),
            initial: 100_000.,
            state: (),
        })
    };
    let plan = RatePlan::new(vec![
        task("hz", 400, Default::default())?,
        task("command", 20, [("hz".into(), Transfer::Hold)].into())?,
    ])?;
    let mut schedule = plan.start();
    let mut llc = LlcPfm::new(LlcConfig {
        timer_hz: 2e6,
        min_hz: 50_000.,
        max_hz: 200_000.,
        initial_hz: 100_000.,
        slew_hz_per_s: None,
        dead_time: 2,
        latch_fault: true,
    })?;
    let mut changes = vec![];
    let mut previous = 0;
    let mut probes = 0;
    for tick in 0..2000 {
        let mut command = None;
        if schedule.next_tick() == Some(tick) {
            let frames = schedule.step(|e, inputs, _| {
                Ok(if e.id == "hz" {
                    [125_000., 300_000., 40_000., 100_000., 125_000.][e.sequence as usize]
                } else {
                    inputs["hz"]
                })
            })?;
            command = frames
                .iter()
                .find(|f| f.event.id == "command")
                .map(|f| f.output);
        }
        let f = llc.step(tick, command, false, false)?;
        if previous != f.pwm.period {
            assert!(f.pwm.load);
            changes.push((tick, f.pwm.period));
            previous = f.pwm.period;
        }
        if let Some(p) = f.pre_turn_on {
            assert_eq!(p.tick - p.dead_time_start, 2);
            assert_eq!(p.version, f.pwm.version);
            probes += 1;
        }
    }
    assert_eq!(
        changes,
        [
            (0, 20),
            (40, 16),
            (424, 10),
            (824, 40),
            (1224, 20),
            (1624, 16)
        ]
    );
    assert!(probes > 100);
    Ok(())
}
