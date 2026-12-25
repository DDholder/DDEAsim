use super::*;
use ddea_record::{Recorder, verify_record};

fn bad(msg: &str) -> Diagnostic {
    Diagnostic::new("run.p2_invalid", msg)
}
fn number(v: &Value) -> Result<f64> {
    v.as_f64()
        .filter(|x| x.is_finite())
        .ok_or_else(|| bad("Expected finite number"))
}
fn seq(v: &Value) -> Result<u64> {
    v.as_u64()
        .ok_or_else(|| bad("Expected nonnegative integer"))
}
fn text(v: &Value) -> Result<&str> {
    v.as_str().ok_or_else(|| bad("Expected string"))
}
fn require(condition: bool, msg: &str) -> Result<()> {
    if condition { Ok(()) } else { Err(bad(msg)) }
}

/// 初始帧只有一个采样，随后每帧一个开关周期，末帧允许截断。按帧记录的信号不插值。
pub(crate) fn decode(
    frames: &[Value],
    info: &RunManifestInfo,
    snapshot: &Value,
) -> Result<WaveformDataset> {
    let buck = info.workload == "buck-g1";
    let pi = info.workload == "pi-samples";
    let instances = info.workload == "instance-samples";
    let timing = if buck {
        let timing =
            ddea_project::BuckTiming::from_model(&snapshot["model"]).map_err(project_error)?;
        require(
            frames.len() as u64 <= timing.commits(),
            "Buck 帧数超过实验停止时间",
        )?;
        Some(timing)
    } else {
        None
    };
    let dt = if buck {
        ddea_project::BuckTiming::TICK_SECONDS
    } else {
        number(&snapshot["model"]["clocks"][0]["period"])?
    };
    require(dt > 0., "Invalid P2 clock")?;
    let mut ds = WaveformDataset {
        fixture_id: info.run_id.clone(),
        timescale: Timescale {
            tick_seconds: dt,
            ..Default::default()
        },
        ..Default::default()
    };
    let Some(first) = frames.first() else {
        return Ok(ds);
    };
    let units = first["units"]
        .as_object()
        .ok_or_else(|| bad("Missing P2 units"))?;
    let mut probe_names = BTreeMap::new();
    if instances {
        // Only stable keys bind samples; labels come from the frozen template.
        let plan = ddea_project::instance_plan(snapshot).map_err(project_error)?;
        for instance in plan.instances {
            for probe in instance.probes {
                require(
                    probe.unit == "1" && first["units"][&probe.key] == "1",
                    "Signal dictionary does not match frozen instance probes",
                )?;
                probe_names.insert(probe.key, probe.name);
            }
        }
        require(
            !units.is_empty() && units.len() == probe_names.len(),
            "Unexpected channels",
        )?;
    } else {
        require(
            first["units"]["duty"] == "1" && (!(buck || pi) || first["units"]["vout"] == "V"),
            "Invalid P2 signal dictionary",
        )?;
        if buck {
            require(
                first["units"]["iL"] == "A" && first["units"]["gate"] == "1",
                "Invalid Buck trace units",
            )?;
        } else {
            require(units.len() == if pi { 2 } else { 1 }, "Unexpected channels")?;
        }
    }
    let mut trace = [0; 3];
    let mut periodic = Vec::new();
    for (idx, (id, u)) in units.iter().enumerate() {
        let unit = text(u)?;
        require(!id.is_empty(), "Empty channel ID")?;
        let quantity = match unit {
            "V" => SignalQuantity::Voltage,
            "A" => SignalQuantity::Current,
            "1" if instances => SignalQuantity::Dimensionless,
            "1" => match id.as_str() {
                "gate" => SignalQuantity::Logic,
                "active" | "shadow" | "calls" => SignalQuantity::Register,
                _ => SignalQuantity::Dimensionless,
            },
            _ => return Err(bad("Invalid P2 signal unit")),
        };
        let kind = if unit != "1" {
            "analog"
        } else if quantity == SignalQuantity::Register {
            "register"
        } else {
            "discrete"
        };
        let name = if buck {
            id.clone()
        } else if let Some(label) = probe_names.get(id) {
            format!("{id}: {label} ({}, not simulated)", info.workload)
        } else {
            format!("{id} ({}, not simulated)", info.workload)
        };
        let n = if let Some(timing) = timing
            && let Some(k) = ["vout", "iL", "gate"].iter().position(|&name| id == name)
        {
            trace[k] = idx;
            1 + timing.tick(frames.len() as u64) as usize
        } else {
            periodic.push(idx);
            frames.len()
        };
        ds.signals.push(SignalSeries {
            descriptor: SignalDescriptor {
                id: id.clone(),
                name,
                quantity,
                kind: kind.into(),
                unit: unit.into(),
            },
            samples: Vec::with_capacity(n),
        });
    }
    for (i, frame) in frames.iter().enumerate() {
        let values = &frame["values"];
        let time = number(&frame["time"])?;
        let seq_no = i as u64 + 1;
        let tick = timing.map_or(i as u64, |b| b.tick(seq_no));
        let row_count = timing.map_or(1, |b| b.rows(seq_no));
        let expected = tick as f64 * dt;
        require(
            (time - expected).abs() <= 1e-12 * expected,
            "P2 frame clock mismatch",
        )?;
        require(
            frame["units"] == first["units"]
                && values.as_object().is_some_and(|v| v.len() == units.len()),
            "P2 channels changed",
        )?;
        for &idx in &periodic {
            let s = &mut ds.signals[idx];
            let value = number(&values[&s.descriptor.id])?;
            s.samples.push(WaveformSample {
                time,
                value,
                ..Default::default()
            });
        }
        if buck {
            let rows = frame["trace"]
                .as_array()
                .ok_or_else(|| bad("Expected trace"))?;
            require(rows.len() == row_count, "Missing Buck trace samples")?;
            for row in rows {
                require(
                    row.as_array().is_some_and(|r| r.len() == 4),
                    "Invalid Buck trace row",
                )?;
                let time = number(&row[0])?;
                let expected = ds.signals[trace[0]].samples.len() as f64 * dt;
                require(
                    (time - expected).abs() <= 1e-12 * expected,
                    "Non-contiguous Buck trace clock",
                )?;
                require(
                    matches!(number(&row[3])?, 0. | 1.),
                    "Invalid Buck gate level",
                )?;
                for (col, &idx) in trace.iter().enumerate() {
                    ds.signals[idx].samples.push(WaveformSample {
                        time,
                        value: number(&row[col + 1])?,
                        ..Default::default()
                    });
                }
            }
            for idx in trace {
                let s = &ds.signals[idx];
                let last = s.samples.last().unwrap();
                require(
                    last.time == time && last.value == number(&values[&s.descriptor.id])?,
                    "Buck trace endpoint disagrees with frame",
                )?;
            }
        }
        let microstep =
            u32::try_from(seq(&frame["microstep"])?).map_err(|_| bad("Invalid P2 microstep"))?;
        for e in frame["events"]
            .as_array()
            .ok_or_else(|| bad("Expected P2 event list"))?
        {
            let t = e.get("tick").map(seq).transpose()?.unwrap_or(tick);
            let lower = tick + 1 - row_count as u64;
            let prev = ds.events.last();
            require(
                (lower..=tick).contains(&t) && prev.is_none_or(|p| p.key.tick <= t),
                "P2 event outside commit or out of order",
            )?;
            let source = text(&e["source"])?;
            if instances {
                require(
                    probe_names.contains_key(source),
                    "Unknown instance event source",
                )?;
            }
            let priority = prev
                .filter(|p| p.key.tick == t)
                .map_or(0, |p| p.key.priority + 1);
            let time_s = if t == tick { time } else { t as f64 * dt };
            let key = EventKey {
                time_s,
                tick: t,
                microstep,
                priority,
                stable_id: source.into(),
                sequence: ds.events.len() as u64,
            };
            let mut state_changes = BTreeMap::new();
            for k in ["left", "right"] {
                state_changes.insert(
                    k.into(),
                    e.get(k).ok_or_else(|| bad("Missing event state"))?.clone(),
                );
            }
            ds.events.push(DiscreteEventRecord {
                key,
                source: source.into(),
                state_changes,
                ..Default::default()
            });
        }
    }
    if buck && snapshot["model"].get("templates").is_some() {
        // Resolve probe IDs and labels from the frozen graph, even in paused
        // previews. Never replace the original high-rate solver channels.
        let compiled = ddea_project::compile_coupled_buck(snapshot).map_err(project_error)?;
        for (instance, channel) in compiled.plan.instances.iter().zip(["vout", "duty"]) {
            // 开环时仅保留原生 duty 指令，未运行的 PI 没有输出探针。
            if channel == "duty" && compiled.fixed_duty.is_some() {
                continue;
            }
            let probe = &instance.probes[0];
            let mut descriptor = ds
                .find_signal(channel)
                .ok_or_else(|| bad("Missing Buck commit channel"))?
                .descriptor
                .clone();
            require(
                descriptor.unit == probe.unit && ds.find_signal(&probe.key).is_none(),
                "Conflicting Buck commit probe",
            )?;
            descriptor.id = probe.key.clone();
            descriptor.name = probe.name.clone();
            // The commit already contains the sampled capacitor voltage and
            // the resulting command. These are single values, not jump pairs.
            let samples = frames
                .iter()
                .map(|frame| {
                    Ok(WaveformSample {
                        time: number(&frame["time"])?,
                        value: number(&frame["values"][channel])?,
                        ..Default::default()
                    })
                })
                .collect::<Result<_>>()?;
            ds.signals.push(SignalSeries {
                descriptor,
                samples,
            });
        }
    }
    Ok(ds)
}

pub(super) fn load(out: &mut RunDirectoryResult, m: &Value, snapshot: &Value) -> Result<()> {
    let work = &snapshot["model"]["experiment"]["workload"];
    let kind = text(&work["kind"])?;
    let buck = kind == "buck-g1";
    out.manifest.workload = kind.into();
    out.manifest.engine_version = text(&m["engine"])?.into();
    let published = seq(&m["D"])?;
    let seen = seq(&m["lastSeen"])?;
    require(published <= seen, "Invalid P2 published prefix")?;
    out.manifest.published_prefix_seq = Some(published);
    if m.get("S").is_none() {
        return Err(bad("Missing P2 final sequence"));
    }
    if !m["S"].is_null() {
        require(seq(&m["S"])? == seen, "Invalid P2 final sequence")?;
        out.manifest.last_commit_seq = Some(seen);
        out.last_commit_s = Some(seen);
        out.s_known = true;
    }
    let dir = &out.run_dir;
    let frames = match out.manifest.status.as_str() {
        "completed" => match verify_record(dir, m, snapshot) {
            Ok(frames) => frames,
            Err(e) => {
                // Never switch to raw files after an identity, snapshot or metrics failure.
                let short = e
                    .downcast_ref::<ddea_project::Diagnostics>()
                    .is_some_and(|ds| ds.0.len() == 1 && ds.0[0].code == "record.incomplete");
                let d = project_error(e);
                if !short {
                    return Err(d);
                }
                out.diagnostics.push(d.into());
                Recorder::read_verified(dir)
            }
        },
        "failed" | "cancelled" => {
            require(
                !out.simulated
                    && matches!(
                        kind,
                        "buck-g1" | "stimulus" | "pi-samples" | "instance-samples"
                    )
                    && out.manifest.engine_version
                        == if buck { "buck-g1/1" } else { "sample-worker/1" }
                    && m["platform"] == "windows"
                    && m["executor"] == "worker"
                    && m["authorization"] == "builtin-only"
                    && (seen == 0
                        || (m["worker"]["workload"] == kind
                            && (!buck || m["worker"]["mode"] == work["mode"]))),
                "P2 workload or simulation identity mismatch",
            )?;
            Recorder::read_verified(dir)
        }
        _ => return Err(bad("Unknown P2 terminal status")),
    };
    let count = frames.len() as u64;
    require(
        count <= published,
        "P2 verified data exceeds published prefix",
    )?;
    out.dataset = decode(&frames, &out.manifest, snapshot)?;
    let waves = dir.join("waves");
    out.events_path = Some(dir.join("events.jsonl"));
    out.metrics_path = Some(dir.join("metrics.json"));
    out.has_waveforms = count > 0;
    out.verified_prefix_d = count;
    out.verified_wave_seq = count;
    out.verified_event_seq = count;
    out.indexed_seq = count;
    out.wave_gap_detected = count < published;
    let mut last = 0;
    while last < count {
        let idx = read_json(waves.join(format!("{}.index.json", out.verified_block_count + 1)))
            .map_err(|_| bad("P2 index changed during read"))?;
        let next = seq(&idx["last"])?;
        require(
            idx["first"] == last + 1 && next > last && next <= count,
            "P2 index changed during read",
        )?;
        last = next;
        out.verified_block_count += 1;
    }
    out.waves_dir = Some(waves);
    if out.wave_gap_detected {
        out.first_gap_block_seq = Some(out.verified_block_count + 1);
    }
    out.is_complete = out.manifest.status == "completed"
        && !out.diagnostics_truncated_tail
        && out.clean()
        && out.has_waveforms
        && out.last_commit_s == Some(count)
        && published == count;
    if buck && out.is_complete {
        let rms = number(&frames.last().unwrap()["onlineVoutRms"])?;
        out.recorded_metrics = Some(RecordedMetrics {
            schema_version: "1.0".into(),
            statistical_window: default_statistical_window(&out.dataset),
            signals: BTreeMap::from([(
                "vout".into(),
                SignalMetrics {
                    rms,
                    rms_only: true,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        });
    }
    if !buck {
        out.push(
            "info",
            "run.not_simulated",
            format!("{kind}: sampled data, not a circuit simulation"),
        );
    }
    Ok(())
}
