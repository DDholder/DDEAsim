//! Headless V10 numerical measurements. See docs/N4.md for the measurement boundary.
use anyhow::{Result, bail, ensure};
use ddea_kernel::pfc::{Checkpoint, Frame, Options, Run, WINDOW, advance, compare_backend, settle};
use ddea_kernel::pfc_plant::{Plant, State, cycle_time};
use ddea_kernel::{LinearSolver, SolverStats};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

fn describe(run: Run, stats: SolverStats) -> Value {
    let c = run.counts;
    let e = run.energy;
    let state = run.end.state();
    json!({
        "end_s": cycle_time(run.end.cycle()), "end_current_a": state.current_a, "end_bus_v": state.bus_v,
        "accepted": c.accepted, "rejected": c.rejected, "switches": c.switches, "reversals": c.reversals,
        "root_searches": 0, "atomic_mode_updates": c.switches,
        "input_j": e.input_j, "output_j": e.output_j, "loss_j": e.loss_j,
        "stored_delta_j": e.stored_delta_j, "imbalance_j": e.imbalance_j(),
        "requests": stats.requests, "factorizations": stats.factorizations, "hits": stats.hits,
        "invalidations": stats.invalidations,
    })
}

fn measure(mode: &str, repeats: usize, path: &Path) -> Result<Value> {
    let plant = Plant::default();
    let cp = if mode == "cold" {
        Checkpoint::cold(plant)?
    } else {
        settle(plant, 60)?
    };
    let mut times = Vec::new();
    let mut reference = None;
    let mut bytes = 0;
    for _ in 0..repeats {
        let timer = Instant::now();
        let mut solver = LinearSolver::default();
        let run = if mode == "record" {
            let mut file = BufWriter::new(File::create(path)?);
            writeln!(file, "time_s,line_v,current_a,bus_v,polarity,transfer")?;
            let mut row = |t: f64, state: State, polarity: i8, transfer: bool| {
                writeln!(
                    file,
                    "{t},{},{},{},{polarity},{}",
                    plant.line_v(t),
                    state.current_a,
                    state.bus_v,
                    u8::from(transfer)
                )
            };
            let run = advance(plant, cp, WINDOW, Default::default(), &mut solver, |f| {
                let s = f.interval;
                row(s.start_s, f.start, s.polarity, s.transfer)?;
                Ok(())
            })?;
            let last = run.end.mode().unwrap();
            row(
                cycle_time(run.end.cycle()),
                run.end.state(),
                last.polarity,
                last.transfer,
            )?;
            file.flush()?;
            bytes = file.get_ref().metadata()?.len();
            run
        } else {
            advance(plant, cp, WINDOW, Default::default(), &mut solver, |_| {
                Ok(())
            })?
        };
        times.push(timer.elapsed().as_secs_f64());
        let stats = solver.stats();
        ensure!(
            stats.requests as u64 == 6 * (run.counts.accepted + run.counts.rejected),
            "missing stage requests"
        );
        ensure!(
            run.energy.imbalance_j().abs() <= 1e-5 * run.energy.input_j.abs(),
            "energy imbalance: {:?}",
            run.energy
        );
        if let Some(prev) = &reference {
            ensure!(*prev == (run, stats), "nonrepeatable {mode} run");
        }
        reference = Some((run, stats));
    }
    let (run, stats) = reference.unwrap();
    let cfg = Options::default();
    Ok(
        json!({"start_s": cycle_time(cp.cycle()), "start_current_a": cp.state().current_a, "start_bus_v": cp.state().bus_v,
        "max_step_s": cfg.max_step_s, "rtol": cfg.tolerances.rtol, "atol_v": cfg.tolerances.voltage_atol, "atol_a": cfg.tolerances.current_atol,
        "cycles": WINDOW, "result": describe(run, stats), "seconds": times, "output_bytes": bytes}),
    )
}

fn case(load: u32) -> Result<(Run, Vec<Frame>)> {
    let plant = Plant {
        load_ohm: load as f64,
    };
    let cp = Checkpoint::cold(plant)?;
    let mut frames = Vec::new();
    let run = advance(
        plant,
        cp,
        WINDOW,
        Default::default(),
        &mut LinearSolver::default(),
        |f| {
            frames.push(f);
            Ok(())
        },
    )?;
    Ok((run, frames))
}

// Kernel isolation check only: the G3 job scheduler is not involved.
fn batch() -> Result<Value> {
    let ids = [144, 160, 176];
    let workers = ids.map(|id| (id, std::thread::spawn(move || case(id))));
    let mut report = json!({});
    for (id, worker) in workers.into_iter().rev() {
        let parallel = worker
            .join()
            .map_err(|_| anyhow::anyhow!("worker panic: {id}"))??;
        let single = case(id)?;
        ensure!(single == parallel, "batch divergence for load {id}");
        report[format!("load-{id}")] =
            json!({"identical_frames": single.1.len(), "switches": single.0.counts.switches});
    }
    Ok(report)
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "solve".into());
    let result = match mode.as_str() {
        "batch" => batch()?,
        "replay" => compare_backend(&mut LinearSolver::new(0), &mut LinearSolver::new(0))?,
        "solve" | "record" | "cold" => {
            let repeats = args.next().unwrap_or_else(|| "1".into()).parse()?;
            ensure!(repeats > 0, "need positive repetitions");
            let path = args.next().unwrap_or_else(|| "target/n4.csv".into());
            measure(&mode, repeats, Path::new(&path))?
        }
        _ => bail!("expected solve|cold|record [repetitions] [csv], batch or replay"),
    };
    println!("{result}");
    Ok(())
}
