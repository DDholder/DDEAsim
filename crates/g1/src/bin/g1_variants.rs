//! Acceptance comparison using the real solver, control, preview and recorder.
use std::{env, fs, path::Path};

use anyhow::{Context, Error, Result, ensure};
use ddea_app::{
    MultiResEnvelopeCache, SampleSide, SignalDescriptor, SignalQuantity, Timescale, WaveformSample,
};
use ddea_control::Controller;
use ddea_g1::{BuckRun, COMMITS, END_TICK, TICK_SECONDS, Variant};
use ddea_kernel::{Gates, Transient, network_from_snapshot};
use ddea_record::Recorder;
use serde_json::{Value, json};

const WINDOW: u64 = 10_000; // final millisecond

#[derive(Default)]
struct Stats {
    peak: f64,
    sum: f64,
    count: u64,
}

impl Stats {
    fn add(&mut self, frame: &Value, mut observe: impl FnMut(f64, f64)) -> Result<()> {
        for row in frame["trace"].as_array().context("Missing trace")? {
            let time = row[0].as_f64().context("Missing sample time")?;
            let v = row[1].as_f64().context("Missing sample voltage")?;
            observe(time, v);
            self.peak = self.peak.max(v);
            if self.count >= END_TICK - WINDOW {
                let endpoint = self.count == END_TICK - WINDOW || self.count == END_TICK;
                self.sum += if endpoint { v / 2.0 } else { v };
            }
            self.count += 1;
        }
        Ok(())
    }

    fn mean(&self) -> f64 {
        self.sum / WINDOW as f64
    }
}

// Assert a fault exactly when the delayed rising edge would occur. D1 must
// freewheel to zero; recovery must honor the same two ticks of dead time.
fn verify_protection(input: &Value, root: &Path) -> Result<()> {
    let snapshot = ddea_project::verify_snapshot(input, root)?;
    ddea_record::authorize_builtin(&snapshot)?;
    let mut plant = Transient::new(network_from_snapshot(&snapshot, root)?, Default::default())?;
    let mut control = Controller::new(true, false, true, 2).map_err(Error::msg)?;
    for tick in 0..110 {
        let voltage = plant.sample().voltages["out"];
        let out = control
            .step(tick, voltage, (2..100).contains(&tick))
            .map_err(Error::msg)?;
        ensure!(
            !out.low && out.high == (tick >= 102),
            "Fault or dead time bypassed at tick {tick}"
        );
        plant.advance(
            (tick + 1) as f64 * TICK_SECONDS,
            &Gates::from([("duty".into(), out.high)]),
        )?;
        if tick == 99 {
            ensure!(
                plant.sample().storage["L1"].abs() < 1e-7,
                "Fault did not stop current"
            );
        }
    }
    ensure!(
        control.calls() == 2 && plant.sample().storage["L1"] > 0.05,
        "Fault recovery failed"
    );
    Ok(())
}

fn verify(source: &Path, root: &Path, dest: &Path) -> Result<Value> {
    let input = ddea_project::read_json(source.join("snapshot/input.json"))?;
    let expected = Recorder::read_verified(source);
    ensure!(expected.len() == COMMITS as usize, "Missing input commits");
    let (mut perturbed, _) = BuckRun::start_variant(&input, root, Variant::UncachedWithRejections)?;
    let (mut refined, _) = BuckRun::start_variant(&input, root, Variant::Refined)?;
    verify_protection(&input, root)?;
    let mut preview = MultiResEnvelopeCache::default();
    preview.configure(
        &Timescale {
            tick_seconds: TICK_SECONDS,
            ..Default::default()
        },
        &[SignalDescriptor {
            id: "vout".into(),
            name: "Voltage".into(),
            quantity: SignalQuantity::Voltage,
            unit: "V".into(),
            kind: "analog".into(),
        }],
    );
    fs::create_dir(dest).context("Expected a fresh record directory")?;
    let mut recorder = Recorder::new(dest, 17, 1)?;
    let mut burst = Vec::with_capacity(68);
    let mut normal = Stats::default();
    let mut fine = Stats::default();
    for (index, frame) in expected.iter().enumerate() {
        let actual = perturbed.step()?;
        let seq = index + 1;
        ensure!(
            actual == *frame,
            "Rejection or cache policy changed commit {seq}"
        );
        normal.add(&actual, |time, value| {
            preview.append_sample(
                0,
                WaveformSample {
                    time,
                    side: SampleSide::Continuous,
                    value,
                },
            );
        })?;
        if seq.is_multiple_of(250) {
            let end = actual["time"].as_f64().context("Missing commit time")?;
            let image = preview.build_screen_envelope(0.0, end, 640);
            ensure!(
                image.signals.first().is_some_and(|s| !s.buckets.is_empty()),
                "Empty live preview"
            );
        }
        // Four full blocks per burst; the final block must contain 12 frames.
        burst.push(actual);
        if burst.len() == 68 || seq == expected.len() {
            for item in burst.drain(..) {
                recorder.push(item)?;
            }
        }
        fine.add(&refined.step()?, |_, _| {})?;
    }
    recorder.flush()?;
    let backpressure = recorder.backpressure_count();
    ensure!(backpressure > 0, "No record backpressure exercised");
    ensure!(
        recorder.durable() == COMMITS && Recorder::read_verified(dest) == expected,
        "Record queue or short tail changed trajectory"
    );
    ensure!(
        normal.count == END_TICK + 1
            && fine.count == normal.count
            && preview.raw_samples(0).len() == normal.count as usize,
        "Missing trace samples"
    );
    ensure!(
        (normal.peak / fine.peak - 1.0).abs() <= 0.005
            && (normal.sum / fine.sum - 1.0).abs() <= 0.005,
        "Refinement exceeded voltage threshold"
    );
    Ok(json!({
        "ok": true, "commits": expected.len(), "previewSamples": normal.count,
        "backpressureCount": backpressure, "faultRecovery": true,
        "peak": normal.peak, "refinedPeak": fine.peak, "mean": normal.mean(), "refinedMean": fine.mean()
    }))
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    ensure!(
        args.len() == 3,
        "Expected record, project root and fresh destination"
    );
    let result = verify(
        Path::new(&args[0]),
        Path::new(&args[1]),
        Path::new(&args[2]),
    )?;
    println!("{result}");
    Ok(())
}
