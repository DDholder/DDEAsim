use super::*;
use crate::LinearSolver;
use crate::pfc_plant::{LINE_PEAK, Segment};

fn off(cycle: u64) -> GateSegment {
    GateSegment {
        start_ns: cycle * PERIOD_NS,
        end_ns: (cycle + 1) * PERIOD_NS,
        ..Default::default()
    }
}

fn state(current_a: f64, bus_v: f64) -> State {
    State { current_a, bus_v }
}

fn balance(r: CycleResult) -> f64 {
    r.input_j - r.output_j - r.loss_j - r.stored_delta_j
}

#[test]
fn all_nine_bridge_modes_choose_rails_by_current() {
    // 行：高频臂关、下、上；列：工频臂关、下、上。分别列出正反向的 q。
    let expected = [
        [(1., -1.), (1., 0.), (0., -1.)],
        [(0., -1.), (0., 0.), (-1., -1.)],
        [(1., 0.), (1., 1.), (0., 0.)],
    ];
    for (fast, row) in expected.into_iter().enumerate() {
        for (line, (pos, neg)) in row.into_iter().enumerate() {
            let g = GateSegment {
                fast_high: fast == 2,
                fast_low: fast == 1,
                line_high: line == 2,
                line_low: line == 1,
                ..off(0)
            };
            assert_eq!(g.coupling(state(1., 400.), -200.), Some(pos));
            assert_eq!(g.coupling(state(-1., 400.), 200.), Some(neg));
            assert_eq!(g.coupling(state(0., 400.), 0.), (pos == neg).then_some(pos));
        }
    }
}

#[test]
fn dead_time_freewheels_but_synchronous_switch_allows_reversal() -> Result<()> {
    let plant = Plant::default();
    let mut drive = DrivenPlant::new(plant, state(0.04, 400.))?;
    let fast_off = GateSegment {
        line_low: true,
        ..off(0)
    };
    let mut synchronous = drive.clone();
    let active = GateSegment {
        fast_high: true,
        ..fast_off
    };
    // 40 mA 在约 100 ns 内熄灭。剩余死区与随后封波均不能从母线反抽电流。
    let free = drive.step(&[
        GateSegment {
            end_ns: 200,
            ..fast_off
        },
        GateSegment {
            start_ns: 200,
            ..off(0)
        },
    ])?;
    let reverse = synchronous.step(&[active])?;
    assert_eq!(
        (free.zero_crossings, free.roots, free.commutations),
        (1, 1, 2)
    );
    assert_eq!(free.end.current_a, 0.);
    assert!((free.mean_current_a - 0.0001).abs() < 1e-8);
    assert!(free.end.bus_v > 400. * (-1. / (SWITCH_HZ * C * plant.load_ohm)).exp());
    assert_eq!(reverse.zero_crossings, 1);
    assert!(reverse.end.current_a < -7. && reverse.input_j < 0.);
    assert!(balance(free).abs() < 1e-11 && balance(reverse).abs() < 1e-11);
    Ok(())
}

#[test]
fn blocked_bridge_discharges_and_restarts_even_inside_a_substep() -> Result<()> {
    let plant = Plant::default();
    let mut high = DrivenPlant::new(plant, state(0., 400.))?;
    let rc = high.step(&[off(0)])?;
    assert_eq!(
        (rc.input_j, rc.loss_j, rc.mean_current_a, rc.roots),
        (0., 0., 0., 0)
    );
    let exact = 400. * (-1. / (SWITCH_HZ * C * plant.load_ohm)).exp();
    assert!((rc.end.bus_v - exact).abs() < 2e-12);
    assert!((rc.output_j - C * (400f64.powi(2) - exact.powi(2)) / 2.).abs() < 1e-13);

    // 线路约在 245 ns 超过母线。首个 500 ns 区间的两个端点均为正电流，
    // 但中间应先截止，再因线路升压而正向整流。
    let mut low = DrivenPlant::new(plant, state(1e-6, 0.025))?;
    let r = low.step(&[off(0)])?;
    assert_eq!((r.zero_crossings, r.roots, r.accepted), (1, 2, 42));
    assert!(r.end.current_a > 0. && r.end.bus_v > 0.025);
    assert!(balance(r).abs() < 1e-14);
    Ok(())
}

#[test]
fn both_dead_times_and_line_reversal_are_symmetric() -> Result<()> {
    let run = |cycle, positive: bool| -> Result<CycleResult> {
        let mut drive = DrivenPlant::new(
            Plant::default(),
            state(if positive { 6. } else { -6. }, 400.),
        )?;
        drive.cycle = cycle;
        let full = off(cycle);
        let start = full.start_ns;
        let line = GateSegment {
            line_low: positive,
            line_high: !positive,
            ..full
        };
        drive.step(&[
            GateSegment {
                end_ns: start + 200,
                ..full
            },
            GateSegment {
                start_ns: start + 200,
                end_ns: start + 8_000,
                fast_low: positive,
                fast_high: !positive,
                ..line
            },
            GateSegment {
                start_ns: start + 8_000,
                end_ns: start + 8_200,
                ..line
            },
            GateSegment {
                start_ns: start + 8_200,
                fast_low: !positive,
                fast_high: positive,
                ..line
            },
        ])
    };
    let a = run(0, true)?;
    let b = run(500, false)?;
    assert_eq!((a.commutations, b.commutations), (4, 4));
    assert!((a.end.current_a + b.end.current_a).abs() < 1e-10);
    assert!((a.mean_current_a + b.mean_current_a).abs() < 1e-10);
    assert!((a.end.bus_v - b.end.bus_v).abs() < 1e-10);
    assert!((a.input_j - b.input_j).abs() < 1e-12);
    assert!(balance(a).abs() < 1e-11 && balance(b).abs() < 1e-11);
    Ok(())
}

#[test]
fn same_rail_matches_analytic_rl_and_rc() -> Result<()> {
    let plant = Plant::default();
    let mut drive = DrivenPlant::new(plant, state(3., 400.))?;
    let r = drive.step(&[GateSegment {
        fast_low: true,
        line_low: true,
        ..off(0)
    }])?;
    let t = 1. / SWITCH_HZ;
    let sine = |s: f64| {
        let (sin, cos) = (OMEGA * s).sin_cos();
        LINE_PEAK * (R * sin - OMEGA * L * cos) / (R * R + (OMEGA * L).powi(2))
    };
    let expected = sine(t) + (3. - sine(0.)) * (-R * t / L).exp();
    let mean = (LINE_PEAK * (1. - (OMEGA * t).cos()) / OMEGA - L * (expected - 3.)) / (R * t);
    assert!((r.end.current_a - expected).abs() < 1e-12);
    assert!((r.mean_current_a - mean).abs() < 1e-10);
    assert!((r.end.bus_v - 400. * (-t / (plant.load_ohm * C)).exp()).abs() < 1e-12);
    Ok(())
}

#[test]
fn transfer_matches_n4_and_refines_at_fourth_order() -> Result<()> {
    let plant = Plant::default();
    let initial = state(15., 400.);
    let gate = GateSegment {
        fast_high: true,
        line_low: true,
        ..off(0)
    };
    let run = |cap_ns| DrivenPlant::new(plant, initial)?.advance(&[gate], cap_ns);
    let fine = run(MAX_STEP_NS)?;
    let mut solver = LinearSolver::default();
    let mut x = initial;
    for n in 0..200 {
        let segment = Segment {
            start_s: n as f64 * 1e-7,
            end_s: (n + 1) as f64 * 1e-7,
            transfer: true,
            polarity: 1,
        };
        x = plant.step(x, segment, &mut solver)?.end;
    }
    assert!((fine.end.current_a - x.current_a).abs() < 1e-8);
    assert!((fine.end.bus_v - x.bus_v).abs() < 1e-8);
    let error = |r: CycleResult| (r.end.current_a - fine.end.current_a).abs();
    let ratio = error(run(20_000)?) / error(run(10_000)?);
    eprintln!(
        "无死区传能：相对 N4 电流差 {:.3e} A，母线差 {:.3e} V，步长减半误差比 {ratio:.5}",
        fine.end.current_a - x.current_a,
        fine.end.bus_v - x.bus_v
    );
    assert!((15.5..16.5).contains(&ratio), "步长减半后误差比为 {ratio}");
    assert!(balance(fine).abs() < 1e-11);
    Ok(())
}

#[test]
fn cold_rectification_clone_at_half_line_and_energy() -> Result<()> {
    let mut drive = DrivenPlant::new(Plant::default(), State::default())?;
    let mut energy = 0.;
    let mut copy = None;
    let mut rectified = [false; 2];
    // 零态直投没有浪涌限制，第一正半周可能把母线充至超过下一负半周峰值。
    for cycle in 0..10 * CYCLES_PER_LINE {
        if cycle == 500 {
            eprintln!("首次正半周结束时母线 {:.6} V", drive.state().bus_v);
            copy = Some(drive.clone());
        }
        let result = drive.step(&[off(cycle)])?;
        if let Some(restored) = &mut copy {
            assert_eq!(result, restored.step(&[off(cycle)])?);
        }
        assert_eq!(result.commutations, u64::from(cycle == 0));
        assert!(result.output_j >= 0. && result.loss_j >= 0.);
        energy += result.input_j - result.output_j - result.loss_j;
        rectified[0] |= result.mean_current_a > 1.;
        rectified[1] |= result.mean_current_a < -1.;
    }
    assert_eq!(copy, Some(drive.clone()));
    assert_eq!(rectified, [true, true]);
    assert!(drive.state().bus_v > 250.);
    let defect = energy - drive.plant.stored_j(drive.state());
    eprintln!(
        "封波直投 10 个工频周期后母线 {:.6} V，能量差额 {defect:.3e} J",
        drive.state().bus_v
    );
    assert!(defect.abs() < 1e-8);
    Ok(())
}

#[test]
fn invalid_input_or_failed_trial_does_not_consume_a_cycle() -> Result<()> {
    for invalid in [
        state(0., -1.),
        state(f64::NAN, 0.),
        state(0., f64::INFINITY),
    ] {
        assert!(DrivenPlant::new(Plant::default(), invalid).is_err());
    }
    let mut drive = DrivenPlant::new(Plant::default(), state(-1., 0.))?;
    let original = drive.clone();
    let first = GateSegment {
        end_ns: 200,
        ..off(0)
    };
    let last = GateSegment {
        start_ns: 200,
        ..off(0)
    };
    for bad in [
        GateSegment {
            start_ns: 201,
            ..last
        },
        GateSegment {
            start_ns: 199,
            ..last
        },
        GateSegment {
            end_ns: 200,
            ..last
        },
        GateSegment {
            end_ns: 19_999,
            ..last
        },
        GateSegment {
            end_ns: 20_001,
            ..last
        },
        GateSegment {
            fast_high: true,
            fast_low: true,
            ..last
        },
        GateSegment {
            line_high: true,
            line_low: true,
            ..last
        },
        // 同步强拉会造成母线反压，求解到中途也不能提交。
        GateSegment {
            fast_high: true,
            line_low: true,
            ..last
        },
    ] {
        assert!(drive.step(&[first, bad]).is_err());
        assert_eq!(drive, original);
    }
    assert!(drive.step(&[]).is_err());
    assert_eq!(drive.step(&[off(0)])?, original.clone().step(&[off(0)])?);
    assert!(drive.step(&[off(0)]).is_err());
    assert_eq!(drive.cycle(), 1);
    Ok(())
}
