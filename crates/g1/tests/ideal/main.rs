//! Pre-integration fixture: a forced-synchronous ideal switch, not the N2
//! diode model. Both the analytic and N1 plants are driven by actual PWM.
mod firmware;
mod metrics;
mod reference;

use ddea_control::{
    AdcConfig, Callback, ChannelConfig, ChannelInput, ControlChannel, DiscretePi, PiConfig,
    TimeDecision,
};
use ddea_g1::{END_TICK, PERIOD, TICK_SECONDS as DT};
use ddea_kernel::{
    CircuitPlan, Element, FactorKey, Kind, LinearSolver, State, Stepper, Storage, from_storage,
};
use metrics::{Meter, Metrics, recompute};
use reference::{INITIAL, Point, ReferenceStep};

const LOAD_TICK: u64 = 50_000;

fn segments<T>(make: impl Fn(f64, bool) -> T) -> [T; 4] {
    [
        make(12., false),
        make(12., true),
        make(6., false),
        make(6., true),
    ]
}

fn mode(tick: u64, high: bool) -> usize {
    2 * usize::from(tick >= LOAD_TICK) + usize::from(high)
}

fn exact() -> impl FnMut(u64, bool) -> Point {
    let steps = segments(|load, high| ReferenceStep::new(DT, load, high).unwrap());
    let mut point = INITIAL;
    move |tick, high| {
        point = steps[mode(tick, high)].advance(point).unwrap();
        point
    }
}

fn numerical(cache: usize, substeps: usize) -> impl FnMut(u64, bool) -> Point {
    let plans = segments(|load, high| {
        let plan = CircuitPlan::new(vec![
            Element::new(
                Kind::Voltage,
                "source",
                "sw",
                "0",
                if high { 24.0 } else { 0.0 },
            ),
            Element::new(Kind::L, "L", "sw", "out", 100e-6),
            Element::new(Kind::C, "C", "out", "0", 220e-6),
            Element::new(Kind::R, "R", "out", "0", load),
        ])
        .unwrap();
        let i = plan.branch("L").unwrap();
        let v = plan.node("out").unwrap().unwrap();
        (plan, i, v)
    });
    let mut solver = LinearSolver::new(cache);
    let mut state = State::default();
    let mut point = INITIAL;
    let mut last = None;
    let mut expected_tick = 0;
    move |tick, high| {
        assert_eq!(tick, expected_tick);
        expected_tick += 1;
        let key = mode(tick, high);
        let (plan, i, v) = &plans[key];
        if last != Some(key) {
            // Preserve both storage quantities across gate and load changes.
            let storage = Storage::from([("C".into(), point.v), ("L".into(), point.i)]);
            state = from_storage(plan, &storage, tick as f64 * DT).unwrap();
            last = Some(key);
        }
        let mut stepper = Stepper::new(plan, &mut solver).with_key(FactorKey {
            layout: 1,
            mode: u64::from(high),
            coefficients: u64::from(tick >= LOAD_TICK),
            ..Default::default()
        });
        for _ in 0..substeps {
            state = stepper.fixed(&state, DT / substeps as f64).unwrap().end;
        }
        state.time = expected_tick as f64 * DT;
        point = Point {
            i: state.x[*i],
            v: state.x[*v],
        };
        point
    }
}

#[test]
fn open_loop_both_resolutions_follow_exact_segments() {
    let mut truth = exact();
    let mut normal = numerical(4, 1);
    let mut fine = numerical(4, 2);
    let mut errors = [0.0_f64; 2];
    for tick in 0..LOAD_TICK + 10_000 {
        let gate = tick % PERIOD < PERIOD / 2;
        let expected = truth(tick, gate);
        for (error, actual) in errors
            .iter_mut()
            .zip([normal(tick, gate), fine(tick, gate)])
        {
            *error = error
                .max((actual.v - expected.v).abs())
                .max((actual.i - expected.i).abs());
        }
    }
    eprintln!("Open-loop worst V/A errors (h, h/2): {errors:?}");
    assert!(errors[0] < 1e-5 && errors[1] < 0.4 * errors[0]);
}

#[derive(Debug, PartialEq)]
struct Record {
    point: Point,
    adc: f64,
    active: u64,
    shadow: u64,
    high: bool,
    low: bool,
    ready: bool,
    write: Option<f64>,
}

struct Run {
    records: Vec<Record>,
    full: Metrics,
    mean: f64,
}

fn builtin() -> Callback<'static> {
    let mut pi = DiscretePi::new(
        PiConfig {
            kp: 0.01,
            ki: 10.,
            bias: 0.5,
            lower: 0.05,
            upper: 0.95,
        },
        0.,
    )
    .unwrap();
    Box::new(move |_, dt, v| Ok(pi.step(12., v, dt)?.duty))
}

fn native() -> Callback<'static> {
    let mut fw = g1_fixture::firmware(&g1_fixture::ports()).unwrap();
    Box::new(move |t, dt, v| firmware::step(&mut fw, t, dt, v))
}

fn simulate(
    mut advance: impl FnMut(u64, bool) -> Point,
    mut control: Callback<'static>,
    ideal: bool,
    reject: bool,
) -> Run {
    let cfg = ChannelConfig {
        trigger_id: "buck/pi/ready".into(),
        tick_seconds: DT,
        adc: AdcConfig {
            ideal,
            window: 1,
            conversion: 2,
            lower: 0.,
            upper: 24.,
            bits: 12,
            ..Default::default()
        },
        period: PERIOD,
        initial_compare: PERIOD / 2,
        write_delay: 8,
        ..Default::default()
    };
    let mut calls = 0;
    let mut channel = ControlChannel::new(cfg, move |t, dt, v| {
        assert!((dt - PERIOD as f64 * DT).abs() < 1e-16);
        assert_eq!(t, (calls * PERIOD + if ideal { 0 } else { 3 }) as f64 * DT);
        calls += 1;
        control(t, dt, v)
    })
    .unwrap();
    let mut point = INITIAL;
    let mut records: Vec<Record> = Vec::with_capacity(END_TICK as usize);
    let mut samples = Vec::with_capacity(END_TICK as usize + 1);
    let mut full = Meter::default();
    let mut steady = Meter::default();
    for tick in 0..=END_TICK {
        let t = tick as f64 * DT;
        full.add(t, point.v).unwrap();
        samples.push((t, point.v));
        if tick >= END_TICK - 100 * PERIOD {
            steady.add(t, point.v).unwrap();
        }
        if tick == END_TICK {
            break;
        }
        if reject {
            let before = channel.calls();
            let trial = ChannelInput {
                fault: true,
                ..Default::default()
            };
            assert!(
                channel
                    .step(tick, trial, TimeDecision::Rejected)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(channel.calls(), before);
        }
        let input = ChannelInput {
            left: point.v,
            right: point.v,
            ..Default::default()
        };
        let frame = channel
            .step(tick, input, TimeDecision::Accepted)
            .unwrap()
            .unwrap();
        let (adc, isr, pwm) = (frame.adc, frame.isr, frame.pwm);
        let phase = tick % PERIOD;
        assert_eq!(adc.latched, phase == if ideal { 0 } else { 1 });
        assert_eq!(adc.ready, phase == if ideal { 0 } else { 3 });
        assert_eq!(isr.started, adc.ready);
        assert_eq!(isr.write.is_some(), phase == if ideal { 0 } else { 11 });
        assert_ne!(pwm.high, pwm.low);
        assert_eq!(pwm.load, phase == 0);
        assert_eq!(
            pwm.active,
            records.last().map_or(PERIOD / 2, |prev| if pwm.load {
                prev.shadow
            } else {
                prev.active
            })
        );
        records.push(Record {
            point,
            adc: adc.value,
            active: pwm.active,
            shadow: pwm.shadow,
            high: pwm.high,
            low: pwm.low,
            ready: adc.ready,
            write: isr.write,
        });
        point = advance(tick, pwm.high);
    }
    assert_eq!(channel.calls(), END_TICK / PERIOD);
    assert_eq!(channel.stats().missed_deadlines, 0);
    let full = full.result().unwrap();
    let mean = steady.result().unwrap().mean;
    assert!((recompute(&samples).unwrap().rms / full.rms - 1.).abs() <= 1e-4);
    assert!(full.min < 11.9 && full.max > 12.1 && (mean - 12.).abs() < 0.06);
    Run {
        records,
        full,
        mean,
    }
}

fn compare(a: &Run, b: &Run) {
    for (x, y) in [
        (a.full.min, b.full.min),
        (a.full.max, b.full.max),
        (a.mean, b.mean),
    ] {
        assert!((x / y - 1.).abs() <= 0.005, "{x} vs {y}");
    }
}

fn identical(a: &Run, b: &Run) {
    assert_eq!(a.records.len(), b.records.len());
    for (tick, (lhs, rhs)) in a.records.iter().zip(&b.records).enumerate() {
        assert_eq!(lhs, rhs, "first control/plant mismatch at tick {tick}");
    }
    assert_eq!(a.full.rms, b.full.rms);
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "full ideal trajectories; use cargo test --release"
)]
fn ideal_feedback_refinement_and_c_firmware() {
    let truth = simulate(exact(), builtin(), true, false);
    let normal = simulate(numerical(4, 1), builtin(), true, false);
    compare(&normal, &truth);
    compare(&simulate(numerical(4, 2), builtin(), true, false), &truth);
    identical(&normal, &simulate(numerical(4, 1), native(), true, false));
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "full ideal trajectories; use cargo test --release"
)]
fn hardware_feedback_rejection_and_uncached_gate_only_replay() {
    let run = simulate(numerical(4, 1), native(), false, false);
    compare(&run, &simulate(exact(), builtin(), false, false));
    identical(&run, &simulate(numerical(4, 1), native(), false, true));
    // Capture physical high-side edges, not controller duty. No controller is
    // present during replay, and the factorization cache is disabled.
    let mut edges = Vec::new();
    for (tick, row) in run.records.iter().enumerate() {
        if edges.last().is_none_or(|&(_, high)| high != row.high) {
            edges.push((tick, row.high));
        }
    }
    assert_eq!(edges.len(), (2 * END_TICK / PERIOD) as usize);
    let mut replay = edges.iter().copied().peekable();
    let mut uncached = numerical(0, 1);
    let mut point = INITIAL;
    let mut high = false;
    for (tick, row) in run.records.iter().enumerate() {
        if let Some((_, value)) = replay.next_if(|&(t, _)| t == tick) {
            high = value;
        }
        assert_eq!(
            (high, point),
            (row.high, row.point),
            "gate replay tick {tick}"
        );
        point = uncached(tick as u64, high);
    }
    assert!(replay.next().is_none());

    // Optional vector handoff. Use an absolute path for a stable destination
    // because cargo runs integration tests in the package directory.
    if let Some(dir) = std::env::var_os("DDEA_G1_TRACE_DIR") {
        write_vectors(std::path::Path::new(&dir), &edges, &run.records).unwrap();
    }
}

fn write_vectors(
    dir: &std::path::Path,
    edges: &[(usize, bool)],
    rows: &[Record],
) -> std::io::Result<()> {
    use std::{
        fs::{self, File},
        io::{BufWriter, Write},
    };
    fs::create_dir(dir)?;
    let mut gates = BufWriter::new(File::create_new(dir.join("gates.csv"))?);
    writeln!(gates, "tick,id,drive,high,priority")?;
    for &(tick, high) in edges {
        writeln!(gates, "{tick},buck.Q1,duty,{},0", u8::from(high))?;
    }
    gates.flush()?;
    let mut samples = BufWriter::new(File::create_new(dir.join("samples.csv"))?);
    writeln!(
        samples,
        "tick,vout_V,iL_A,adc_V,ready,write,active,shadow,high,low"
    )?;
    for (tick, row) in rows.iter().enumerate() {
        write!(
            samples,
            "{tick},{},{},{},{},",
            row.point.v,
            row.point.i,
            row.adc,
            u8::from(row.ready)
        )?;
        if let Some(value) = row.write {
            write!(samples, "{value}")?;
        }
        writeln!(
            samples,
            ",{},{},{},{}",
            row.active,
            row.shadow,
            u8::from(row.high),
            u8::from(row.low)
        )?;
    }
    samples.flush()
}
