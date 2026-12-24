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
                desc
            } else {
                json!({"descriptor":s.descriptor,"samples":s.samples})
            }
        })
        .collect()
}

pub fn run(path: &Path, result: &RunDirectoryResult) -> Value {
    let m = &result.manifest;
    let mut data = json!({"runId":m.run_id,"format":m.format,"sourcePath":path,"status":m.status,
        "isComplete":result.is_complete,"inferredCrash":result.inferred_crash,"simulated":result.simulated,
        "hasWaveforms":result.has_waveforms,"verifiedPrefixD":result.verified_prefix_d,"hasGap":result.wave_gap_detected,
        "hasPartialTail":result.has_partial_tail,"diagnostics":result.diagnostics,"lastCommitS":result.last_commit_s});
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
        data["metrics"] = json!(metrics);
    }
    data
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

#[cfg(test)]
mod tests {
    use super::*;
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
}
