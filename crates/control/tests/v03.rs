use ddea_control::*;

fn hardware() -> AdcConfig {
    AdcConfig {
        window: 10,
        conversion: 20,
        upper: 25.5,
        bits: 8,
        ..Default::default()
    }
}
fn config() -> ChannelConfig {
    ChannelConfig {
        trigger_id: "buck/pi/ready".into(),
        tick_seconds: 1e-8,
        adc: hardware(),
        period: 1000,
        initial_compare: 500,
        dead_time: 2,
        write_delay: 80,
        ..Default::default()
    }
}

#[test]
fn v03_adc_latch_conversion_overlap_and_retry() -> Result<(), String> {
    let mut adc = Adc::new(hardware())?;
    for t in 0..=60 {
        let busy = matches!(t, 5 | 10 | 29);
        let left = match t {
            10 => 12.04,
            40 => 30.,
            _ => 3.,
        };
        let f = adc.step(t, busy || t == 0 || t == 30, left, 1.)?;
        assert_eq!(
            (f.accepted, f.dropped, f.busy),
            (t == 0 || t == 30, busy, t < 60)
        );
        assert_eq!(
            (f.latched, f.ready),
            (t == 10 || t == 40, t == 30 || t == 60)
        );
        assert_eq!(
            (f.code, f.saturated),
            (
                if t < 30 {
                    0
                } else if t < 60 {
                    120
                } else {
                    255
                },
                t == 60
            )
        );
        if f.latched {
            assert_eq!(f.sample, left);
        }
    }
    let mut adc = Adc::new(AdcConfig {
        window: 0,
        conversion: 1,
        bits: 4,
        upper: 15.,
        ..hardware()
    })?;
    assert!(adc.step(1, true, 1., 0.).is_err());
    assert!(adc.step(0, true, 4., 0.)?.latched);
    assert!(adc.step(1, true, f64::NAN, 0.).is_err());
    let retry = adc.step(1, true, 7., 0.)?;
    assert!(retry.ready && retry.latched && retry.code == 4 && retry.sample == 7.);
    assert_eq!(adc.step(2, false, 0., 0.)?.code, 7);
    let mut late = Adc::new(AdcConfig {
        window: Tick::MAX - 1,
        conversion: 1,
        ..hardware()
    })?;
    late.step(0, false, 0., 0.)?;
    assert!(late.step(1, true, 0., 0.).is_err());
    assert!(!late.step(1, false, 0., 0.)?.busy);
    for c in [
        AdcConfig {
            bits: 0,
            ..hardware()
        },
        AdcConfig {
            bits: 33,
            ..hardware()
        },
        AdcConfig {
            upper: f64::INFINITY,
            ..hardware()
        },
        AdcConfig {
            window: Tick::MAX,
            ..hardware()
        },
    ] {
        assert!(Adc::new(c).is_err());
    }
    Ok(())
}

#[test]
fn adc_quantization_and_side() -> Result<(), String> {
    let c = AdcConfig {
        lower: -2.,
        upper: 1.,
        bits: 2,
        ..Default::default()
    };
    let mut nearest = Adc::new(c)?;
    let mut floor = Adc::new(AdcConfig {
        rounding: AdcRounding::Floor,
        ..c
    })?;
    assert_eq!(nearest.step(0, true, -0.5, 0.)?.code, 2);
    assert_eq!(floor.step(0, true, -0.5, 0.)?.code, 1);
    assert!(nearest.step(1, true, -3., 0.)?.saturated);
    assert!(nearest.step(2, false, 0., 0.)?.saturated);
    let mut wide = Adc::new(AdcConfig {
        bits: 32,
        lower: 0.,
        ..c
    })?;
    assert_eq!(wide.step(0, true, 1., 0.)?.code, u32::MAX);
    assert_eq!(wide.step(1, true, 0.5, 0.)?.code, 0x8000_0000);
    let mut ideal = Adc::new(AdcConfig {
        ideal: true,
        side: AdcSide::Right,
        ..hardware()
    })?;
    let f = ideal.step(0, true, 0., -1.234)?;
    assert!(f.accepted && f.ready && f.latched && !f.busy && f.microstep == 1);
    assert_eq!(ideal.step(1, false, 0., 0.)?.value, -1.234);
    Ok(())
}

#[test]
fn v03_counter_and_pwm_load_boundaries() -> Result<(), String> {
    for alignment in [CounterAlignment::Center, CounterAlignment::Edge] {
        for (write, load) in [(99, 100), (100, 200), (101, 200)] {
            let mut counter = Counter::new(100, 20, 0, alignment)?;
            let mut pwm = Pwm::new(PwmConfig {
                period: 100,
                initial_compare: 20,
                alignment,
                ..Default::default()
            })?;
            for t in 0..=200 {
                let update = (t == write).then_some(40);
                let r = counter.step(t, update)?;
                let f = pwm.step(t, update, false, None, false)?;
                assert_eq!(
                    (r.count, r.down, r.load, r.compare, r.active, r.shadow),
                    (f.count, f.down, f.load, f.compare, f.active, f.shadow)
                );
                assert_eq!(r.sample, r.load);
                assert_eq!(f.active, if t < load { 20 } else { 40 });
                assert_eq!(f.shadow, if t < write { 20 } else { 40 });
                assert_ne!(f.high, f.low);
                if f.compare {
                    assert_eq!(f.high, f.down);
                }
            }
        }
    }
    let mut center = Counter::new(6, 1, 5, CounterAlignment::Center)?;
    for t in 0..12 {
        let f = center.step(t, (t == 3).then_some(3))?;
        assert_eq!(f.count, [0, 1, 2, 3, 2, 1][t as usize % 6]);
        assert_eq!(f.sample, t % 6 == 5);
        assert_eq!(f.compare, matches!(t, 1 | 5 | 9));
    }
    assert!(Counter::new(5, 1, 0, CounterAlignment::Center).is_err());
    assert!(Counter::new(4, 4, 0, CounterAlignment::Edge).is_err());
    Ok(())
}

#[test]
fn pwm_frequency_change_peak_and_dead_time_invalidation() -> Result<(), String> {
    let c = PwmConfig {
        period: 8,
        initial_compare: 2,
        alignment: CounterAlignment::Center,
        load_point: PwmLoad::Peak,
        ..Default::default()
    };
    let mut pwm = Pwm::new(c)?;
    for t in 0..=10 {
        let write = match t {
            3 => Some(1),
            4 => Some(3),
            _ => None,
        };
        let f = pwm.step(t, write, false, (t == 3).then_some(6), false)?;
        assert_eq!(f.count, [0, 1, 2, 3, 3, 2, 1, 0, 1, 2, 3][t as usize]);
        assert_eq!(f.load, t == 4 || t == 10);
        assert_eq!(f.high, matches!(t, 0 | 1 | 6 | 7 | 10));
    }
    let mut pwm = Pwm::new(PwmConfig {
        initial_compare: 3,
        dead_time: 3,
        load_point: PwmLoad::Zero,
        ..c
    })?;
    assert!(pwm.step(0, Some(5), false, Some(7), false).is_err());
    for t in 0..=20 {
        let f = pwm.step(
            t,
            (t == 7).then_some(5),
            false,
            (t == 7).then_some(12),
            false,
        )?;
        assert_eq!(
            (f.version, f.period),
            (u64::from(t >= 8), if t < 8 { 8 } else { 12 })
        );
        assert_eq!(f.high, matches!(t, 11 | 12 | 18..));
        assert!(!f.low);
    }
    Ok(())
}

#[test]
fn pwm_fault_priority_latch_and_no_overlap() -> Result<(), String> {
    let mut pwm = Pwm::new(PwmConfig {
        period: 10,
        initial_compare: 8,
        dead_time: 1,
        latch_fault: true,
        ..Default::default()
    })?;
    assert!(pwm.step(0, Some(3), true, None, true)?.blocked);
    assert!(pwm.step(1, None, false, None, false)?.blocked);
    let f = pwm.step(2, None, false, None, true)?;
    assert!(!f.blocked && !f.high && !f.low && f.shadow == 3);
    assert!(pwm.step(3, None, false, None, false)?.high);
    for dead in 0..=8 {
        let mut pwm = Pwm::new(PwmConfig {
            period: 8,
            initial_compare: 2,
            dead_time: dead,
            alignment: CounterAlignment::Center,
            load_point: PwmLoad::ZeroAndPeak,
            ..Default::default()
        })?;
        let (mut high, mut low) = (None, None);
        for t in 0..200 {
            let f = pwm.step(t, Some(t % 5), t % 17 == 0, None, false)?;
            assert_eq!(f.load, t % 4 == 0);
            assert!(!(f.high && f.low));
            if f.blocked {
                assert!(!f.high && !f.low);
            }
            if f.high {
                assert!(low.is_none_or(|v| t - v > dead));
                high = Some(t);
            }
            if f.low {
                assert!(high.is_none_or(|v| t - v > dead));
                low = Some(t);
            }
        }
    }
    Ok(())
}

#[test]
fn v03_channel_pi_pipeline_and_rejected_replay() -> Result<(), String> {
    for ideal in [false, true] {
        let mut pi = DiscretePi::new(
            PiConfig {
                kp: 0.01,
                ki: 10.,
                bias: 0.5,
                lower: 0.05,
                upper: 0.95,
            },
            0.,
        )?;
        let mut channel = ControlChannel::new(
            ChannelConfig {
                adc: AdcConfig {
                    ideal,
                    ..hardware()
                },
                ..config()
            },
            move |_, dt, x| {
                assert!((dt - 1e-5).abs() < 1e-16);
                Ok(pi.step(12., x, dt)?.duty)
            },
        )?;
        let (latch, ready, write) = if ideal { (0, 0, 0) } else { (10, 30, 110) };
        for tick in 0..=3000 {
            let phase = tick % 1000;
            let n = tick as usize / 1000;
            let calls = channel.calls();
            assert!(
                channel
                    .step(
                        tick,
                        ChannelInput {
                            fault: true,
                            ..Default::default()
                        },
                        TimeDecision::Rejected
                    )?
                    .is_none()
            );
            assert_eq!(calls, channel.calls());
            let left = if phase == latch {
                [11., 13., 12., 12.][n]
            } else {
                3.
            };
            let f = channel
                .step(
                    tick,
                    ChannelInput {
                        left,
                        right: 17.,
                        fault: tick == 2,
                        clear_fault: false,
                    },
                    TimeDecision::Accepted,
                )?
                .unwrap();
            assert_eq!(
                (
                    f.adc.latched,
                    f.adc.ready,
                    f.isr.started,
                    f.isr.write.is_some()
                ),
                (
                    phase == latch,
                    phase == ready,
                    phase == ready,
                    phase == write
                )
            );
            if let Some(duty) = f.isr.write {
                assert!((duty - [0.5101, 0.49, 0.5, 0.5][n]).abs() < 1e-14);
            }
            assert_eq!(f.pwm.active, [500, 510, 490, 500][n]);
            assert_eq!(
                f.pwm.shadow,
                if phase < write {
                    f.pwm.active
                } else {
                    [510, 490, 500, 500][n]
                }
            );
            if tick < 5 {
                assert!(!f.pwm.high && !f.pwm.low);
            }
            if tick == 5 {
                assert!(f.pwm.high);
            }
        }
        assert_eq!(channel.stats().started, if ideal { 4 } else { 3 });
    }
    Ok(())
}

#[test]
fn isr_drop_coalesce_deadline_and_terminal_errors() -> Result<(), String> {
    for busy in [BusyPolicy::Drop, BusyPolicy::Coalesce] {
        let c = ChannelConfig {
            period: 10,
            initial_compare: 5,
            write_delay: 25,
            busy,
            adc: AdcConfig {
                bits: 4,
                upper: 15.,
                ..Default::default()
            },
            ..config()
        };
        let mut ch = ControlChannel::new(c, |_, _, x| Ok(x / 10.))?;
        let mut trace = vec![];
        for t in 0..=50 {
            let f = ch
                .step(
                    t,
                    ChannelInput {
                        left: 1. + (t / 10) as f64,
                        ..Default::default()
                    },
                    TimeDecision::Accepted,
                )?
                .unwrap();
            if let Some(r) = f.isr.source {
                trace.push((t, r.event.tick, f.isr.dt));
            }
            assert_eq!(f.pwm.active, if t < 30 { 5 } else { 1 });
            if t == 50 {
                assert_eq!(f.pwm.shadow, if busy == BusyPolicy::Drop { 1 } else { 3 });
            }
        }
        assert_eq!(ch.stats().missed_deadlines, ch.calls());
        match busy {
            BusyPolicy::Drop => {
                assert_eq!(trace, [(0, 0, 10), (30, 30, 30)]);
                assert_eq!(ch.stats().dropped, 4);
            }
            BusyPolicy::Coalesce => {
                assert_eq!(trace, [(0, 0, 10), (25, 20, 25), (50, 40, 25)]);
                assert_eq!(ch.stats().coalesced, 2);
            }
        }
    }
    for bad in [f64::NAN, 1.2, -0.1, 1.0] {
        let mut ch = ControlChannel::new(
            ChannelConfig {
                adc: AdcConfig {
                    ideal: true,
                    ..hardware()
                },
                ..config()
            },
            move |_, _, _| Ok(bad),
        )?;
        assert!(
            ch.step(0, ChannelInput::default(), TimeDecision::Accepted)
                .is_err()
        );
        assert!(
            ch.step(0, ChannelInput::default(), TimeDecision::Accepted)
                .unwrap_err()
                .contains("stopped")
        );
        assert_eq!(ch.calls(), 1);
    }
    Ok(())
}

#[test]
fn isr_deadline_at_load_and_event_retry() -> Result<(), String> {
    for write in [99, 100, 101] {
        let mut isr = Isr::new(
            IsrConfig {
                tick_seconds: 1e-7,
                first_dt: 100,
                write_delay: write - 3,
                ..Default::default()
            },
            |t, dt, x| {
                assert!((t - 3e-7).abs() < 1e-18 && (dt - 1e-5).abs() < 1e-18);
                Ok(x + 1.)
            },
        )?;
        let request = |sequence| IsrRequest {
            event: Event {
                tick: 3,
                microstep: 0,
                priority: 1,
                id: "adc".into(),
                sequence,
            },
            sample: 7.,
            deadline: 100,
        };
        for t in 0..=101 {
            if t == 3 {
                assert!(isr.step(t, Some(request(1))).is_err());
            }
            let f = isr.step(t, (t == 3).then(|| request(0)))?;
            assert_eq!(f.write, (t == write).then_some(8.));
            if f.started {
                assert_eq!(
                    (f.scheduled_write, f.missed_deadline),
                    (write, write >= 100)
                );
            }
        }
    }
    Ok(())
}
