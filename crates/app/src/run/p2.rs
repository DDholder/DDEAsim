use super::*;
use ddea_record::{Recorder, verify_record_with};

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

/// 同一作业只遍历一次已发布的记录块。校验失败后不能跨过缺口继续追加。
pub struct LiveWaveformReader<'a> {
    frames: Box<dyn Iterator<Item = Value> + 'a>,
    snapshot: &'a Value,
    info: RunManifestInfo,
    cursor: DecodeCursor,
    failed: bool,
}

impl<'a> LiveWaveformReader<'a> {
    pub fn new(dir: &'a Path, snapshot: &'a Value, run_id: &str) -> Self {
        Self {
            frames: Box::new(Recorder::verified_frames(dir)),
            snapshot,
            info: RunManifestInfo {
                run_id: run_id.into(),
                workload: snapshot["model"]["experiment"]["workload"]["kind"]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                ..Default::default()
            },
            cursor: DecodeCursor::default(),
            failed: false,
        }
    }

    /// 暂停会独立发布完整快照。恢复后需要延续校验状态，但不重复下发暂停前的样本。
    pub fn read_after(&mut self, previous: u64, d: u64) -> Result<WaveformDataset> {
        require(
            previous >= self.cursor.frames && d > previous,
            "实时波形记录序号回退。",
        )?;
        if previous > self.cursor.frames {
            self.read_to(previous)?;
        }
        self.read_to(d)
    }

    fn read_to(&mut self, d: u64) -> Result<WaveformDataset> {
        require(
            !self.failed && d > self.cursor.frames,
            "实时波形记录未连续推进。",
        )?;
        self.failed = true;
        self.info.published_prefix_seq = Some(d);
        let count =
            usize::try_from(d - self.cursor.frames).map_err(|_| bad("实时波形记录过长。"))?;
        let mut read = 0;
        let frames = self.frames.by_ref().take(count).inspect(|_| read += 1);
        let batch = decode_at(frames, &self.info, self.snapshot, &mut self.cursor)?;
        require(read == count, "实时波形记录出现缺口。")?;
        self.cursor.frames = d;
        if let Some(event) = batch.events.last() {
            self.cursor.last_event = Some(event.clone());
        }
        self.failed = false;
        Ok(batch)
    }
}

#[derive(Default)]
struct DecodeCursor {
    frames: u64,
    last_event: Option<DiscreteEventRecord>,
    circuit: Option<Box<CircuitDecoder>>,
    control: Option<Box<ControlDecoder>>,
    dictionary: Value,
    observations: Option<ddea_project::VoltageObservations>,
}

impl DecodeCursor {
    fn event_offset(&self) -> u64 {
        self.last_event
            .as_ref()
            .map_or(0, |event| event.key.sequence + 1)
    }
}

struct CircuitDecoder {
    trace: ddea_record::CircuitTrace,
    channels: WaveformDataset,
    gates: BTreeMap<String, std::sync::Arc<crate::CircuitGate>>,
    sides: Vec<SampleSide>,
    joint: bool,
    last_time: f64,
}

/// 暂停前缀和最终重放按冻结的通道目录解码。末次采样可早于下一个整周期。
fn circuit_decoder(info: &RunManifestInfo, snapshot: &Value) -> Result<CircuitDecoder> {
    let worker = ddea_record::circuit_worker(snapshot).map_err(project_error)?;
    let trace = ddea_record::CircuitTrace::new(snapshot, &worker).map_err(project_error)?;
    let plan = ddea_project::circuit_plan(snapshot).map_err(project_error)?;
    let gates = crate::short_window::circuit_gates(&plan);
    let joint = plan.get("coupling").is_some();
    let period = number(&worker["samplePeriod"])?;
    let mut ds = WaveformDataset {
        fixture_id: info.run_id.clone(),
        timescale: Timescale {
            tick_seconds: if joint { 1e-12 } else { period },
            ..Default::default()
        },
        ..Default::default()
    };
    let mut sides = Vec::new();
    for channel in worker["channels"]
        .as_array()
        .ok_or_else(|| bad("缺少电路通道目录。"))?
    {
        let id = text(&channel["id"])?;
        let unit = text(&channel["unit"])?;
        let (quantity, kind) = match unit {
            "V" => (SignalQuantity::Voltage, "analog"),
            "A" => (SignalQuantity::Current, "analog"),
            "W" => (SignalQuantity::Power, "analog"),
            "J" => (SignalQuantity::Energy, "analog"),
            "1" if channel["kind"] == "gate" => (SignalQuantity::Logic, "discrete"),
            "1" => (SignalQuantity::Dimensionless, "discrete"),
            "Hz" if channel["kind"] == "control" => (SignalQuantity::Frequency, "discrete"),
            "s" if channel["kind"] == "control" => (SignalQuantity::Time, "discrete"),
            _ if channel["kind"] == "control" => (SignalQuantity::Other, "discrete"),
            _ => return Err(bad("电路通道的物理单位无效。")),
        };
        let kind = if channel["kind"] == "control" {
            "discrete"
        } else {
            kind
        };
        sides.push(match text(&channel["side"])? {
            "left" => SampleSide::Left,
            "right" => SampleSide::Right,
            "continuous" => SampleSide::Continuous,
            _ => return Err(bad("电路通道的采样侧无效。")),
        });
        ds.signals.push(SignalSeries {
            descriptor: SignalDescriptor {
                id: id.into(),
                name: channel["name"].as_str().unwrap_or(id).into(),
                quantity,
                kind: kind.into(),
                unit: unit.into(),
            },
            samples: Vec::new(),
        });
    }
    Ok(CircuitDecoder {
        trace,
        channels: ds,
        gates,
        sides,
        joint,
        last_time: 0.,
    })
}

fn decode_circuit(
    frames: impl Iterator<Item = Value>,
    info: &RunManifestInfo,
    snapshot: &Value,
    cursor: &mut DecodeCursor,
) -> Result<WaveformDataset> {
    if cursor.circuit.is_none() {
        cursor.circuit = Some(Box::new(circuit_decoder(info, snapshot)?));
    }
    let event_offset = cursor.event_offset();
    let decoder = cursor.circuit.as_mut().unwrap();
    let mut ds = decoder.channels.clone();
    let joint = decoder.joint;
    let wired = snapshot["model"]["experiment"]["wiringVersion"] == 2;
    let mut last_time = decoder.last_time;
    for (tick, frame) in (cursor.frames..).zip(frames) {
        decoder.trace.observe(&frame).map_err(project_error)?;
        let time = number(&frame["time"])?;
        for (signal, &side) in ds.signals.iter_mut().zip(&decoder.sides) {
            signal.samples.push(WaveformSample {
                time,
                value: number(&frame["values"][&signal.descriptor.id])?,
                side,
            });
        }
        for event in frame["events"].as_array().into_iter().flatten() {
            let source = text(&event["source"])?;
            // 记录层已校验区间和顺序，只消除整周期边界上的浮点舍入误差。
            let time_s = number(&event["eventTime"])?.clamp(last_time, time);
            last_time = time_s;
            let event_tick = if joint {
                event["tick"]
                    .as_u64()
                    .unwrap_or_else(|| (time_s * 1e12).round() as u64)
            } else {
                tick
            };
            let microstep = event["microstep"].as_u64().unwrap_or(0) as u32;
            let priority = ds
                .events
                .last()
                .or(cursor.last_event.as_ref())
                .filter(|e| {
                    if !joint {
                        return e.key.time_s == time_s;
                    }
                    // 控制拍从整数皮秒换算，门极可能取记录网格的浮点秒。
                    // 仅同一微步内延续顺序。保留物理时间，不能将邻近自然根并入控制拍。
                    e.key.tick == event_tick
                        && e.key.microstep == microstep
                        && (e.key.time_s == time_s
                            || (!matches!(event["kind"].as_str(), Some("root" | "protection"))
                                && !matches!(
                                    e.state_changes.get("kind").and_then(Value::as_str),
                                    Some("root" | "protection")
                                )
                                && (e.key.time_s - time_s).abs() <= 32. * f64::EPSILON * time_s))
                })
                .map_or(0, |e| e.key.priority + 1);
            ds.events.push(DiscreteEventRecord {
                circuit_gate: decoder.gates.get(source).cloned(),
                key: EventKey {
                    time_s,
                    tick: event_tick,
                    microstep,
                    priority,
                    stable_id: source.into(),
                    sequence: event_offset + ds.events.len() as u64,
                },
                source: source.into(),
                state_changes: if joint || wired {
                    event
                        .as_object()
                        .unwrap()
                        .iter()
                        .filter(|(key, _)| !matches!(key.as_str(), "source" | "eventTime"))
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect()
                } else {
                    BTreeMap::from([
                        ("left".into(), event["left"].clone()),
                        ("right".into(), event["right"].clone()),
                    ])
                },
                ..Default::default()
            });
        }
        last_time = time;
    }
    decoder.last_time = last_time;
    Ok(ds)
}

struct ControlDecoder {
    trace: ddea_record::control::Trace,
    channels: WaveformDataset,
}

/// 输出样点和控制事件分别解码，记录间隔大于任务周期时保留全部内部触发。
fn control_decoder(
    info: &RunManifestInfo,
    snapshot: &Value,
    historical: Option<&Value>,
) -> Result<ControlDecoder> {
    let current;
    let worker = if let Some(recorded) = historical {
        recorded
    } else {
        current = ddea_record::control::worker(snapshot).map_err(project_error)?;
        &current
    };
    let trace = if historical.is_some() {
        ddea_record::control::Trace::from_record(snapshot, worker)
    } else {
        ddea_record::control::Trace::new(snapshot, worker)
    }
    .map_err(project_error)?;
    let mut dataset = WaveformDataset {
        fixture_id: info.run_id.clone(),
        timescale: Timescale {
            tick_seconds: 1e-12,
            ..Default::default()
        },
        ..Default::default()
    };
    for channel in worker["channels"]
        .as_array()
        .ok_or_else(|| bad("独立控制缺少通道目录。"))?
    {
        let id = text(&channel["id"])?;
        let unit = text(&channel["unit"])?;
        let quantity = match unit {
            "V" => SignalQuantity::Voltage,
            "A" => SignalQuantity::Current,
            "s" => SignalQuantity::Time,
            "Hz" => SignalQuantity::Frequency,
            "1" => SignalQuantity::Dimensionless,
            _ => SignalQuantity::Other,
        };
        dataset.signals.push(SignalSeries {
            descriptor: SignalDescriptor {
                id: id.into(),
                name: channel["name"].as_str().unwrap_or(id).into(),
                quantity,
                kind: "discrete".into(),
                unit: unit.into(),
            },
            samples: Vec::new(),
        });
    }
    Ok(ControlDecoder {
        trace,
        channels: dataset,
    })
}

fn decode_control(
    frames: impl Iterator<Item = Value>,
    info: &RunManifestInfo,
    snapshot: &Value,
    cursor: &mut DecodeCursor,
) -> Result<WaveformDataset> {
    if cursor.control.is_none() {
        cursor.control = Some(Box::new(control_decoder(info, snapshot, None)?));
    }
    let event_offset = cursor.event_offset();
    let decoder = cursor.control.as_mut().unwrap();
    let mut dataset = decoder.channels.clone();
    for frame in frames {
        decoder.trace.observe(&frame).map_err(project_error)?;
        let time = number(&frame["time"])?;
        for signal in &mut dataset.signals {
            signal.samples.push(WaveformSample {
                time,
                side: SampleSide::Right,
                value: number(&frame["values"][&signal.descriptor.id])?,
            });
        }
        for event in frame["events"].as_array().into_iter().flatten() {
            let source = text(&event["source"])?;
            let tick = seq(&event["tick"])?;
            let microstep =
                u32::try_from(seq(&event["microstep"])?).map_err(|_| bad("微步序号越界。"))?;
            let priority = dataset
                .events
                .last()
                .or(cursor.last_event.as_ref())
                .filter(|e| e.key.tick == tick && e.key.microstep == microstep)
                .map_or(0, |e| e.key.priority + 1);
            dataset.events.push(DiscreteEventRecord {
                key: EventKey {
                    time_s: number(&event["eventTime"])?,
                    tick,
                    microstep,
                    priority,
                    stable_id: source.into(),
                    sequence: event_offset + dataset.events.len() as u64,
                },
                source: source.into(),
                state_changes: [
                    "left",
                    "right",
                    "clockId",
                    "sequence",
                    "tick",
                    "microstep",
                    "inputs",
                    "state",
                ]
                .into_iter()
                .map(|k| (k.into(), event[k].clone()))
                .collect(),
                ..Default::default()
            });
        }
    }
    Ok(dataset)
}

/// 初始帧只有一个采样，随后每帧一个开关周期，末帧允许截断。按帧记录的信号不插值。
pub(crate) fn decode(
    frames: impl Iterator<Item = Value>,
    info: &RunManifestInfo,
    snapshot: &Value,
) -> Result<WaveformDataset> {
    decode_at(frames, info, snapshot, &mut DecodeCursor::default())
}

fn decode_at(
    frames: impl Iterator<Item = Value>,
    info: &RunManifestInfo,
    snapshot: &Value,
    cursor: &mut DecodeCursor,
) -> Result<WaveformDataset> {
    if info.workload == "circuit-l1" {
        return decode_circuit(frames, info, snapshot, cursor);
    }
    if info.workload == "control-unified" {
        return decode_control(frames, info, snapshot, cursor);
    }
    let buck = info.workload == "buck-g1";
    let pi = info.workload == "pi-samples";
    let instances = info.workload == "instance-samples";
    let timing = if buck {
        Some(ddea_project::BuckTiming::from_model(&snapshot["model"]).map_err(project_error)?)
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
    let mut frames = frames.peekable();
    let Some(first) = frames.peek() else {
        return Ok(ds);
    };
    if cursor.frames == 0 {
        cursor.dictionary = first["units"].clone();
        cursor.observations = first
            .get("voltageObservations")
            .map(|request| ddea_project::VoltageObservations::parse(request, &snapshot["model"]))
            .transpose()
            .map_err(project_error)?;
    }
    let dictionary = &cursor.dictionary;
    let units = dictionary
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
    let has_vge = buck && units.contains_key("vge");
    if has_vge {
        require(dictionary["vge"] == "V", "栅射电压的单位必须为 V")?;
    }
    let mut trace = vec![0; if has_vge { 4 } else { 3 }];
    let mut periodic = Vec::new();
    let published = info.published_prefix_seq.unwrap_or_default();
    let row_offset = timing
        .filter(|_| cursor.frames > 0)
        .map_or(0, |t| 1 + t.tick(cursor.frames) as usize);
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
        let kind = if has_vge && id == "vge" {
            "discrete"
        } else if unit != "1" {
            "analog"
        } else if quantity == SignalQuantity::Register {
            "register"
        } else {
            "discrete"
        };
        let name = if has_vge && id == "vge" {
            "栅射电压 VGE".into()
        } else if has_vge && id == "gate" {
            "开通指令".into()
        } else if buck {
            id.clone()
        } else if let Some(label) = probe_names.get(id) {
            format!("{id}: {label} ({}, not simulated)", info.workload)
        } else {
            format!("{id} ({}, not simulated)", info.workload)
        };
        let n = if let Some(timing) = timing
            && let Some(k) = ["vout", "iL", "gate", "vge"]
                .iter()
                .position(|&name| id == name)
        {
            trace[k] = idx;
            1 + timing.tick(published) as usize - row_offset
        } else {
            periodic.push((idx, id.clone()));
            published.min(4096) as usize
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
    if buck && snapshot["model"].get("templates").is_some() {
        // 探针按提交时刻取值，和原始高频通道一起单遍解码，不能替换原始通道。
        let compiled = ddea_project::compile_coupled_buck(snapshot).map_err(project_error)?;
        for (instance, channel) in compiled.plan.instances.iter().zip(["vout", "duty"]) {
            // 开环时仅保留原生 duty 指令，未运行的 PI 没有输出探针。
            if channel == "duty"
                && (compiled.fixed_duty.is_some() || compiled.duty_source.is_some())
            {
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
            periodic.push((ds.signals.len(), channel.into()));
            ds.signals.push(SignalSeries {
                descriptor,
                samples: Vec::with_capacity(published.min(4096) as usize),
            });
        }
    }
    let observations = cursor.observations.as_ref();
    let observation_start = ds.signals.len();
    if let Some(plan) = observations {
        for pair in &plan.pairs {
            let id = pair.channel();
            require(ds.find_signal(&id).is_none(), "电压观测通道重复。")?;
            ds.signals.push(SignalSeries {
                descriptor: SignalDescriptor {
                    id,
                    name: format!("电压 {} − {}", pair.p, pair.n),
                    quantity: SignalQuantity::Voltage,
                    kind: "analog".into(),
                    unit: "V".into(),
                },
                samples: Vec::new(),
            });
        }
    }
    for (i, frame) in (cursor.frames..).zip(frames) {
        let values = &frame["values"];
        let time = number(&frame["time"])?;
        let seq_no = i + 1;
        require(
            timing.is_none_or(|b| seq_no <= b.commits()),
            "Buck 帧数超过实验停止时间",
        )?;
        let tick = timing.map_or(i, |b| b.tick(seq_no));
        let row_count = timing.map_or(1, |b| b.rows(seq_no));
        let expected = tick as f64 * dt;
        require(
            (time - expected).abs() <= 1e-12 * expected,
            "P2 frame clock mismatch",
        )?;
        require(
            frame["units"] == *dictionary
                && values.as_object().is_some_and(|v| v.len() == units.len()),
            "P2 channels changed",
        )?;
        for (idx, channel) in &periodic {
            let s = &mut ds.signals[*idx];
            let value = number(&values[channel])?;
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
            require(
                (i == 0 || frame.get("voltageObservations").is_none())
                    && match observations {
                        Some(plan) => plan.valid_rows(&frame, row_count),
                        None => frame.get("voltageTrace").is_none(),
                    },
                "电压观测计划变化或轨迹不完整。",
            )?;
            for (row_index, row) in rows.iter().enumerate() {
                require(
                    row.as_array().is_some_and(|r| r.len() == trace.len() + 1),
                    "Invalid Buck trace row",
                )?;
                let time = number(&row[0])?;
                let expected = (row_offset + ds.signals[trace[0]].samples.len()) as f64 * dt;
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
                if let Some(plan) = observations {
                    for col in 0..plan.pairs.len() {
                        ds.signals[observation_start + col]
                            .samples
                            .push(WaveformSample {
                                time,
                                value: number(&frame["voltageTrace"][row_index][col])?,
                                ..Default::default()
                            });
                    }
                }
            }
            for &idx in &trace {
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
            let prev = ds.events.last().or(cursor.last_event.as_ref());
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
                sequence: cursor.event_offset() + ds.events.len() as u64,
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
    // 旧耦合记录只含 0/1 门极。只按旧模型的默认电压还原；新记录必须取自第五列，
    // 否则低于阈值时会把非零栅压误报为零。仅保留跳变两侧，避免长记录复制千万点。
    if buck && !has_vge && snapshot["model"].get("templates").is_some() {
        let gate = &ds.signals[trace[2]].samples;
        let mut samples = Vec::new();
        for (i, sample) in gate.iter().enumerate() {
            if i == 0
                || i + 1 == gate.len()
                || gate[i - 1].value != sample.value
                || gate[i + 1].value != sample.value
            {
                samples.push(WaveformSample {
                    time: sample.time,
                    value: sample.value * 15.,
                    ..Default::default()
                });
            }
        }
        ds.signals.push(SignalSeries {
            descriptor: SignalDescriptor {
                id: "vge".into(),
                name: "栅射电压 VGE（旧模型按 15 V 换算）".into(),
                quantity: SignalQuantity::Voltage,
                kind: "discrete".into(),
                unit: "V".into(),
            },
            samples,
        });
    }
    Ok(ds)
}

#[test]
fn voltage_trace_decode_requires_complete_synchronous_values() {
    let info = RunManifestInfo {
        workload: "buck-g1".into(),
        published_prefix_seq: Some(1),
        ..Default::default()
    };
    let snapshot = serde_json::json!({ "model": {
        "kind":"circuit","components":[{"p":"sw","n":"out"}],
        "experiment":{"workload":{"kind":"buck-g1"},"endTime":1e-5,"switchFrequency":100000}
    }});
    let mut frame = serde_json::json!({
        "s":1,"time":0.0,"microstep":0,"events":[],
        "values":{"vout":12.0,"iL":1.0,"gate":0,"duty":0.5},
        "units":{"vout":"V","iL":"A","gate":"1","duty":"1"},
        "trace":[[0.0,12.0,1.0,0]],
        "voltageObservations":{"version":1,"pairs":[{"p":"sw","n":"out"}]},
        "voltageTrace":[[-12.2]]
    });
    let data = decode(std::iter::once(frame.clone()), &info, &snapshot).unwrap();
    let measured = data.find_signal(r#"V["sw","out"]"#).unwrap();
    assert_eq!(measured.descriptor.unit, "V");
    assert_eq!(measured.samples[0].value, -12.2);
    assert_eq!(
        measured.samples[0].time,
        data.find_signal("vout").unwrap().samples[0].time
    );
    for rows in [
        serde_json::json!([]),
        serde_json::json!([[null]]),
        serde_json::json!([[1., 2.]]),
    ] {
        frame["voltageTrace"] = rows;
        assert!(decode(std::iter::once(frame.clone()), &info, &snapshot).is_err());
    }
}

pub(super) fn load(out: &mut RunDirectoryResult, m: &Value, snapshot: &Value) -> Result<()> {
    let work = &snapshot["model"]["experiment"]["workload"];
    let kind = text(&work["kind"])?;
    let buck = kind == "buck-g1";
    let circuit = kind == "circuit-l1";
    let control = kind == "control-unified";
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
    let decode_frames = |frames: &mut dyn Iterator<Item = Value>| {
        let mut count = 0;
        let mut rms = None;
        let tracked = frames.inspect(|frame| {
            count += 1;
            rms = frame["onlineVoutRms"].as_f64();
        });
        let mut cursor = DecodeCursor::default();
        if control && !m["worker"].is_null() {
            cursor.control = Some(Box::new(control_decoder(
                &out.manifest,
                snapshot,
                Some(&m["worker"]),
            )?));
        }
        decode_at(tracked, &out.manifest, snapshot, &mut cursor)
            .map(|dataset| (dataset, count, rms))
    };
    let (dataset, count, rms) = match out.manifest.status.as_str() {
        "completed" => match verify_record_with(dir, m, snapshot, decode_frames) {
            Ok(decoded) => decoded?,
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
                decode_frames(&mut Recorder::verified_frames(dir))?
            }
        },
        "failed" | "cancelled" => {
            if circuit && (seen != 0 || !m["worker"].is_null()) {
                ddea_record::CircuitTrace::new(snapshot, &m["worker"]).map_err(project_error)?;
            }
            if control && (seen != 0 || !m["worker"].is_null()) {
                ddea_record::control::Trace::from_record(snapshot, &m["worker"])
                    .map_err(project_error)?;
            }
            require(
                !out.simulated
                    && matches!(
                        kind,
                        "buck-g1"
                            | "stimulus"
                            | "pi-samples"
                            | "instance-samples"
                            | "circuit-l1"
                            | "control-unified"
                    )
                    && out.manifest.engine_version
                        == if circuit {
                            "circuit-l1/1"
                        } else if control {
                            "control-unified/1"
                        } else if buck {
                            "buck-g1/1"
                        } else {
                            "sample-worker/1"
                        }
                    && m["platform"] == "windows"
                    && m["executor"] == "worker"
                    && m["authorization"] == "builtin-only"
                    && (seen == 0
                        || (m["worker"]["workload"] == kind
                            && (!buck || m["worker"]["mode"] == work["mode"]))),
                "P2 workload or simulation identity mismatch",
            )?;
            decode_frames(&mut Recorder::verified_frames(dir))?
        }
        _ => return Err(bad("Unknown P2 terminal status")),
    };
    require(
        count <= published,
        "P2 verified data exceeds published prefix",
    )?;
    out.dataset = dataset;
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
        let rms = rms.ok_or_else(|| bad("缺少 Buck 在线有效值"))?;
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
    if !buck && !circuit && !control {
        out.push(
            "info",
            "run.not_simulated",
            format!("{kind}: sampled data, not a circuit simulation"),
        );
    }
    Ok(())
}

#[cfg(test)]
mod circuit_window_tests {
    use super::*;
    use crate::{ShortWindowSpec, preview_short_window, run_short_window_l2};
    use serde_json::json;

    #[test]
    fn incremental_preview_preserves_circuit_events_and_resume_boundary() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pcb/parasitics");
        let (_, snapshot) = ddea_project::prepare_entry(base.join("eka-l1.ddec")).unwrap();
        let frames = ddea_project::read_json(base.join("eka-commits.json")).unwrap();
        let frames = frames.as_array().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut writer = Recorder::new(dir.path(), 2, 2).unwrap();
        let mut live = LiveWaveformReader::new(dir.path(), &snapshot, "电路");
        for frame in &frames[..2] {
            writer.push(frame.clone()).unwrap();
        }
        writer.flush().unwrap();
        let mut first = live.read_after(0, 2).unwrap();
        for frame in &frames[2..] {
            writer.push(frame.clone()).unwrap();
        }
        writer.flush().unwrap();
        let last = frames.len() as u64;
        let tail = live.read_after(2, last).unwrap();
        for (channel, next) in first.signals.iter_mut().zip(tail.signals) {
            channel.samples.extend(next.samples);
        }
        first.events.extend(tail.events);
        let full =
            crate::load_live_run_prefix(dir.path(), &snapshot, "电路", "paused", Some(last), last);
        assert!(full.ok);
        assert_eq!(json!(first), json!(full.dataset));
        let mut resumed = LiveWaveformReader::new(dir.path(), &snapshot, "电路");
        let suffix = resumed.read_after(2, last).unwrap();
        assert_eq!(suffix.signals[0].samples, first.signals[0].samples[2..]);
        assert_eq!(suffix.events[0].key.sequence, 1);
        assert!(resumed.read_after(2, last).is_err());
        assert!(resumed.read_after(last, last + 1).is_err());
    }

    #[test]
    fn incremental_preview_preserves_buck_trace_and_voltage_observations() {
        let snapshot = json!({"model":{
            "kind":"circuit","components":[{"p":"sw","n":"out"}],
            "experiment":{"workload":{"kind":"buck-g1"},"endTime":2e-5,"switchFrequency":100000}
        }});
        let timing = ddea_project::BuckTiming::from_model(&snapshot["model"]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut writer = Recorder::new(dir.path(), 1, 2).unwrap();
        for s in 1..=timing.commits() {
            let end = timing.tick(s);
            let begin = end + 1 - timing.rows(s) as u64;
            let time = |tick| tick as f64 * ddea_project::BuckTiming::TICK_SECONDS;
            let mut frame = json!({
                "s":s,"time":time(end),"microstep":0,"events":[],
                "values":{"vout":12.0,"iL":1.0,"gate":0,"duty":0.5},
                "units":{"vout":"V","iL":"A","gate":"1","duty":"1"},
                "trace":(begin..=end).map(|t| json!([time(t),12.0,1.0,0])).collect::<Vec<_>>(),
                "voltageTrace":(begin..=end).map(|t| json!([-(t as f64)])).collect::<Vec<_>>()
            });
            if s == 1 {
                frame["voltageObservations"] = json!({"version":1,"pairs":[{"p":"sw","n":"out"}]});
            }
            writer.push(frame).unwrap();
        }
        writer.flush().unwrap();
        let mut live = LiveWaveformReader::new(dir.path(), &snapshot, "变换器");
        let start = live.read_after(0, 1).unwrap();
        let rest = live.read_after(1, timing.commits()).unwrap();
        assert_eq!(start.find_signal("gate").unwrap().samples.len(), 1);
        let values = &rest.find_signal(r#"V["sw","out"]"#).unwrap().samples;
        assert_eq!(values.len(), timing.end() as usize);
        assert_eq!(values[0].value, -1.);
        assert_eq!(values.last().unwrap().value, -(timing.end() as f64));
        assert_eq!(rest.find_signal("duty").unwrap().samples.len(), 2);
    }

    fn source() -> (WaveformDataset, Value, ShortWindowSpec) {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pcb/parasitics");
        let (_, snapshot) = ddea_project::prepare_entry(base.join("eka-l1.ddec")).unwrap();
        let frames: Vec<Value> = ddea_project::read_json(base.join("eka-commits.json"))
            .unwrap()
            .as_array()
            .unwrap()
            .clone();
        let ds = decode_circuit(
            frames.into_iter(),
            &RunManifestInfo::default(),
            &snapshot,
            &mut DecodeCursor::default(),
        )
        .unwrap();
        let plan = ddea_project::circuit_plan(&snapshot).unwrap();
        let spec = serde_json::from_value(
            json!({"gateSignalId":"G[\"hi\"]","modelId":"Q101","startTime":0.,"endTime":4.5e-6}),
        )
        .unwrap();
        (ds, plan, spec)
    }

    #[test]
    fn circuit_window_uses_physical_device_edges_and_rejects_command_and_voltage()
    -> anyhow::Result<()> {
        let document = json!({"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit",
            "projectId":"window","ports":[],"components":[
             {"type":"Voltage","id":"supply","p":"in","n":"0","value":24.},
             {"type":"Voltage","id":"pwm","p":"src","n":"sw","pwmDrive":"pwm","value":15.},
             {"type":"R","id":"Rg","p":"src","n":"g","value":10.},
             {"type":"C","id":"Cg","p":"g","n":"sw","value":1e-8},
             {"type":"Switch","id":"Q1","p":"in","n":"sw","gate":"g"},
             {"type":"Diode","id":"D1","p":"0","n":"sw"},
             {"type":"L","id":"L1","p":"sw","n":"out","value":1e-3,"initialCurrent":4.},
             {"type":"Voltage","id":"load","p":"out","n":"0","value":12.}
            ],"experiment":{"wiringVersion":2,"workload":{"kind":"circuit-l1"},"seed":1,"toolchain":"DDEAsim",
               "endTime":2e-6,"samplePeriod":1e-6,"maxStep":5e-8,
               "controls":[{"id":"duty","type":"Constant","value":0.5}],
               "drives":[{"id":"pwm","frequency":1e6,"control":"duty"}]}});
        let (root, snapshot) = ddea_project::prepare_input(&ddea_project::Project {
            source: "window.ddec".into(),
            document,
        })?;
        let (mut run, plan) = ddea_compiler::CircuitRun::start(&snapshot, &root)?;
        let worker = ddea_record::circuit_worker(&snapshot)?;
        let mut trace = ddea_record::CircuitTrace::new(&snapshot, &worker)?;
        let frames = (0..plan["samples"].as_u64().unwrap())
            .map(|_| trace.observe_sample(run.step()?))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let ds = decode_circuit(
            frames.into_iter(),
            &RunManifestInfo::default(),
            &snapshot,
            &mut DecodeCursor::default(),
        )
        .unwrap();
        let mut spec: ShortWindowSpec = serde_json::from_value(json!({
            "gateSignalId":"G[\"Q1\"]","modelId":"Q1","startTime":0.,"endTime":2e-6
        }))?;
        let window = preview_short_window(&ds, &spec).unwrap();
        assert_eq!(window.gate_transitions.len(), 4);
        assert!((window.gate_transitions[0].time - 1e-7 * 1.5_f64.ln()).abs() < 1e-9);
        assert_eq!(window.initial_bus_voltage_v, 24.);
        assert!((window.initial_current_a - 4.).abs() < 1e-8);
        assert!(
            run_short_window_l2(&ds, &spec, None, None)
                .unwrap()
                .open_loop_replay
        );
        spec.model_id = None;
        for invalid in [r#"G["pwm"]"#, r#"V["g","0"]"#, r#"D["pwm"]"#] {
            spec.gate_signal_id = invalid.into();
            assert!(preview_short_window(&ds, &spec).is_err());
        }
        Ok(())
    }

    #[test]
    fn circuit_window_uses_committed_edges_and_frozen_terminals() {
        let (mut ds, _, mut spec) = source();
        let baseline = preview_short_window(&ds, &spec).unwrap();
        assert_eq!(
            (baseline.initial_bus_voltage_v, baseline.initial_current_a),
            (24., 4.)
        );
        assert_eq!(baseline.initial_gate_level, 0);
        assert!(baseline.gate_transitions.iter().all(|g| g.side_preserved));
        assert_eq!(
            baseline
                .gate_transitions
                .iter()
                .map(|g| g.time)
                .collect::<Vec<_>>(),
            [0., 2e-6, 4e-6]
        );
        let serialized = serde_json::to_value(&ds).unwrap();
        assert!(serialized["events"][0].get("circuitGate").is_none());
        let result = run_short_window_l2(&ds, &spec, None, None).unwrap();
        assert!(
            result.open_loop_replay && result.metrics.e_on_j > 0. && result.metrics.e_off_j > 0.
        );
        assert_eq!(serialized, serde_json::to_value(&ds).unwrap());
        // 两个采样点门极均为 1，期间两次跳变必须保留，不能从采样点推算。
        for s in &mut ds.signals {
            let end = s.samples.last().unwrap().time;
            s.samples.retain(|v| v.time == 0. || v.time == end);
        }
        assert_eq!(preview_short_window(&ds, &spec).unwrap(), baseline);
        spec.start_time = 2e-6;
        let start = preview_short_window(&ds, &spec).unwrap();
        assert_eq!(start.initial_gate_level, 1);
        assert_eq!(start.gate_transitions[0].time, 2e-6);
        assert_eq!(start.gate_transitions[0].from_level, 1);
        assert_eq!(start.gate_transitions[0].to_level, 0);
    }

    #[test]
    fn circuit_window_refuses_ambiguous_topology_or_unverified_history() {
        let (mut ds, mut plan, mut spec) = source();
        spec.model_id = Some("Q102".into());
        assert!(preview_short_window(&ds, &spec).is_err());
        spec.model_id = Some("Q101".into());
        plan["components"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"L2","type":"L","p":"sw","n":"other"}));
        let bindings = crate::short_window::circuit_gates(&plan);
        for event in &mut ds.events {
            event.circuit_gate = bindings.get(&event.source).cloned();
        }
        assert!(preview_short_window(&ds, &spec).is_err());
        spec.bus_voltage_signal_id = Some("V[\"in\",\"0\"]".into());
        spec.inductor_current_signal_id = Some("I[\"L1\"]".into());
        assert!(preview_short_window(&ds, &spec).is_ok());
        ds.events[0].state_changes.insert("left".into(), json!(1));
        assert!(preview_short_window(&ds, &spec).is_err());
    }
}
