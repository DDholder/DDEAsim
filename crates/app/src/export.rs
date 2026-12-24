use super::*;
use std::io::{BufWriter, Write};

#[derive(Debug, Default, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RawExportFormat {
    #[default]
    Json,
    Csv,
}
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RawExportOptions {
    pub format: RawExportFormat,
    pub statistical_window: Option<StatisticalWindow>,
}
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RawExportResult {
    pub primary_path: PathBuf,
    pub sidecar_meta_path: Option<PathBuf>,
    pub statistical_window: StatisticalWindow,
    pub online_metrics: BTreeMap<String, SignalMetrics>,
    pub total_raw_samples: usize,
}

fn metadata(
    ds: &WaveformDataset,
    w: &StatisticalWindow,
    metrics: &BTreeMap<String, SignalMetrics>,
) -> Value {
    let mut events = ds.events.iter().collect::<Vec<_>>();
    events.sort_by(|a, b| compare_same_timescale(&a.key, &b.key));
    let dict = ds
        .signals
        .iter()
        .map(|s| {
            let mut d = json!(s.descriptor);
            d["rawSampleCount"] = json!(s.samples.len());
            d
        })
        .collect::<Vec<_>>();
    let mut out = json!({
        "schemaVersion": "1.0", "exportType": "raw_uncompressed",
        "fixtureId": ds.fixture_id, "timescale": ds.timescale,
        "statisticalWindow": w, "signalDictionary": dict,
        "events": events, "onlineMetrics": metrics
    });
    if w.integration_method.is_empty() {
        out["statisticalWindow"]["integrationMethod"] =
            json!(StatisticalWindow::default().integration_method);
    }
    if let Some(r) = &ds.analytical_reference {
        out["analyticalReference"] = json!(r);
    }
    out
}
#[derive(Serialize)]
struct RawSignal<'a> {
    id: &'a str,
    samples: &'a [WaveformSample],
}
#[derive(Serialize)]
struct RawDocument<'a> {
    #[serde(flatten)]
    meta: Value,
    signals: Vec<RawSignal<'a>>,
}
fn document(ds: &WaveformDataset, meta: Value) -> RawDocument<'_> {
    RawDocument {
        meta,
        signals: ds
            .signals
            .iter()
            .map(|s| RawSignal {
                id: &s.descriptor.id,
                samples: &s.samples,
            })
            .collect(),
    }
}
pub fn build_raw_export_json(
    ds: &WaveformDataset,
    w: &StatisticalWindow,
    metrics: &BTreeMap<String, SignalMetrics>,
) -> Value {
    json!(document(ds, metadata(ds, w, metrics)))
}
fn write_json(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    let mut file = BufWriter::new(fs::File::create(path)?);
    serde_json::to_writer_pretty(&mut file, value)?;
    writeln!(file)?;
    file.flush()
}
fn csv_id(id: &str) -> String {
    if id.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", id.replace('"', "\"\""))
    } else {
        id.into()
    }
}
fn csv(ds: &WaveformDataset, path: &Path, mut meta: Value) -> std::io::Result<PathBuf> {
    let mut file = BufWriter::new(fs::File::create(path)?);
    let reference = ds
        .signals
        .first()
        .map(|s| s.samples.as_slice())
        .unwrap_or_default();
    let aligned = ds.signals.iter().all(|s| {
        s.samples.len() == reference.len()
            && s.samples
                .iter()
                .zip(reference)
                .all(|(a, b)| a.time == b.time && a.side == b.side)
    });
    if aligned {
        write!(file, "time_s,side")?;
        for sig in &ds.signals {
            write!(file, ",{}", csv_id(&sig.descriptor.id))?;
        }
        writeln!(file)?;
        for (k, p) in reference.iter().enumerate() {
            write!(file, "{},{}", p.time, p.side.as_str())?;
            for sig in &ds.signals {
                write!(file, ",{}", sig.samples[k].value)?;
            }
            writeln!(file)?;
        }
    } else {
        writeln!(file, "signal_id,time_s,side,value")?;
        for sig in &ds.signals {
            let id = csv_id(&sig.descriptor.id);
            for p in &sig.samples {
                writeln!(file, "{id},{},{},{}", p.time, p.side.as_str(), p.value)?;
            }
        }
    }
    file.flush()?;
    meta["csvLayout"] = json!(if aligned {
        "aligned_columns"
    } else {
        "per_signal_rows"
    });
    let sidecar = path.with_extension("meta.json");
    write_json(&sidecar, &meta)?;
    Ok(sidecar)
}
pub fn export_raw_waveform(
    ds: &WaveformDataset,
    path: &Path,
    opt: &RawExportOptions,
) -> Result<RawExportResult> {
    validate_waveform_dataset(ds)?;
    let mut w = opt
        .statistical_window
        .clone()
        .or_else(|| default_statistical_window(ds))
        .ok_or_else(|| {
            Diagnostic::new(
                "window.invalid",
                "Cannot determine a non-empty statistical window",
            )
            .at("/statisticalWindow")
        })?;
    if w.integration_method.is_empty() {
        w.integration_method = StatisticalWindow::default().integration_method;
    }
    let metrics = compute_dataset_metrics(ds, &w)?;
    let meta = metadata(ds, &w, &metrics);
    let io = |e: std::io::Error| Diagnostic::new("io.error", e.to_string());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(io)?;
    }
    let sidecar_meta_path = match opt.format {
        RawExportFormat::Json => {
            write_json(path, &document(ds, meta)).map_err(io)?;
            None
        }
        RawExportFormat::Csv => Some(csv(ds, path, meta).map_err(io)?),
    };
    Ok(RawExportResult {
        primary_path: path.into(),
        sidecar_meta_path,
        statistical_window: w,
        online_metrics: metrics,
        total_raw_samples: ds.signals.iter().map(|s| s.samples.len()).sum(),
    })
}
