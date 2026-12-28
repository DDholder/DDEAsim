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

/// 同一原始通道可以接到多个示波器输入。反接电压表只改变读数极性，不重采样。
#[derive(Deserialize)]
pub struct RawExportChannel {
    pub id: String,
    pub source: String,
    pub factor: i8,
}

struct Column<'a> {
    id: &'a str,
    source: &'a SignalSeries,
    factor: i8,
}

impl Column<'_> {
    fn value(&self, y: f64) -> f64 {
        if self.factor == 0 || (self.factor == -1 && y == 0.) {
            0.
        } else {
            f64::from(self.factor) * y
        }
    }
    fn metrics(&self, w: &StatisticalWindow) -> Result<SignalMetrics> {
        let mut metrics = compute_signal_metrics(self.source, w)?;
        if self.factor != 1 {
            metrics.mean = self.value(metrics.mean);
            metrics.rms = self.value(metrics.rms).abs();
            (metrics.min, metrics.max) = (self.value(metrics.max), self.value(metrics.min));
        }
        Ok(metrics)
    }
}

fn all_columns(ds: &WaveformDataset) -> Vec<Column<'_>> {
    ds.signals
        .iter()
        .map(|s| Column {
            id: &s.descriptor.id,
            source: s,
            factor: 1,
        })
        .collect()
}

fn metadata(
    ds: &WaveformDataset,
    columns: &[Column<'_>],
    scoped: bool,
    w: &StatisticalWindow,
    metrics: &BTreeMap<String, SignalMetrics>,
) -> Value {
    let sources: std::collections::HashSet<_> =
        columns.iter().map(|s| &s.source.descriptor.id).collect();
    let mut events = ds
        .events
        .iter()
        .filter(|event| {
            !scoped
                || sources.contains(if event.source.is_empty() {
                    &event.key.stable_id
                } else {
                    &event.source
                })
        })
        .collect::<Vec<_>>();
    events.sort_by(|a, b| compare_same_timescale(&a.key, &b.key));
    let dict = columns
        .iter()
        .map(|s| {
            let mut d = json!(s.source.descriptor);
            if s.id != s.source.descriptor.id {
                d["id"] = json!(s.id);
                d["name"] = json!(s.id);
            }
            d["rawSampleCount"] = json!(s.source.samples.len());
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
    if !scoped && let Some(r) = &ds.analytical_reference {
        out["analyticalReference"] = json!(r);
    }
    out
}
#[derive(Serialize)]
struct RawSignal<'a> {
    id: &'a str,
    samples: &'a Column<'a>,
}
impl Serialize for Column<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.factor == 1 {
            return self.source.samples.serialize(serializer);
        }
        serializer.collect_seq(self.source.samples.iter().map(|s| WaveformSample {
            value: self.value(s.value),
            ..*s
        }))
    }
}
#[derive(Serialize)]
struct RawDocument<'a> {
    #[serde(flatten)]
    meta: Value,
    signals: Vec<RawSignal<'a>>,
}
fn document<'a>(columns: &'a [Column<'a>], meta: Value) -> RawDocument<'a> {
    RawDocument {
        meta,
        signals: columns
            .iter()
            .map(|s| RawSignal {
                id: s.id,
                samples: s,
            })
            .collect(),
    }
}
pub fn build_raw_export_json(
    ds: &WaveformDataset,
    w: &StatisticalWindow,
    metrics: &BTreeMap<String, SignalMetrics>,
) -> Value {
    let columns = all_columns(ds);
    json!(document(
        &columns,
        metadata(ds, &columns, false, w, metrics)
    ))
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
fn csv(columns: &[Column<'_>], path: &Path, mut meta: Value) -> std::io::Result<PathBuf> {
    let mut file = BufWriter::new(fs::File::create(path)?);
    let reference = columns
        .first()
        .map(|s| s.source.samples.as_slice())
        .unwrap_or_default();
    let aligned = columns.iter().all(|s| {
        s.source.samples.len() == reference.len()
            && s.source
                .samples
                .iter()
                .zip(reference)
                .all(|(a, b)| a.time == b.time && a.side == b.side)
    });
    if aligned {
        write!(file, "time_s,side")?;
        for sig in columns {
            write!(file, ",{}", csv_id(sig.id))?;
        }
        writeln!(file)?;
        for (k, p) in reference.iter().enumerate() {
            write!(file, "{},{}", p.time, p.side.as_str())?;
            for sig in columns {
                write!(file, ",{}", sig.value(sig.source.samples[k].value))?;
            }
            writeln!(file)?;
        }
    } else {
        writeln!(file, "signal_id,time_s,side,value")?;
        for sig in columns {
            let id = csv_id(sig.id);
            for p in &sig.source.samples {
                writeln!(
                    file,
                    "{id},{},{},{}",
                    p.time,
                    p.side.as_str(),
                    sig.value(p.value)
                )?;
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
    export_channels(ds, path, opt, None)
}

/// 保持全局原始波形导出格式。仅收集目标通道的元数据，原始样本按需序列化。
pub fn export_channels(
    ds: &WaveformDataset,
    path: &Path,
    opt: &RawExportOptions,
    selection: Option<&[RawExportChannel]>,
) -> Result<RawExportResult> {
    export_with_instruments(ds, path, opt, selection, vec![])
}

/// 本地仪器与原生信号共用导出文件，各自保留原始时间网格。附加数据不进入运行缓存。
pub fn export_with_instruments(
    ds: &WaveformDataset,
    path: &Path,
    opt: &RawExportOptions,
    selection: Option<&[RawExportChannel]>,
    instruments: Vec<SignalSeries>,
) -> Result<RawExportResult> {
    validate_waveform_dataset(ds)?;
    let extra = WaveformDataset {
        fixture_id: ds.fixture_id.clone(),
        timescale: ds.timescale.clone(),
        signals: instruments,
        ..Default::default()
    };
    if !extra.signals.is_empty() {
        if extra.signals.iter().map(|s| s.samples.len()).sum::<usize>() > 500_000
            || extra.signals.iter().any(|s| {
                let id = &s.descriptor.id;
                !id.ends_with(".out")
                    || ds.find_signal(id).is_some()
                    || !selection.is_some_and(|channels| channels.iter().any(|c| c.source == *id))
            })
        {
            return Err(Diagnostic::new(
                "export.local_measurement",
                "本地仪器样本超限或来源与接线不符。",
            ));
        }
        validate_waveform_dataset(&extra)?;
    }
    let columns = if let Some(request) = selection {
        let mut ids = std::collections::HashSet::new();
        if request.is_empty() {
            return Err(Diagnostic::new(
                "export.channel",
                "这台示波器还没有可导出的通道。",
            ));
        }
        request
            .iter()
            .map(|channel| {
                let source = ds
                    .find_signal(&channel.source)
                    .or_else(|| extra.find_signal(&channel.source))
                    .ok_or_else(|| {
                        Diagnostic::new("export.channel", "运行记录缺少所选原始通道，请重新运行。")
                            .signal(&channel.source)
                    })?;
                if channel.id.trim().is_empty()
                    || !ids.insert(&channel.id)
                    || !(channel.factor == 1
                        || (matches!(channel.factor, -1 | 0)
                            && source.descriptor.quantity == SignalQuantity::Voltage))
                {
                    return Err(Diagnostic::new(
                        "export.channel",
                        "输入通道标识或电压表极性无效。",
                    ));
                }
                Ok(Column {
                    id: &channel.id,
                    source,
                    factor: channel.factor,
                })
            })
            .collect::<Result<Vec<_>>>()?
    } else {
        all_columns(ds)
    };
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
    let metrics = columns
        .iter()
        .map(|s| Ok((s.id.to_owned(), s.metrics(&w)?)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let meta = metadata(ds, &columns, selection.is_some(), &w, &metrics);
    let io = |e: std::io::Error| Diagnostic::new("io.error", e.to_string());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(io)?;
    }
    let sidecar_meta_path = match opt.format {
        RawExportFormat::Json => {
            write_json(path, &document(&columns, meta)).map_err(io)?;
            None
        }
        RawExportFormat::Csv => Some(csv(&columns, path, meta).map_err(io)?),
    };
    Ok(RawExportResult {
        primary_path: path.into(),
        sidecar_meta_path,
        statistical_window: w,
        online_metrics: metrics,
        total_raw_samples: columns.iter().map(|s| s.source.samples.len()).sum(),
    })
}
