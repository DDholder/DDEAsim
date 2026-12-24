use crate::{
    config::{Launch, Report},
    native::Host,
    payload,
};
use anyhow::{Context, Result};
use ddea_app::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Bridge {
    dataset: Option<WaveformDataset>,
    cache: MultiResEnvelopeCache,
    consumer: ShmPreviewConsumer,
    run_id: Option<String>,
    status: Value,
    last_view: Option<(f64, f64, usize)>,
    generation: u64,
}

struct LoadError {
    run: bool,
    source: String,
    diagnostics: Value,
}
impl LoadError {
    fn new(run: bool, source: &str, code: &str, message: &str) -> Self {
        Self {
            run,
            source: source.into(),
            diagnostics: json!([{"severity":"error","code":code,"message":message}]),
        }
    }
    fn send(self, host: &mut Host, config: &Launch, report: &mut Report) -> Result<bool> {
        let message = self.diagnostics[0]["message"]
            .as_str()
            .unwrap_or("Load failed");
        host.send(
            if self.run {
                "run.error"
            } else {
                "fixture.error"
            },
            json!({"source":self.source,"message":message,"diagnostics":self.diagnostics}),
        )?;
        if config.smoke {
            report.stage = if self.run {
                "run_error"
            } else {
                "fixture_error"
            };
            report.finish(2, message);
            report.details["diagnostics"] = self.diagnostics;
        }
        Ok(config.smoke)
    }
}

enum Input {
    Fixture(PathBuf),
    Run(PathBuf),
    Shm(String, u32),
}
impl Input {
    fn target(config: &Launch) -> Option<Self> {
        config
            .shm
            .clone()
            .map(|s| Self::Shm(s, 50))
            .or_else(|| config.run.clone().map(Self::Run))
            .or_else(|| config.fixture.clone().map(Self::Fixture))
    }
}

impl Bridge {
    pub fn handle(
        &mut self,
        host: &mut Host,
        config: &Launch,
        report: &mut Report,
        text: &str,
    ) -> Result<bool> {
        let msg: Value = match serde_json::from_str(text) {
            Ok(msg) => msg,
            Err(e) => {
                return LoadError::new(false, "ipc", "ipc.parse_error", &e.to_string())
                    .send(host, config, report);
            }
        };
        if !msg.is_object() {
            return LoadError::new(
                false,
                "ipc",
                "ipc.invalid_envelope",
                "IPC message must be an object",
            )
            .send(host, config, report);
        }
        if msg.get("protocolVersion").is_some_and(|v| v != "1.0") {
            return LoadError::new(
                false,
                "ipc",
                "ipc.version_mismatch",
                "Expected protocolVersion 1.0",
            )
            .send(host, config, report);
        }
        let p = &msg["payload"];
        let kind = msg["type"].as_str().unwrap_or_default();
        let input = match kind {
            "ui.ready" => {
                report.stage = "ui_ready";
                if let Some(input) = Input::target(config) {
                    input
                } else {
                    if config.smoke {
                        report.finish(0, "Smoke verification passed");
                        report.details = json!({"fixtureId":format!("none({})",config.mode),"signalCount":0,"rawSampleCount":0,"renderedVertexCount":0});
                    }
                    return Ok(config.smoke);
                }
            }
            "fixture.loadBuiltin" => {
                let Some(id) = field(p, "fixtureId") else {
                    return LoadError::new(false, kind, "field.required", "Missing fixtureId")
                        .send(host, config, report);
                };
                let Some(path) = config.builtin(id) else {
                    return LoadError::new(
                        false,
                        id,
                        "fixture.not_found",
                        "Built-in fixture not found",
                    )
                    .send(host, config, report);
                };
                Input::Fixture(path)
            }
            "fixture.openDialog" | "run.openDir" => {
                let run = kind == "run.openDir";
                if config.smoke {
                    return LoadError::new(
                        run,
                        kind,
                        "dialog.suppressed",
                        "Dialogs suppressed in smoke mode",
                    )
                    .send(host, config, report);
                }
                let Some(path) = (if run {
                    host.pick_folder()
                } else {
                    host.pick_file(None)
                }) else {
                    return Ok(false);
                };
                if run {
                    Input::Run(path)
                } else {
                    Input::Fixture(path)
                }
            }
            "run.loadPath" => {
                let Some(path) = field(p, "path") else {
                    return LoadError::new(true, kind, "field.required", "Missing path")
                        .send(host, config, report);
                };
                Input::Run(path.into())
            }
            "shm.attach" => {
                let Some(name) = field(p, "mappingName") else {
                    return LoadError::new(true, kind, "field.required", "Missing mappingName")
                        .send(host, config, report);
                };
                let ms = p["pollIntervalMs"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| n > 0)
                    .unwrap_or(50);
                Input::Shm(name.into(), ms)
            }
            "shm.detach" => {
                if self.consumer.is_attached() {
                    self.detach(host)?;
                    host.send(
                        "shm.status",
                        payload::shm(&ShmStatusSnapshot::default(), &[]),
                    )?;
                }
                return Ok(false);
            }
            "scope.requestEnvelope" => {
                self.last_view = Some(payload::view(p, self.cache.time_bounds()));
                self.envelope(host, report)?;
                return Ok(false);
            }
            "export.raw" => {
                self.export(host, config, p)?;
                return Ok(false);
            }
            "scope.rendered" => {
                // Ignore startup or stale render notifications. Only the canvas
                // acknowledgement for the selected dataset completes a smoke.
                let Some(ds) = &self.dataset else {
                    return Ok(false);
                };
                let expected = self.run_id.as_ref().unwrap_or(&ds.fixture_id);
                let needs_frame =
                    self.run_id.is_some() && host.supports_shared() && !ds.signals.is_empty();
                if !config.smoke
                    || !payload::matches_render(p, expected, needs_frame, report.buffer_bytes)
                {
                    return Ok(false);
                }
                report.stage = "scope.rendered";
                report.details = payload::render_details(p);
                report.finish(0, "Smoke verification passed");
                return Ok(true);
            }
            _ => return Ok(false),
        };
        self.open(host, config, report, input)
    }

    fn open(
        &mut self,
        host: &mut Host,
        config: &Launch,
        report: &mut Report,
        input: Input,
    ) -> Result<bool> {
        self.detach(host)?;
        self.last_view = None;
        report.buffer_bytes = 0;
        match input {
            Input::Fixture(path) if !path.is_dir() => {
                report.stage = "loading_fixture";
                let ds = match load_fixture_or_project(&path) {
                    Ok(ds) => ds,
                    Err(e) => {
                        return LoadError {
                            run: false,
                            source: path.to_string_lossy().into_owned(),
                            diagnostics: json!(e.into_list()),
                        }
                        .send(host, config, report);
                    }
                };
                self.cache.clear();
                self.run_id = None;
                self.status = json!({"verifiedPrefixD":0,"isComplete":true});
                host.send("fixture.loaded", payload::fixture(&path, &ds))?;
                self.dataset = Some(ds);
            }
            Input::Run(path) | Input::Fixture(path) => {
                report.stage = "loading_run_dir";
                let result = load_run_directory(&path);
                if !result.ok {
                    return LoadError {
                        run: true,
                        source: path.to_string_lossy().into_owned(),
                        diagnostics: json!(result.diagnostics),
                    }
                    .send(host, config, report);
                }
                let data = payload::run(&path, &result);
                self.cache.ingest_dataset(&result.dataset);
                self.dataset = Some(result.dataset);
                self.run_id = Some(result.manifest.run_id);
                self.set_status(&data);
                self.send_run(host, data)?;
            }
            Input::Shm(name, ms) => {
                report.stage = "attaching_shm";
                if let Err(e) = self.consumer.attach_named(&name) {
                    host.send("shm.status",json!({"connected":false,"mappingName":name,"status":"failed","diagnostics":[e]}))?;
                    return LoadError {
                        run: true,
                        source: name,
                        diagnostics: json!([e]),
                    }
                    .send(host, config, report);
                }
                self.cache
                    .configure(self.consumer.timescale(), self.consumer.signals());
                self.dataset = Some(WaveformDataset {
                    fixture_id: name.clone(),
                    timescale: self.consumer.timescale().clone(),
                    signals: self
                        .consumer
                        .signals()
                        .iter()
                        .map(|d| SignalSeries {
                            descriptor: d.clone(),
                            samples: vec![],
                        })
                        .collect(),
                    ..Default::default()
                });
                self.run_id = Some(name);
                self.read_preview(host, report, true)?;
                host.poll_interval(Some(ms))?;
            }
        }
        report.stage = "waiting_scope_rendered";
        Ok(false)
    }

    fn set_status(&mut self, data: &Value) {
        self.cache.set_run_status(
            data["verifiedPrefixD"].as_u64().unwrap_or(0),
            data["lastCommitS"].as_u64().unwrap_or(0),
            data["isComplete"] == true,
            data["hasGap"] == true,
            data["hasPartialTail"] == true,
        );
        self.status = json!({"status":data["status"],"isComplete":data["isComplete"],"verifiedPrefixD":data["verifiedPrefixD"],
            "lastCommitS":data["lastCommitS"],"hasGap":data["hasGap"],"hasPartialTail":data["hasPartialTail"],
            "previewSkippedFrames":data["previewSkippedFrames"].as_u64().unwrap_or(0)});
    }
    fn send_run(&self, host: &mut Host, mut data: Value) -> Result<()> {
        let ds = self.dataset.as_ref().context("No run data")?;
        data["timescale"] = json!(ds.timescale);
        data["events"] = json!(ds.events);
        data["signals"] = Value::Array(payload::signals(ds, host.supports_shared()));
        data["envelopeMode"] = json!(if host.supports_shared() {
            "shared_buffer"
        } else {
            "inline"
        });
        payload::add_bounds(&mut data, &self.cache);
        host.send("run.loaded", data)
    }
    fn envelope(&mut self, host: &Host, report: &mut Report) -> Result<()> {
        if !host.supports_shared() || self.run_id.is_none() {
            return Ok(());
        }
        let (a, b, width) = self
            .last_view
            .unwrap_or_else(|| payload::view(&Value::Null, self.cache.time_bounds()));
        let bytes = serialize_envelope_buffer(&self.cache.build_screen_envelope(a, b, width));
        self.generation += 1;
        let mut data = self.status.clone();
        data["runId"] = json!(self.run_id);
        data["protocolVersion"] = json!("1.0");
        data["type"] = json!("scope.envelopeBuffer");
        data["bufferName"] = json!("envelope");
        data["generation"] = json!(self.generation);
        data["byteLength"] = json!(bytes.len());
        host.post_buffer(&bytes, data)?;
        report.buffer_bytes = bytes.len();
        Ok(())
    }
    fn detach(&mut self, host: &Host) -> Result<()> {
        if self.consumer.is_attached() {
            self.consumer.detach();
            host.poll_interval(None)?;
        }
        Ok(())
    }
    pub fn poll(&mut self, host: &mut Host, report: &mut Report) -> Result<()> {
        if self.consumer.is_attached() {
            self.read_preview(host, report, false)?;
        }
        Ok(())
    }
    fn read_preview(&mut self, host: &mut Host, report: &mut Report, initial: bool) -> Result<()> {
        let poll = self.consumer.poll();
        let ds = self.dataset.as_mut().context("Missing SHM dataset")?;
        let got_blocks = !poll.blocks.is_empty();
        for block in poll.blocks {
            for p in block.samples {
                let i = p.signal_index as usize;
                if let Some(series) = ds.signals.get_mut(i) {
                    let side = match p.side {
                        1 => SampleSide::Left,
                        2 => SampleSide::Right,
                        _ => SampleSide::Continuous,
                    };
                    let sample = WaveformSample {
                        time: p.time_s,
                        value: p.value,
                        side,
                    };
                    series.samples.push(sample);
                    self.cache.append_sample(i, sample);
                }
            }
        }
        let mut status = payload::shm(&poll.status, &poll.diagnostics);
        let previous = self.status.clone();
        self.set_status(&status);
        if initial {
            let mut data = status.clone();
            data["format"] = json!("ddea.shm/1");
            data["runId"] = json!(self.run_id);
            data["sourcePath"] = json!(self.run_id);
            data["simulated"] = json!(true);
            data["inferredCrash"] = json!(false);
            data["hasWaveforms"] = json!(self.cache.signal_count() > 0);
            data["diagnostics"] = json!(poll.diagnostics);
            self.send_run(host, data)?;
        }
        if initial || got_blocks || previous != self.status || !poll.diagnostics.is_empty() {
            payload::add_bounds(&mut status, &self.cache);
            host.send("shm.status", status)?;
        }
        if got_blocks && !initial {
            self.envelope(host, report)?;
        }
        Ok(())
    }

    fn export(&self, host: &mut Host, config: &Launch, p: &Value) -> Result<()> {
        let error = |host: &mut Host, code: &str, message: &str| {
            host.send("export.error", json!({"code":code,"message":message}))
        };
        let Some(ds) = self.dataset.as_ref() else {
            return error(host, "export.no_dataset", "No dataset is loaded");
        };
        let label = p["format"].as_str().unwrap_or("json");
        let format = match label {
            "json" => RawExportFormat::Json,
            "csv" => RawExportFormat::Csv,
            _ => return error(host, "export.invalid_format", "Expected json or csv"),
        };
        let output = if let Some(path) = field(p, "outputPath") {
            PathBuf::from(path)
        } else if config.smoke {
            return error(
                host,
                "export.modal_suppressed",
                "outputPath is required in smoke mode",
            );
        } else if let Some(path) = host.pick_file(Some(label)) {
            path
        } else {
            return error(host, "export.cancelled", "Export cancelled");
        };
        let win = &p["window"];
        let statistical_window =
            win["startTime"]
                .as_f64()
                .zip(win["endTime"].as_f64())
                .map(|(start_time, end_time)| StatisticalWindow {
                    start_time,
                    end_time,
                    integration_method: "variable_timestep_trapezoidal".into(),
                });
        let options = RawExportOptions {
            format,
            statistical_window,
        };
        match export_raw_waveform(ds, &output, &options) {
            Ok(result) => host.send(
                "export.completed",
                json!({
                    "format": label,
                    "outputPath": result.primary_path,
                    "sampleCount": result.total_raw_samples,
                    "verifiedPrefixD": self.status["verifiedPrefixD"],
                    "isComplete": self.status["isComplete"],
                    "message": format!("Exported raw uncompressed waveform to {} ({} raw samples)",
                        result.primary_path.display(), result.total_raw_samples),
                }),
            ),
            Err(e) => host.send(
                "export.error",
                json!({
                    "code": e.code, "message": e.message, "diagnostics": [e],
                }),
            ),
        }
    }
}

fn field<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p[key].as_str().filter(|s| !s.is_empty())
}
fn load_fixture_or_project(path: &Path) -> Result<WaveformDataset, Diagnostic> {
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "ddec" | "ddea") {
        return load_waveform_fixture(path);
    }
    let summary = load_project_summary(path)?;
    let tick_seconds = summary
        .clocks
        .first()
        .map(|c| c.period)
        .filter(|&v| v > 0.0)
        .unwrap_or(1e-8);
    Ok(WaveformDataset {
        fixture_id: summary.project_id,
        timescale: Timescale {
            tick_seconds,
            ..Default::default()
        },
        ..Default::default()
    })
}
