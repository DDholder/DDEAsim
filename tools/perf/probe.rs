//! Standalone timed consumer. Installed in the temporary copy only.
use ddea_g1::BuckRun;
use ddea_kernel::{Gates, SwitchOptions, Transient, network_from_snapshot};
use std::{path::PathBuf, time::Instant};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next().unwrap();
    let file = PathBuf::from(args.next().unwrap());
    if mode == "stream" || mode == "retain" {
        let count = if mode == "stream" {
            ddea_record::Recorder::recover(&file)
        } else {
            ddea_record::Recorder::read_verified(&file).len() as u64
        };
        anyhow::ensure!(count == 2001);
        println!("{count}");
        return Ok(());
    }
    let root = file.parent().unwrap();
    let snapshot = ddea_project::prepare_project(&file)?;
    let (seconds, voltage, current);
    if mode == "kernel" {
        let options = SwitchOptions {
            tick_seconds: 1e-7,
            max_step: 1e-7,
            cache_capacity: 16,
            ..Default::default()
        };
        let mut plant = Transient::new(network_from_snapshot(&snapshot, root)?, options)?;
        let on = Gates::from([("duty".into(), true)]);
        let off = Gates::from([("duty".into(), false)]);
        let start = Instant::now();
        for t in 0..200000 {
            if t == 50000 {
                plant.set_resistance("load", 6.0)?;
            }
            plant.advance(
                f64::from(t + 1) * 1e-7,
                if t % 100 < 50 { &on } else { &off },
            )?;
        }
        seconds = start.elapsed().as_secs_f64();
        let point = plant.sample();
        voltage = point.voltages["out"];
        current = point.storage["L1"];
    } else {
        let (mut run, _) = BuckRun::start(&snapshot, root)?;
        let mut frame = serde_json::Value::Null;
        let start = Instant::now();
        for _ in 0..2001 {
            frame = run.step()?;
        }
        seconds = start.elapsed().as_secs_f64();
        run.boundary("finish")?;
        voltage = frame["values"]["vout"].as_f64().unwrap();
        current = frame["values"]["iL"].as_f64().unwrap();
    }
    println!(
        "{}",
        serde_json::json!({"seconds":seconds,"v":voltage,"i":current})
    );
    Ok(())
}
