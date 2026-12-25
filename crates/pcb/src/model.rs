use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub type Point = [f64; 2];
pub type Ring = Vec<Point>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub code: String,
    pub stage: String,
    pub severity: String,
    pub message: String,
    pub suggestion: String,
    pub object: Option<String>,
    pub net: Option<String>,
}

impl Diagnostic {
    pub fn new(
        code: &str,
        stage: &str,
        message: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            stage: stage.into(),
            severity: "error".into(),
            message: message.into(),
            suggestion: suggestion.into(),
            object: None,
            net: None,
        }
    }
    pub fn at(mut self, id: impl Into<String>) -> Self {
        self.object = Some(id.into());
        self
    }
    pub fn warning(mut self) -> Self {
        self.severity = "warning".into();
        self
    }
    pub fn on_net(mut self, net: impl Into<String>) -> Self {
        self.net = Some(net.into());
        self
    }
    pub fn cancelled() -> Self {
        Self::new(
            "pcb.cancelled",
            "job",
            "已取消 PCB 分析",
            "上次完整结果仍可打开",
        )
    }
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}。{}", self.code, self.message, self.suggestion)?;
        if let Some(id) = &self.object {
            write!(f, "（{}）", id)?;
        }
        Ok(())
    }
}
impl std::error::Error for Diagnostic {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Board {
    pub version: String,
    pub sha256: String,
    pub thickness_m: Option<f64>,
    pub layers: Vec<Layer>,
    pub outline: Vec<Ring>,
    pub copper: Vec<Copper>,
    pub holes: Vec<Hole>,
    pub ties: Vec<Vec<String>>,
    pub diagnostics: Vec<Diagnostic>,
    pub footprints: usize,
    pub zones: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    pub name: String,
    pub z_m: Option<f64>,
    pub thickness_m: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Copper {
    pub id: String,
    pub net: String,
    pub layer: usize,
    pub kind: String,
    pub polygon: Ring,
    pub pad: Option<Pad>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pad {
    pub reference: String,
    pub pin: String,
    pub center: Point,
    pub schematic_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hole {
    pub id: String,
    pub center: Point,
    pub diameter_m: f64,
    pub plated: bool,
    pub layers: [usize; 2],
    pub net: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mesh {
    pub nodes: Vec<Point>,
    pub triangles: Vec<Triangle>,
    pub barrels: Vec<Barrel>,
    pub equipotential: Vec<Vec<usize>>,
    pub inlet: Vec<usize>,
    pub outlet: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Triangle {
    pub nodes: [usize; 3],
    pub layer: usize,
    pub thickness_m: f64,
    /// 索引对应冻结板的 copper，重叠铜只产生一次电导。
    pub sources: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Barrel {
    pub id: String,
    pub nodes: [usize; 2],
    pub layers: [usize; 2],
    pub length_m: f64,
    pub diameter_m: f64,
    pub plating_m: f64,
}
