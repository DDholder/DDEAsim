use super::*;
use std::cmp::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum SampleSide {
    #[default]
    Continuous,
    Left,
    Right,
}
impl SampleSide {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Continuous => "continuous",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
    pub(crate) fn decode(side: u8) -> Self {
        match side {
            1 => Self::Left,
            2 => Self::Right,
            _ => Self::Continuous,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum SignalQuantity {
    Voltage,
    Current,
    #[default]
    Dimensionless,
    Power,
    Energy,
    Frequency,
    Time,
    Logic,
    Register,
    Other,
}
impl SignalQuantity {
    pub fn as_str(self) -> &'static str {
        [
            "voltage",
            "current",
            "dimensionless",
            "power",
            "energy",
            "frequency",
            "time",
            "logic",
            "register",
            "other",
        ][self as usize]
    }
    pub(crate) fn decode(q: u8) -> Option<Self> {
        use SignalQuantity::*;
        [
            Voltage,
            Current,
            Dimensionless,
            Power,
            Energy,
            Frequency,
            Time,
            Logic,
            Register,
            Other,
        ]
        .get(q as usize)
        .copied()
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Timescale {
    pub time_unit: String,
    pub tick_seconds: f64,
    pub epoch_seconds: f64,
}
impl Default for Timescale {
    fn default() -> Self {
        Self {
            time_unit: "s".into(),
            tick_seconds: 1e-8,
            epoch_seconds: 0.0,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SignalDescriptor {
    pub id: String,
    pub name: String,
    pub quantity: SignalQuantity,
    pub unit: String,
    pub kind: String,
}
impl Default for SignalDescriptor {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            quantity: SignalQuantity::Dimensionless,
            unit: "1".into(),
            kind: "analog".into(),
        }
    }
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct WaveformSample {
    pub time: f64,
    #[serde(default)]
    pub side: SampleSide,
    pub value: f64,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SignalSeries {
    #[serde(flatten)]
    pub descriptor: SignalDescriptor,
    pub samples: Vec<WaveformSample>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventKey {
    #[serde(rename = "time")]
    pub time_s: f64,
    pub tick: u64,
    pub microstep: u32,
    pub priority: u32,
    pub stable_id: String,
    pub sequence: u64,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscreteEventRecord {
    /// 仅关联内存中的已校验通用 L1 计划，不修改原始事件或传输字段。
    #[serde(skip)]
    pub circuit_gate: Option<std::sync::Arc<crate::CircuitGate>>,
    #[serde(flatten)]
    pub key: EventKey,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub registers: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub state_changes: BTreeMap<String, Value>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AnalyticalReference {
    pub curve_type: String,
    pub window_start: f64,
    pub window_end: f64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub expected_mean: BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub expected_rms: BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, f64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WaveformDataset {
    pub schema_version: String,
    pub fixture_id: String,
    pub timescale: Timescale,
    pub signals: Vec<SignalSeries>,
    pub events: Vec<DiscreteEventRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analytical_reference: Option<AnalyticalReference>,
}
impl Default for WaveformDataset {
    fn default() -> Self {
        Self {
            schema_version: "1.0".into(),
            fixture_id: String::new(),
            timescale: Timescale::default(),
            signals: vec![],
            events: vec![],
            analytical_reference: None,
        }
    }
}
impl WaveformDataset {
    pub fn find_signal(&self, id: &str) -> Option<&SignalSeries> {
        self.signals.iter().find(|s| s.descriptor.id == id)
    }
}
pub fn normalize_si_unit(u: &str) -> &str {
    match u {
        "Ω" | "Ohm" => "ohm",
        _ => u,
    }
}
pub fn is_canonical_si_unit(u: &str) -> bool {
    matches!(
        u,
        "1" | "m"
            | "kg"
            | "s"
            | "A"
            | "K"
            | "mol"
            | "cd"
            | "rad"
            | "sr"
            | "Hz"
            | "N"
            | "Pa"
            | "J"
            | "W"
            | "C"
            | "V"
            | "F"
            | "ohm"
            | "S"
            | "Wb"
            | "T"
            | "H"
            | "°C"
            | "lm"
            | "lx"
            | "Bq"
            | "Gy"
            | "Sv"
            | "kat"
            | "rad/s"
            | "m/s"
            | "N*m"
    )
}
pub fn is_quantity_unit_compatible(q: SignalQuantity, u: &str) -> bool {
    use SignalQuantity::*;
    match q {
        Voltage => u == "V",
        Current => u == "A",
        Power => u == "W",
        Energy => u == "J",
        Time => u == "s",
        Frequency => matches!(u, "Hz" | "rad/s"),
        Dimensionless | Logic | Register => u == "1",
        Other => is_canonical_si_unit(u),
    }
}
pub fn is_valid_signal_kind(k: &str) -> bool {
    matches!(k, "analog" | "discrete" | "register")
}
pub fn encode_signal_kind(k: &str) -> u8 {
    match k {
        "discrete" => 1,
        "register" => 2,
        _ => 0,
    }
}
pub fn decode_signal_kind(k: u8) -> &'static str {
    match k {
        0 => "analog",
        1 => "discrete",
        2 => "register",
        _ => "",
    }
}
fn tail(k: &EventKey) -> (u32, u32, &str, u64) {
    (k.microstep, k.priority, &k.stable_id, k.sequence)
}
pub fn compare_same_timescale(a: &EventKey, b: &EventKey) -> Ordering {
    a.tick.cmp(&b.tick).then_with(|| tail(a).cmp(&tail(b)))
}
pub fn compare_physical_time(a: &EventKey, b: &EventKey, tol: f64) -> Ordering {
    if (a.time_s - b.time_s).abs() > tol {
        a.time_s.total_cmp(&b.time_s)
    } else {
        tail(a).cmp(&tail(b))
    }
}
