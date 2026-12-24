use Zvs::{Critical, Established, Failed, Unverified};
use anyhow::{Context, Result};
use ddea_kernel::llc_reference as reference;
use ddea_kernel::{
    BridgeGate, ChargeCurve, LlcCycle, LlcModel, Zvs, pfm_edges, run_llc, run_llc_with_samples,
};

fn close(label: &str, a: f64, b: f64, atol: f64) {
    assert!((a - b).abs() <= atol, "{label}: {a} vs {b} (limit {atol})");
}

fn compare(a: &LlcCycle, b: &reference::Reference) {
    close("gain", a.gain, b.gain, 3e-5);
    close("phase (deg)", a.phase_deg, b.phase_deg, 0.002);
    for (edge, b) in [(a.high, b.high), (a.low, b.low)] {
        close("pre-turn-on Vds", edge.vds, b.vds, 0.01);
        close("charge (C)", edge.available, b.charge, 5e-11);
        close("clamp (s)", edge.clamp, b.clamp, 2e-11);
        close("margin (s)", edge.margin.unwrap(), b.clamp - 5e-9, 2e-11);
    }
}

#[test]
fn scan() -> Result<()> {
    const N: usize = 60;
    // Bracket the verdict transitions separately from first rail contact.
    let cases = [
        (100., 10., 50., Failed),
        (100., 10., 143., Failed),
        (100., 10., 144., Critical),
        (100., 10., 145.1, Critical),
        (100., 10., 145.2, Critical),
        (100., 10., 150., Critical),
        (100., 10., 155., Critical),
        (100., 10., 156., Established),
        (100., 10., 200., Established),
        (120., 20., 200., Critical),
        (90., 5., 500., Failed),
    ];
    println!(
        "kHz,ohm,dead_ns,step_ns,gain,phase_deg,Vds_V,I_A,Qavail_nC,Qneed_nC,clamp_ns,margin_ns,verdict,ref_gain,ref_deg,ref_Vds,ref_nC,ref_clamp_ns"
    );
    for (khz, load, ns, expected) in cases {
        let m = LlcModel {
            load,
            ..LlcModel::synthetic()
        };
        let hz = khz * 1e3;
        let dead = ns * 1e-9;
        let r = reference::simulate(hz, load, dead, N);
        let mut coarse = None::<LlcCycle>;
        for h in [50e-9, 25e-9] {
            let run = run_llc(&m, &[(hz, dead); N], h, 16)
                .with_context(|| format!("{khz} kHz, {load} ohm, {ns} ns, h={h}"))?;
            let y = run.cycles[N - 1];
            let a = y.high;
            println!(
                "{khz},{load},{ns},{:.0},{:.9},{:.7},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:?},{:.9},{:.7},{:.6},{:.6},{:.6}",
                h * 1e9,
                y.gain,
                y.phase_deg,
                a.vds,
                a.current,
                a.available * 1e9,
                a.required() * 1e9,
                a.clamp * 1e9,
                a.margin.unwrap() * 1e9,
                a.verdict,
                r.gain,
                r.phase_deg,
                r.high.vds,
                r.high.charge * 1e9,
                r.high.clamp * 1e9
            );
            let previous = run.cycles[N - 2];
            close("settled gain", y.gain, previous.gain, 1e-7);
            close("settled Vds", a.vds, previous.high.vds, 1e-4);
            close("settled current", a.current, previous.high.current, 1e-5);
            compare(&y, &r);
            assert_eq!((a.verdict, y.low.verdict), (expected, expected));
            if let Some(c) = coarse {
                close("step halving: gain", c.gain, y.gain, 2e-5);
                close("step halving: phase", c.phase_deg, y.phase_deg, 0.001);
                close("step halving: Vds", c.high.vds, a.vds, 0.002);
                close("step halving: charge", c.high.available, a.available, 1e-11);
                close("step halving: clamp", c.high.clamp, a.clamp, 5e-12);
            }
            coarse = Some(y);
            if ns == 145.1 {
                assert!(a.vds > 0. && r.high.vds > 0. && a.clamp == 0.);
            }
            if ns == 145.2 {
                assert!(a.clamp > 0. && r.high.clamp > 0. && a.vds == 0.);
            }
            if ns == 500. {
                assert!(
                    a.available > a.required() && a.current < 0. && a.clamp == 0. && a.vds > 14.
                );
            }
        }
    }
    Ok(())
}

#[test]
fn pfm_preserves_storage_and_emits_only_accepted_endpoints() -> Result<()> {
    let m = LlcModel::synthetic();
    let table = [(100e3, 150e-9), (120e3, 200e-9), (90e3, 100e-9)];
    let edges = pfm_edges(&table)?;
    let mut trace = vec![];
    let warm = run_llc_with_samples(&m, &table, 50e-9, 16, |s| trace.push(s))?;
    let mut i = 0;
    let cold = run_llc_with_samples(&m, &table, 50e-9, 0, |s| {
        assert_eq!(trace[i], s);
        i += 1;
    })?;
    assert_eq!(i, trace.len());
    assert_eq!(warm.accepted_steps, trace.len());
    assert_eq!(warm.cycles, cold.cycles);
    assert!(warm.segment_changes >= 4 * table.len());
    assert!(warm.solver.hits > 0 && cold.solver.hits == 0);
    assert!(trace.windows(2).all(|w| w[0].time < w[1].time));
    assert_eq!(trace.last().unwrap().time, edges.last().unwrap().cycle_end);
    for (j, cycle) in warm.cycles.iter().enumerate() {
        for (offset, obs) in [(1, cycle.high), (3, cycle.low)] {
            let edge = edges[4 * j + offset];
            assert_eq!(obs.time, edge.time);
            let k = trace.partition_point(|s| s.time < edge.time);
            let left = trace[k];
            assert_eq!(left.time, edge.time);
            assert_eq!(left.gate, BridgeGate::Off);
            assert_eq!(trace[k + 1].gate, edge.gate);
            assert_eq!(
                obs.vds,
                if offset == 1 {
                    m.bus - left.switch_voltage
                } else {
                    left.switch_voltage
                }
            );
        }
    }
    assert_eq!(warm.cycles[0].high.vds, m.bus);
    assert!(warm.cycles[1].high.vds < m.bus);
    Ok(())
}

#[test]
fn asymmetric_curves_and_missing_thresholds() -> Result<()> {
    let mut model = LlcModel::synthetic();
    model.high = ChargeCurve::new(&[(0., 0.), (35., 50e-9), (100., 100e-9)])?;
    model.limits = None;
    let run = run_llc(&model, &[(100e3, 200e-9); 2], 50e-9, 8)?;
    let first = run.cycles[0].high;
    close("high", first.q_high, 100e-9, 1e-20);
    close("low", first.q_low, 80e-9, 1e-20);
    close("stray", first.q_stray, 25e-9, 1e-20);
    for c in run.cycles {
        for obs in [c.high, c.low] {
            assert_eq!((obs.verdict, obs.margin), (Unverified, None));
        }
    }
    Ok(())
}

#[test]
fn invalid_model_and_timing_are_not_soft_switching_evidence() {
    let mut model = LlcModel::synthetic();
    let table = [(100e3, 200e-9)];
    assert!(run_llc(&model, &[], 50e-9, 4).is_err());
    assert!(run_llc(&model, &[(100e3, 0.)], 50e-9, 4).is_err());
    assert!(run_llc(&model, &table, f64::NAN, 4).is_err());
    model.limits.as_mut().unwrap().min_clamp = -1.;
    assert!(run_llc(&model, &table, 50e-9, 4).is_err());
    model.limits = None;
    model.bus = 101.;
    assert!(run_llc(&model, &table, 50e-9, 4).is_err());
}

#[test]
fn external_edges_are_not_resynthesized_from_period_and_first_dead_time() -> Result<()> {
    use ddea_kernel::run_llc_edges;
    let model = LlcModel::synthetic();
    let mut edges = pfm_edges(&[(100e3, 200e-9); 2])?;
    let original = run_llc_edges(&model, &edges, 25e-9, 16, 1, |_| {})?;
    // Same period and high turn-on. Delay only the low turn-on; controller
    // versions need not increase when a period is reloaded unchanged.
    for edge in &mut edges {
        edge.version = 0;
    }
    edges[3].time += 150e-9;
    let mut trace = vec![];
    let delayed = run_llc_edges(&model, &edges, 25e-9, 16, 1, |s| trace.push(s))?;
    assert_eq!(delayed.cycles[0].high, original.cycles[0].high);
    assert_eq!(delayed.cycles[0].low.time, edges[3].time);
    assert_ne!(
        delayed.cycles[1].high.current,
        original.cycles[1].high.current
    );
    let i = trace.partition_point(|s| s.time < edges[3].time);
    assert_eq!(trace[i].gate, BridgeGate::Off);
    assert_eq!(trace[i].switch_voltage, delayed.cycles[0].low.vds);
    assert_eq!(trace[i + 1].gate, BridgeGate::Low);
    Ok(())
}

#[test]
fn malformed_or_suppressed_edges_are_rejected_before_emitting() -> Result<()> {
    let model = LlcModel::synthetic();
    let edges = pfm_edges(&[(100e3, 200e-9); 2])?;
    let reject = |edges: &[_]| {
        assert!(
            ddea_kernel::run_llc_edges(&model, edges, 25e-9, 16, 1, |_| panic!(
                "invalid schedule emitted samples"
            ))
            .is_err()
        );
    };
    reject(&[]);
    reject(&edges[..7]);
    for i in 0..6 {
        let mut bad = edges.clone();
        match i {
            0 => bad[4].time += 10e-9,
            1 => bad[5].version += 1,
            2 => bad[6].gate = BridgeGate::High,
            3 => bad[7].time = bad[6].time,
            4 => bad[7].dead_time_start = None,
            _ => bad[7].cycle_end = f64::NAN,
        }
        reject(&bad);
    }
    Ok(())
}
