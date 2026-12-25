//! Workbench protocol v1. Raw samples remain in native memory for shared-buffer runs.
use ddea_app::*;
use serde_json::{Value, json};
use std::path::Path;

pub fn fixture(path: &Path, ds: &WaveformDataset) -> Value {
    let mut data = json!({"fixtureId":ds.fixture_id,"sourcePath":path,"timescale":ds.timescale,
        "signals":signals(ds,false),"events":ds.events});
    if let Some(r) = &ds.analytical_reference {
        data["analyticalReference"] = json!(r);
    }
    if let Some(win) = default_statistical_window(ds)
        && let Ok(metrics) = compute_dataset_metrics(ds, &win)
    {
        data["onlineMetrics"] = json!(metrics);
    }
    data
}

pub fn signals(ds: &WaveformDataset, shared: bool) -> Vec<Value> {
    ds.signals
        .iter()
        .map(|s| {
            if shared {
                let mut desc = json!(s.descriptor);
                desc["rawSampleCount"] = json!(s.samples.len());
                // 统计读末次提交的原始值，不能从随缩放变化的像素包络估算。
                if matches!(
                    s.descriptor.quantity,
                    SignalQuantity::Power | SignalQuantity::Energy
                ) && let Some(last) = s.samples.last()
                {
                    desc["lastSample"] = json!(last);
                }
                desc
            } else {
                json!({"descriptor":s.descriptor,"samples":s.samples})
            }
        })
        .collect()
}

// 直接从原生事件切片序列化，长波形无需再构建几十万个 JSON 对象。
#[derive(serde::Serialize)]
pub struct RunLoaded<'a> {
    #[serde(flatten)]
    pub data: Value,
    pub events: &'a [DiscreteEventRecord],
}

pub fn run(path: &Path, result: &RunDirectoryResult) -> Value {
    let m = &result.manifest;
    let mut data = json!({"runId":m.run_id,"format":m.format,"sourcePath":path,"status":m.status,
        "isComplete":result.is_complete,"inferredCrash":result.inferred_crash,"simulated":result.simulated,
        "hasWaveforms":result.has_waveforms,"verifiedPrefixD":result.verified_prefix_d,"hasGap":result.wave_gap_detected,
        "hasPartialTail":result.has_partial_tail,"diagnostics":result.diagnostics,"lastCommitS":result.last_commit_s});
    if result.ok && !m.engine_version.is_empty() {
        data["engine"] = json!(m.engine_version);
    }
    if !m.termination_reason.is_empty() {
        data["terminationReason"] = json!(m.termination_reason);
    }
    if let Some(g) = result.first_gap_block_seq {
        data["firstGapBlockSeq"] = json!(g);
    }
    if let Some(d) = &result.diagnostics_path {
        data["diagnosticsPath"] = json!(d);
    }
    if let Some(metrics) = &result.recorded_metrics {
        let mut mval = json!(metrics);
        enrich_run_metrics(&result.dataset, &mut mval);
        data["metrics"] = mval;
    } else if result.has_waveforms && !result.dataset.signals.is_empty() {
        let mut mval = json!({});
        enrich_run_metrics(&result.dataset, &mut mval);
        if mval.as_object().is_some_and(|o| !o.is_empty()) {
            data["metrics"] = mval;
        }
    }
    data
}

fn enrich_run_metrics(ds: &WaveformDataset, metrics_val: &mut Value) {
    let Some(obj) = metrics_val.as_object_mut() else {
        return;
    };
    let Some(win) = default_statistical_window(ds) else {
        return;
    };

    if obj.get("energy").is_none() && obj.get("energyBreakdown").is_none() {
        let has_p = ds.find_signal("pin").is_some() && ds.find_signal("pout").is_some();
        let has_vi = ds.find_signal("vin").is_some()
            && ds.find_signal("iin").is_some()
            && ds.find_signal("vout").is_some()
            && ds.find_signal("iout").is_some();
        if has_p || has_vi {
            let mut cfg = EnergyConfig {
                window: StatisticalWindow::new(win.start_time, win.end_time),
                ..Default::default()
            };
            if has_p {
                cfg.inputs.push(PowerChannelSpec {
                    power_signal_id: "pin".into(),
                    ..Default::default()
                });
                cfg.outputs.push(PowerChannelSpec {
                    power_signal_id: "pout".into(),
                    ..Default::default()
                });
                if ds.find_signal("ploss").is_some() {
                    cfg.losses.push(PowerChannelSpec {
                        power_signal_id: "ploss".into(),
                        ..Default::default()
                    });
                }
            } else {
                cfg.inputs.push(PowerChannelSpec {
                    voltage_signal_id: "vin".into(),
                    current_signal_id: "iin".into(),
                    ..Default::default()
                });
                cfg.outputs.push(PowerChannelSpec {
                    voltage_signal_id: "vout".into(),
                    current_signal_id: "iout".into(),
                    ..Default::default()
                });
            }
            if let Ok(eb) = compute_energy_breakdown(ds, &cfg) {
                obj.insert("energyBreakdown".into(), json!(eb));
            }
        }
    }

    if obj.get("thd").is_none() {
        let mut thd_map = serde_json::Map::new();
        let f0 = 50.0;
        for cand in ["i_ac", "iac", "i_in", "v_ac", "vac"] {
            if let Some(sig) = ds.find_signal(cand)
                && sig.samples.len() >= 16
            {
                let t_start = sig.samples.first().map_or(0.0, |s| s.time);
                let t_end = sig.samples.last().map_or(0.0, |s| s.time);
                let max_cycles = ((t_end - t_start) * f0).floor() as usize;
                if max_cycles >= 1 {
                    let cycle_count = 10usize.min(max_cycles);
                    let steady_start_time = (t_end - (cycle_count as f64) / f0).max(t_start);
                    let cfg = ThdConfig {
                        fundamental_hz: f0,
                        steady_start_time,
                        cycle_count,
                        min_harmonic: 2,
                        max_harmonic: 40,
                        resample_rate_hz: 0.0,
                        antialias_strategy: "cell_average_boxcar".into(),
                    };
                    if let Ok(thd) = compute_thd(sig, &cfg) {
                        thd_map.insert(sig.descriptor.id.clone(), json!(thd));
                    }
                }
            }
        }
        if !thd_map.is_empty() {
            obj.insert("thd".into(), Value::Object(thd_map));
        }
    }
}

pub fn shm(status: &ShmStatusSnapshot, diags: &[RunDiagnosticEntry]) -> Value {
    let mut data = json!({"connected":status.connected,"mappingName":status.mapping_name,
        "status":status.producer_status,"isComplete":status.is_complete,"verifiedPrefixD":status.verified_prefix_seq,
        "lastCommitS":status.committed_seq,"hasGap":status.has_gap,"hasPartialTail":status.has_partial_tail,
        "previewSkippedFrames":status.preview_skipped_frames,"backpressureActive":status.backpressure_active,"tailFlushed":status.tail_flushed});
    if let Some(g) = status.first_gap_block_seq {
        data["firstGapBlockSeq"] = json!(g);
    }
    if !diags.is_empty() {
        data["diagnostics"] = json!(diags);
    }
    data
}

pub fn add_bounds(data: &mut Value, cache: &MultiResEnvelopeCache) {
    if let Some((a, b)) = cache.time_bounds() {
        data["timeBounds"] = json!({"minTime":a,"maxTime":if b>a {b} else {a+1e-3}});
    }
}

pub fn view(data: &Value, bounds: Option<(f64, f64)>) -> (f64, f64, usize) {
    let (a, b) = bounds.unwrap_or((0.0, 1e-3));
    let start = data["viewStart"].as_f64().unwrap_or(a);
    let end = data["viewEnd"].as_f64().unwrap_or(b);
    let width = data["pixelWidth"].as_u64().unwrap_or(960).clamp(1, 16384) as usize;
    (start, if end > start { end } else { start + 1e-3 }, width)
}

pub fn matches_render(data: &Value, expected: &str, needs_frame: bool, sent_bytes: usize) -> bool {
    data["fixtureId"] == expected
        && ["signalCount", "rawSampleCount", "renderedVertexCount"]
            .iter()
            .all(|key| data[*key].is_u64())
        && (!needs_frame || (sent_bytes > 0 && data["sharedBufferReceived"] == true))
}

pub fn render_details(data: &Value) -> Value {
    let mut fields = json!({});
    for key in [
        "fixtureId",
        "signalCount",
        "renderedVertexCount",
        "rawSampleCount",
        "sharedBufferReceived",
        "envelopeSignalCount",
        "envelopeBucketCount",
        "incompleteBannerRendered",
        "incompleteBannerText",
        "verifiedPrefixD",
        "isComplete",
        "diagnosticCount",
    ] {
        if let Some(v) = data.get(key) {
            fields[key] = v.clone();
        }
    }
    fields
}

pub fn a3_render_details(data: &Value) -> Value {
    let mut fields = json!({ "a3Rendered": true });
    for key in [
        "mode",
        "projectId",
        "surfaceMode",
        "panels",
        "instanceCount",
        "probeCount",
        "trustGranted",
    ] {
        if let Some(v) = data.get(key) {
            fields[key] = v.clone();
        }
    }
    fields
}

pub fn trust_status(
    trust_granted: bool,
    pinned_digest: Option<&str>,
    read_only_reason: Option<&str>,
) -> Value {
    json!({
        "trustGranted": trust_granted,
        "pinnedDigest": pinned_digest,
        "readOnlyReason": read_only_reason,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn job_status(
    run_id: &str,
    status: &str,
    s: u64,
    d: u64,
    time_s: f64,
    paused_at_commit: Option<u64>,
    frozen_revision: &Value,
    is_complete: bool,
    out_dir: Option<&Path>,
    diagnostics: &[Value],
) -> Value {
    json!({
        "runId": run_id,
        "status": status,
        "S": s,
        "D": d,
        "timeS": time_s,
        "pausedAtCommit": paused_at_commit,
        "frozenRevision": if frozen_revision.is_null() { json!(0) } else { frozen_revision.clone() },
        "isComplete": is_complete,
        "outDir": out_dir.map(|p| p.to_string_lossy().into_owned()),
        "diagnostics": diagnostics,
    })
}

pub fn diag_item(severity: &str, code: &str, message: &str, pointer: &str) -> Value {
    let mut v = json!({
        "severity": severity,
        "code": code,
        "message": message,
    });
    if !pointer.is_empty() {
        v["pointer"] = json!(pointer);
    }
    v
}

#[allow(clippy::too_many_arguments)]
pub fn cblock_build_result(
    ok: bool,
    profile: &str,
    toolchain: &str,
    cache_key: Option<&str>,
    dll_path: Option<&Path>,
    symbol_path: Option<&Path>,
    has_debug_symbols: bool,
    worker_pid: Option<u32>,
    diagnostics: &[Value],
) -> Value {
    json!({
        "ok": ok,
        "profile": profile,
        "toolchain": toolchain,
        "cacheKey": cache_key,
        "dllPath": dll_path.map(|p| p.to_string_lossy().into_owned()),
        "symbolPath": symbol_path.map(|p| p.to_string_lossy().into_owned()),
        "hasDebugSymbols": has_debug_symbols,
        "workerPid": worker_pid,
        "diagnostics": diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn run_loaded_serializes_all_events_without_changing_fields() {
        let events = [DiscreteEventRecord {
            key: EventKey {
                tick: 3,
                time_s: 3e-7,
                ..Default::default()
            },
            source: "gate".into(),
            state_changes: [("left".into(), json!(0)), ("right".into(), json!(1))].into(),
            ..Default::default()
        }];
        for slice in [&events[..], &events[..0]] {
            let data = json!({"runId":"r", "signals":[], "isComplete":false});
            let mut expected = data.clone();
            expected["events"] = json!(slice);
            let serialized = serde_json::to_string(&RunLoaded {
                data,
                events: slice,
            })
            .unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&serialized).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn descriptor_only_on_shared_channel() {
        let mut dataset = WaveformDataset::default();
        dataset.signals.push(SignalSeries {
            samples: vec![WaveformSample::default(); 3],
            ..Default::default()
        });
        let shared = signals(&dataset, true);
        assert_eq!(shared[0]["rawSampleCount"], 3);
        assert!(shared[0].get("samples").is_none());
        assert_eq!(
            signals(&dataset, false)[0]["samples"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
    }
    #[test]
    fn bound_envelope_width_and_span() {
        assert_eq!(view(&json!({"pixelWidth":0}), None), (0.0, 1e-3, 1));
        assert_eq!(
            view(
                &json!({"pixelWidth":65535,"viewStart":1.0}),
                Some((0.0, 0.0))
            ),
            (1.0, 1.001, 16384)
        );
    }
    #[test]
    fn stale_or_one_sided_ack_is_not_a_render_receipt() {
        let mut p =
            json!({"fixtureId":"buck","signalCount":1,"rawSampleCount":32,"renderedVertexCount":4});
        assert!(matches_render(&p, "buck", false, 0));
        assert!(!matches_render(&p, "previous", false, 0));
        assert!(!matches_render(&p, "buck", true, 256));
        p["sharedBufferReceived"] = json!(true);
        assert!(!matches_render(&p, "buck", true, 0));
        assert!(matches_render(&p, "buck", true, 256));
        p["rawSampleCount"] = Value::Null;
        assert!(!matches_render(&p, "buck", true, 256));
    }
    #[test]
    fn rendering_cannot_override_host_receipts() {
        let fields = render_details(
            &json!({"ok":true,"sharedBufferPosted":true,"sharedBufferReceived":false,"stage":"ok"}),
        );
        assert_eq!(fields, json!({"sharedBufferReceived":false}));
    }

    #[test]
    fn run_payload_auto_populates_thd_and_energy_breakdown() {
        let fixture_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/app/fixtures/a4/v10_pfc_batch/pfc_10khz_harmonics_waveform.json");
        let ds = load_waveform_fixture(&fixture_path).unwrap();
        let mut res = RunDirectoryResult::default();
        res.manifest.run_id = "pfc_test".into();
        res.manifest.format = "ddea.run/1".into();
        res.manifest.status = "completed".into();
        res.has_waveforms = true;
        res.is_complete = true;
        res.dataset = ds;

        let p = run(Path::new("pfc_run"), &res);
        let thd_pct = p["metrics"]["thd"]["i_ac"]["thdPercent"].as_f64().unwrap();
        assert!((thd_pct - 5.0).abs() < 0.05, "thdPercent={thd_pct}");
        let eff = p["metrics"]["energyBreakdown"]["efficiency"]
            .as_f64()
            .unwrap();
        assert!((eff - 0.98).abs() < 1e-6, "efficiency={eff}");
    }
}
