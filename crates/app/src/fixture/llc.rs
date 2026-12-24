//! Import the accepted-step window, not a reconstruction from requested Hz.
//! The electrical samples are continuous. The two gate levels explicitly carry
//! both sides of each edge; clamp denotes the interval that just ended.
use super::*;
use SignalQuantity::*;

#[derive(Deserialize)]
struct Row {
    time_s: f64,
    frequency_hz: f64,
    high: u8,
    low: u8,
    high_left: u8,
    low_left: u8,
    clamp: i8,
    switch_v: f64,
    primary_v: f64,
    ir_a: f64,
    im_a: f64,
    vds_high_v: f64,
    vds_low_v: f64,
}

fn series(id: &str, name: &str, quantity: SignalQuantity, unit: &str) -> SignalSeries {
    let kind = match quantity {
        Logic | Frequency | Dimensionless => "discrete",
        _ => "analog",
    };
    SignalSeries {
        descriptor: SignalDescriptor {
            id: id.into(),
            name: name.into(),
            quantity,
            kind: kind.into(),
            unit: unit.into(),
        },
        samples: vec![],
    }
}

fn push(s: &mut SignalSeries, time: f64, left: f64, right: f64) {
    if left == right {
        s.samples.push(WaveformSample {
            time,
            value: right,
            side: SampleSide::Continuous,
        });
    } else {
        s.samples.push(WaveformSample {
            time,
            value: left,
            side: SampleSide::Left,
        });
        s.samples.push(WaveformSample {
            time,
            value: right,
            side: SampleSide::Right,
        });
    }
}

pub(super) fn decode(doc: &Value) -> Result<WaveformDataset> {
    let tick_seconds = doc["tick_s"]
        .as_f64()
        .filter(|v| *v > 0.)
        .ok_or_else(|| invalid("timescale.tick_seconds", "/tick_s"))?;
    let rows = doc["waveform"]
        .as_array()
        .filter(|r| r.len() >= 2)
        .ok_or_else(|| invalid("samples.empty", "/waveform"))?;
    let mut ds = WaveformDataset {
        fixture_id: "llc_pfm_synthetic".into(),
        timescale: Timescale {
            tick_seconds,
            ..Default::default()
        },
        signals: vec![
            series("switch_v", "开关节点", Voltage, "V"),
            series("ir_a", "谐振电流", Current, "A"),
            series("vds_high_v", "高管 Vds", Voltage, "V"),
            series("vds_low_v", "低管 Vds", Voltage, "V"),
            series("primary_v", "变压器原边", Voltage, "V"),
            series("im_a", "励磁电流", Current, "A"),
            series("high", "高管门极", Logic, "1"),
            series("low", "低管门极", Logic, "1"),
            series("frequency_hz", "实际装载频率", Frequency, "Hz"),
            series("clamp", "钳位（高 +1 / 低 −1）", Dimensionless, "1"),
        ],
        ..Default::default()
    };
    let mut prev: Option<Row> = None;
    for (i, raw) in rows.iter().enumerate() {
        let err = |code| invalid(code, &format!("/waveform/{i}"));
        let r = Row::deserialize(raw).map_err(|_| err("llc.sample"))?;
        let t = r.time_s;
        if t < 0. || prev.as_ref().is_some_and(|p| t <= p.time_s) {
            return Err(err("sample.order"));
        }
        if !(-1..=1).contains(&r.clamp)
            || r.frequency_hz <= 0.
            || r.high as u16 + r.low as u16 > 1
            || r.high_left as u16 + r.low_left as u16 > 1
            || prev
                .as_ref()
                .is_some_and(|p| (p.high, p.low) != (r.high_left, r.low_left))
        {
            return Err(err("llc.drive"));
        }
        let freq_left = prev.as_ref().map_or(r.frequency_hz, |p| p.frequency_hz);
        for (s, v) in ds.signals.iter_mut().zip([
            r.switch_v,
            r.ir_a,
            r.vds_high_v,
            r.vds_low_v,
            r.primary_v,
            r.im_a,
        ]) {
            push(s, t, v, v);
        }
        for (s, (left, right)) in ds.signals[6..9].iter_mut().zip([
            (r.high_left as f64, r.high as f64),
            (r.low_left as f64, r.low as f64),
            (freq_left, r.frequency_hz),
        ]) {
            push(s, t, left, right);
            if left != right {
                let tick = (t / tick_seconds).round();
                if !tick.is_finite()
                    || tick >= u64::MAX as f64
                    || (t - tick * tick_seconds).abs() > tick_seconds * 1e-4
                {
                    return Err(err("llc.edge_tick"));
                }
                let source = s.descriptor.id.clone();
                ds.events.push(DiscreteEventRecord {
                    key: EventKey {
                        time_s: t,
                        tick: tick as u64,
                        stable_id: source.clone(),
                        sequence: ds.events.len() as u64,
                        ..Default::default()
                    },
                    source,
                    state_changes: [("left".into(), json!(left)), ("right".into(), json!(right))]
                        .into(),
                    ..Default::default()
                });
            }
        }
        // The next accepted interval supplies the right side of the previous
        // endpoint. Do not delay a natural commutation by one adaptive step.
        if let Some(p) = prev {
            push(&mut ds.signals[9], p.time_s, p.clamp as f64, r.clamp as f64);
        }
        prev = Some(r);
    }
    let last = prev.unwrap();
    push(
        &mut ds.signals[9],
        last.time_s,
        last.clamp as f64,
        last.clamp as f64,
    );
    ds.events
        .sort_by(|a, b| compare_same_timescale(&a.key, &b.key));
    validate_waveform_dataset(&ds)?;
    Ok(ds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> Value {
        let first = json!({"time_s":1e-6,"frequency_hz":100000.,"high":1,"high_left":0,"low":0,"low_left":0,
            "clamp":1,"switch_v":100.,"primary_v":5.,"ir_a":1.,"im_a":0.1,"vds_high_v":0.,"vds_low_v":100.});
        let mut second = first.clone();
        second["time_s"] = json!(1.0123e-6);
        second["high_left"] = json!(1);
        second["clamp"] = json!(0);
        json!({"schema":"ddea.llc/1", "tick_s":1e-9,"waveform":[first,second]})
    }

    #[test]
    fn edges_remain_at_the_endpoint_and_analog_samples_stay_off_grid() {
        let ds = parse_waveform_fixture(&example().to_string()).unwrap();
        assert_eq!(ds.events.len(), 1);
        assert_eq!(ds.events[0].key.tick, 1000);
        for id in ["high", "clamp"] {
            let samples = &ds.find_signal(id).unwrap().samples;
            assert_eq!(samples[0].side, SampleSide::Left);
            assert_eq!(samples[1].side, SampleSide::Right);
            assert_eq!(samples[1].time, 1e-6);
            assert_ne!(samples[0].value, samples[1].value);
        }
        assert_eq!(ds.find_signal("ir_a").unwrap().samples[1].time, 1.0123e-6);
    }

    #[test]
    fn rejects_missing_levels_overlap_discontinuity_and_bad_time() {
        for (i, field, value) in [
            (0, "low", json!(1)),
            (0, "time_s", json!(1.0005e-6)),
            (1, "high_left", json!(0)),
            (1, "time_s", json!(1e-6)),
            (1, "ir_a", Value::Null),
        ] {
            let mut doc = example();
            doc["waveform"][i][field] = value;
            let error = parse_waveform_fixture(&doc.to_string()).unwrap_err();
            assert_eq!(error.pointer, format!("/waveform/{i}"));
        }
    }
}
