use super::*;
use std::collections::BTreeSet;

mod llc;

pub(crate) fn project_error(e: anyhow::Error) -> Diagnostic {
    if let Some(ds) = e.downcast_ref::<ddea_project::Diagnostics>() {
        let mut items =
            ds.0.iter()
                .map(|d| Diagnostic::new(&d.code, &d.message).at(&d.pointer));
        if let Some(mut first) = items.next() {
            first.related = items.collect();
            return first;
        }
    }
    Diagnostic::new("input.json", e.to_string())
}

#[derive(Default)]
struct Issues(Vec<Diagnostic>);
impl Issues {
    fn check<T>(&mut self, result: Result<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(e) => {
                self.0.extend(e.into_list());
                None
            }
        }
    }
    fn finish(self) -> Result<()> {
        let mut items = self.0.into_iter();
        if let Some(mut first) = items.next() {
            first.related = items.collect();
            return Err(first);
        }
        Ok(())
    }
}
fn invalid(code: &str, ptr: &str) -> Diagnostic {
    Diagnostic::new(code, format!("Invalid or missing value at {ptr}")).at(ptr)
}
fn required(v: &Value, k: &str, p: &str) -> Result<()> {
    if v.get(k).is_none() {
        Err(invalid("field.required", &format!("{p}/{k}")))
    } else {
        Ok(())
    }
}
fn string<'a>(v: &'a Value, k: &str, p: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid("field.required", &format!("{p}/{k}")))
}
pub(crate) fn timescale(v: &Value) -> Result<Timescale> {
    if !v.is_object() {
        return Err(invalid("field.object", "/timescale"));
    }
    let mut issues = Issues::default();
    if issues
        .check(string(v, "timeUnit", "/timescale"))
        .is_some_and(|unit| unit != "s")
    {
        issues
            .0
            .push(invalid("unit.invalid", "/timescale/timeUnit"));
    }
    if issues
        .check(required(v, "tickSeconds", "/timescale"))
        .is_some()
        && !v["tickSeconds"].as_f64().is_some_and(|n| n > 0.)
    {
        issues
            .0
            .push(invalid("timescale.tick_seconds", "/timescale/tickSeconds"));
    }
    if v.get("epochSeconds").is_some_and(|x| !x.is_number()) {
        issues.0.push(invalid(
            "timescale.epoch_seconds",
            "/timescale/epochSeconds",
        ));
    }
    issues.finish()?;
    serde_json::from_value(v.clone())
        .map_err(|_| invalid("timescale.epoch_seconds", "/timescale/epochSeconds"))
}
pub(crate) fn descriptor(v: &Value, i: usize) -> Result<SignalDescriptor> {
    let p = format!("/signals/{i}");
    if !v.is_object() {
        return Err(invalid("field.object", &p));
    }
    let mut issues = Issues::default();
    let id = issues.check(string(v, "id", &p)).unwrap_or_default();
    let err = |code: &str, k: &str| invalid(code, &format!("{p}/{k}")).signal(id);
    let field = |key| string(v, key, &p).map_err(|d| d.signal(id));
    let name = issues.check(field("name")).unwrap_or_default();
    let quantity = issues.check(field("quantity").and_then(|_| {
        serde_json::from_value(v["quantity"].clone())
            .map_err(|_| err("quantity.invalid", "quantity"))
    }));
    let unit = issues.check(field("unit")).map(normalize_si_unit);
    if let Some(unit) = unit {
        if !is_canonical_si_unit(unit) {
            issues.0.push(err("unit.invalid", "unit"));
        } else if quantity.is_some_and(|q| !is_quantity_unit_compatible(q, unit)) {
            issues.0.push(err("unit.mismatch", "unit"));
        }
    }
    let kind = match v.get("kind") {
        None => "analog",
        Some(k) => issues
            .check(
                k.as_str()
                    .filter(|k| is_valid_signal_kind(k))
                    .ok_or_else(|| err("kind.invalid", "kind")),
            )
            .unwrap_or_default(),
    };
    issues.finish()?;
    Ok(SignalDescriptor {
        id: id.into(),
        name: name.into(),
        quantity: quantity.unwrap_or_default(),
        unit: unit.unwrap_or_default().into(),
        kind: kind.into(),
    })
}
fn validate_samples(s: &SignalSeries, i: usize) -> Result<()> {
    use SampleSide::*;
    let samples = &s.samples;
    let id = &s.descriptor.id;
    let err = |code: &str, j: usize, field: &str| {
        invalid(code, &format!("/signals/{i}/samples/{j}/{field}")).signal(id)
    };
    if samples.is_empty() {
        return Err(invalid("samples.empty", &format!("/signals/{i}/samples")).signal(id));
    }
    for (j, x) in samples.iter().enumerate() {
        if !x.time.is_finite() || x.time < 0. {
            return Err(err("sample.time", j, "time"));
        }
        if !x.value.is_finite() {
            return Err(err("sample.value", j, "value"));
        }
        if j > 0 {
            let p = samples[j - 1];
            if x.time < p.time {
                return Err(err("sample.order", j, "time"));
            }
            if x.time == p.time && (p.side, x.side) != (Left, Right) {
                return Err(err(
                    if x.side == p.side {
                        "side.duplicate"
                    } else {
                        "side.order"
                    },
                    j,
                    "side",
                ));
            }
        }
    }
    for (j, x) in samples.iter().enumerate() {
        let paired = match x.side {
            Continuous => true,
            Left => samples
                .get(j + 1)
                .is_some_and(|y| y.time == x.time && y.side == Right),
            Right => j > 0 && samples[j - 1].time == x.time && samples[j - 1].side == Left,
        };
        if !paired {
            return Err(err("side.unpaired", j, "side"));
        }
    }
    Ok(())
}
pub fn validate_waveform_dataset(ds: &WaveformDataset) -> Result<()> {
    if ds.schema_version != "1.0" {
        return Err(invalid("version.unsupported", "/schemaVersion"));
    }
    if ds.fixture_id.trim().is_empty() {
        return Err(invalid("field.required", "/fixtureId"));
    }
    timescale(&json!(ds.timescale))?;
    let mut seen = BTreeSet::new();
    for (i, s) in ds.signals.iter().enumerate() {
        descriptor(&json!(s.descriptor), i)?;
        if !seen.insert(&s.descriptor.id) {
            return Err(
                invalid("signal.duplicate", &format!("/signals/{i}/id")).signal(&s.descriptor.id)
            );
        }
        validate_samples(s, i)?;
    }
    Ok(())
}
fn schema_version(doc: &Value) -> Result<()> {
    let version = string(doc, "schemaVersion", "")?;
    if version != "1.0" {
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let valid = version
            .split_once('.')
            .is_some_and(|(a, b)| digits(a) && digits(b));
        return Err(invalid(
            if valid {
                "version.unsupported"
            } else {
                "version.invalid"
            },
            "/schemaVersion",
        ));
    }
    Ok(())
}
fn decode_fixture(mut doc: Value) -> Result<WaveformDataset> {
    if !doc.is_object() {
        return Err(invalid("field.object", ""));
    }
    if doc["schema"] == "ddea.llc/1" {
        return llc::decode(&doc);
    }
    let mut issues = Issues::default();
    issues.check(schema_version(&doc));
    let fixture_id = issues
        .check(string(&doc, "fixtureId", ""))
        .unwrap_or_default()
        .into();
    let scale =
        issues.check(required(&doc, "timescale", "").and_then(|_| timescale(&doc["timescale"])));
    let tick = scale.as_ref().map(|s| s.tick_seconds);
    let mut ds = WaveformDataset {
        fixture_id,
        timescale: scale.unwrap_or_default(),
        ..Default::default()
    };
    let mut seen = BTreeSet::new();
    let signals = issues.check(required(&doc, "signals", "").and_then(|_| {
        doc["signals"]
            .as_array()
            .ok_or_else(|| invalid("field.array", "/signals"))
    }));
    for (i, v) in signals.into_iter().flatten().enumerate() {
        let d = issues.check(descriptor(v, i));
        if !v.is_object() {
            continue;
        }
        let id = v["id"].as_str().unwrap_or_default();
        let p = format!("/signals/{i}");
        if !id.is_empty() && !seen.insert(id) {
            issues
                .0
                .push(invalid("signal.duplicate", &format!("{p}/id")).signal(id));
        }
        let Some(rows) = issues.check(
            required(v, "samples", &p)
                .map_err(|e| e.signal(id))
                .and_then(|_| {
                    v["samples"]
                        .as_array()
                        .ok_or_else(|| invalid("field.array", &format!("{p}/samples")).signal(id))
                }),
        ) else {
            continue;
        };
        let mut samples = Vec::with_capacity(rows.len());
        for (j, row) in rows.iter().enumerate() {
            let bad = |k: &str, code: &str| {
                invalid(
                    if row.get(k).is_none() {
                        "field.required"
                    } else {
                        code
                    },
                    &format!("{p}/samples/{j}/{k}"),
                )
                .signal(id)
            };
            if !row.is_object() {
                issues
                    .0
                    .push(invalid("field.object", &format!("{p}/samples/{j}")).signal(id));
                continue;
            }
            let time = issues.check(
                row["time"]
                    .as_f64()
                    .ok_or_else(|| bad("time", "sample.time")),
            );
            let side = issues.check(
                serde_json::from_value(row["side"].clone())
                    .map_err(|_| bad("side", "side.invalid")),
            );
            let value = issues.check(
                row["value"]
                    .as_f64()
                    .ok_or_else(|| bad("value", "sample.value")),
            );
            if let (Some(time), Some(side), Some(value)) = (time, side, value) {
                samples.push(WaveformSample { time, side, value });
            }
        }
        let Some(d) = d else {
            continue;
        };
        if samples.len() != rows.len() {
            continue;
        }
        let series = SignalSeries {
            descriptor: d,
            samples,
        };
        issues.check(validate_samples(&series, i));
        ds.signals.push(series);
    }
    let events = issues.check(required(&doc, "events", "").and_then(|_| {
        doc["events"]
            .as_array_mut()
            .ok_or_else(|| invalid("field.array", "/events"))
    }));
    for (i, v) in events.into_iter().flatten().enumerate() {
        if let Some(event) = issues.check(decode_event(v, i, tick)) {
            ds.events.push(event);
        }
    }
    if let Some(v) = doc.get("analyticalReference") {
        ds.analytical_reference = issues.check(decode_reference(v));
    }
    issues.finish()?;
    Ok(ds)
}
fn decode_event(v: &mut Value, i: usize, scale: Option<f64>) -> Result<DiscreteEventRecord> {
    let p = format!("/events/{i}");
    let error = |code: &str, k: &str| invalid(code, &format!("{p}/{k}"));
    if !v.is_object() {
        return Err(invalid("field.object", &p));
    }
    let tick = v["tick"].as_u64();
    let time = v["time"].as_f64();
    let dt = scale.unwrap_or_default();
    if v.get("tick").is_some() && tick.is_none() {
        return Err(error("field.invalid", "tick"));
    }
    if v.get("time").is_some() && !time.is_some_and(|t| t >= 0.) {
        return Err(error("field.invalid", "time"));
    }
    match (tick, time) {
        (Some(k), Some(t))
            if scale.is_some() && (t - k as f64 * dt).abs() > 1e-12 * t.abs().max(1.) =>
        {
            return Err(error("event.timescale_mismatch", "time"));
        }
        (Some(k), None) => v["time"] = json!(k as f64 * dt),
        (None, Some(t)) if dt > 0. => v["tick"] = json!((t / dt).round() as u64),
        (None, None) => return Err(error("field.required", "time")),
        _ => {}
    }
    for k in ["microstep", "priority", "sequence"] {
        required(v, k, &p)?;
        if !v[k]
            .as_u64()
            .is_some_and(|n| k == "sequence" || n <= u32::MAX as u64)
        {
            return Err(error("field.invalid", k));
        }
    }
    string(v, "stableId", &p)?;
    if v.get("source")
        .is_some_and(|v| v.as_str().is_none_or(|s| s.trim().is_empty()))
    {
        return Err(error("field.invalid", "source"));
    }
    for k in ["registers", "stateChanges"] {
        if v.get(k).is_some_and(|x| !x.is_object()) {
            return Err(error("field.object", k));
        }
    }
    serde_json::from_value(v.take()).map_err(|_| error("field.invalid", "source"))
}
fn decode_reference(v: &Value) -> Result<AnalyticalReference> {
    let p = "/analyticalReference";
    if !v.is_object() {
        return Err(invalid("field.object", p));
    }
    string(v, "curveType", p)?;
    for k in ["windowStart", "windowEnd"] {
        if !v[k].is_number() {
            return Err(invalid("field.required", &format!("{p}/{k}")));
        }
    }
    for field in ["expectedMean", "expectedRms", "params"] {
        if let Some(map) = v.get(field) {
            let values = map
                .as_object()
                .ok_or_else(|| invalid("field.object", &format!("{p}/{field}")))?;
            for (key, value) in values {
                if !value.is_number() {
                    let escaped = key.replace('~', "~0").replace('/', "~1");
                    return Err(invalid("field.invalid", &format!("{p}/{field}/{escaped}")));
                }
            }
        }
    }
    let r: AnalyticalReference =
        serde_json::from_value(v.clone()).map_err(|_| invalid("field.invalid", p))?;
    if r.window_end <= r.window_start {
        return Err(invalid("window.invalid", "/analyticalReference/windowEnd"));
    }
    Ok(r)
}

// Error path only: index each visited container once. Re-parsing an entire
// trace for every malformed sample would make diagnostic generation quadratic.
fn locate(text: &str, first: &mut Diagnostic) {
    use serde_json::value::RawValue;
    use std::collections::HashMap;
    let breaks: Vec<_> = text.match_indices('\n').map(|(i, _)| i).collect();
    let mut arrays = HashMap::new();
    let mut objects = HashMap::new();
    let line = |s: &str| {
        let offset = s.as_ptr() as usize - text.as_ptr() as usize;
        1 + breaks.partition_point(|&i| i < offset)
    };
    let mut resolve = |pointer: &str| {
        let mut current = text.trim_start();
        for part in pointer.split('/').skip(1) {
            let next = if current.starts_with('[') {
                let items = arrays.entry(current.as_ptr()).or_insert_with(|| {
                    serde_json::from_str::<Vec<&RawValue>>(current).unwrap_or_default()
                });
                part.parse::<usize>().ok().and_then(|i| items.get(i))
            } else {
                let fields = objects.entry(current.as_ptr()).or_insert_with(|| {
                    serde_json::from_str::<BTreeMap<String, &RawValue>>(current).unwrap_or_default()
                });
                fields.get(&part.replace("~1", "/").replace("~0", "~"))
            };
            let Some(&next) = next else { break };
            current = next.get();
        }
        line(current)
    };
    first.line = resolve(&first.pointer);
    for d in &mut first.related {
        d.line = resolve(&d.pointer);
    }
}
pub fn parse_waveform_fixture(text: &str) -> Result<WaveformDataset> {
    let text = text.trim_start_matches('\u{feff}');
    let doc = ddea_project::parse_json(text.as_bytes()).map_err(|e| {
        let mut d = project_error(e);
        d.line = d
            .message
            .rsplit_once(" at line ")
            .and_then(|(_, s)| s.split_whitespace().next()?.parse().ok())
            .unwrap_or(1);
        if let Some(key) = d
            .message
            .strip_prefix("Duplicate JSON key: ")
            .and_then(|s| s.split_once(" at line "))
            .and_then(|(s, _)| serde_json::from_str::<String>(s).ok())
        {
            d.pointer = format!("/{key}");
        }
        d
    })?;
    decode_fixture(doc).map_err(|mut d| {
        locate(text, &mut d);
        d
    })
}
pub fn load_waveform_fixture(path: &Path) -> Result<WaveformDataset> {
    if !path.is_file() {
        return Err(Diagnostic::new(
            "input.file",
            format!("Expected regular file: {}", path.display()),
        ));
    }
    parse_waveform_fixture(
        &fs::read_to_string(path).map_err(|e| Diagnostic::new("input.read", e.to_string()))?,
    )
}
pub use load_waveform_fixture as load_fixture;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectClockSummary {
    pub clock_id: String,
    pub period: f64,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectPortSummary {
    pub port_id: String,
    pub name: String,
    pub direction: String,
    pub kind: String,
    pub dtype: String,
    pub width: u64,
    pub unit: String,
    pub clock_id: String,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectSummary {
    pub source_path: PathBuf,
    pub project_id: String,
    pub kind: String,
    pub schema_version: String,
    pub interface_version: String,
    pub clocks: Vec<ProjectClockSummary>,
    pub ports: Vec<ProjectPortSummary>,
    pub experiment: Value,
}
pub fn load_project_summary(path: &Path) -> Result<ProjectSummary> {
    let p = ddea_project::read_project(path).map_err(project_error)?;
    ddea_project::validate_project(&p).map_err(project_error)?;
    let mut summary: ProjectSummary = serde_json::from_value(p.document)
        .map_err(|e| Diagnostic::new("input.json", e.to_string()))?;
    summary.source_path = path.into();
    if summary.experiment.is_null() {
        summary.experiment = json!({});
    }
    for port in &mut summary.ports {
        port.unit = normalize_si_unit(&port.unit).into();
    }
    Ok(summary)
}
