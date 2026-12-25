//! 演示卡只接收参数；厂商卡另以软件固有摘要锁定原件并转换。禁止外部包含。
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Model {
    path: String,
    version: String,
    sha256: String,
    pub subcircuit: String,
    pins: Vec<String>,
    compatibility: String,
}

pub(super) struct Die {
    pub netlist: String,
    pub vto: f64,
    pub kp: f64,
    pub vendor: bool,
}

fn number(token: &str, name: &str, range: std::ops::RangeInclusive<f64>) -> Result<f64> {
    let value = token
        .strip_prefix(name)
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| range.contains(v));
    value.with_context(|| format!("unsupported or missing model parameter {name}{token}"))
}

impl Model {
    pub fn load(&self, base: &Path) -> Result<Die> {
        ensure!(
            self.compatibility == "ngspice",
            "unsupported model compatibility; native ngspice required"
        );
        ensure!(
            self.pins == ["D", "G", "S"],
            "model.pins must map D G S in order"
        );
        let name = &self.subcircuit;
        ensure!(
            name.len() <= 48
                && name.starts_with(|c: char| c.is_ascii_alphabetic())
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "invalid model.subcircuit"
        );
        let path = Path::new(&self.path);
        ensure!(
            !self.path.contains(':')
                && path
                    .components()
                    .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
            "model.path must be relative to the configuration directory"
        );
        let base = base
            .canonicalize()
            .context("model base directory unreadable")?;
        let source = base
            .join(path)
            .canonicalize()
            .with_context(|| format!("model.path unreadable: {}", self.path))?;
        ensure!(
            source.starts_with(&base) && source.is_file(),
            "model.path must resolve to a local file inside base"
        );
        let mut text = String::new();
        File::open(&source)?
            .take(16385)
            .read_to_string(&mut text)
            .context("model must be UTF-8 text")?;
        ensure!(
            text.len() <= 16384 && text.is_ascii(),
            "oversized or unsupported model"
        );
        // Preserve the pinned digest across checkouts with Windows line endings.
        let text = text.replace("\r\n", "\n");
        ensure!(
            format!("{:x}", Sha256::digest(text.as_bytes())) == self.sha256,
            "model.sha256 mismatch (UTF-8 LF)"
        );
        self.parse(&text)
    }

    fn parse(&self, text: &str) -> Result<Die> {
        if self.subcircuit.eq_ignore_ascii_case(super::ti::PART) {
            ensure!(
                self.subcircuit == super::ti::PART,
                "请使用准确的 TI 器件型号"
            );
            return super::ti::convert(text, &self.version);
        }
        let rows: Vec<Vec<_>> = text
            .lines()
            .map(|s| s.split_ascii_whitespace().collect())
            .collect();
        ensure!(
            rows.len() == 8,
            "model requires exactly one Level-1 subcircuit; scripts and extra lines forbidden"
        );
        let name = self.subcircuit.as_str();
        ensure!(
            !self.version.is_empty() && rows[0] == ["*", "DDEA", "version", self.version.as_str()],
            "model.version mismatch"
        );
        ensure!(
            rows[1] == [".subckt", name, "D", "G", "S"] && rows[7] == [".ends", name],
            "model subcircuit or D G S pin mismatch"
        );
        ensure!(
            rows[2] == ["Mcore", "D", "G", "S", "S", "die", "L=1e-6", "W=1e-6"],
            "unsupported MOS geometry or pin mapping"
        );
        let [".model", "die", "NMOS", "(level=1", vto, kp, lambda] = rows[3].as_slice() else {
            anyhow::bail!("unsupported .model; expected native NMOS level=1 vto kp lambda")
        };
        let vto = number(vto, "vto=", 0.1..=20.)?;
        let kp = number(kp, "kp=", 1e-4..=1e4)?;
        let lambda = number(
            lambda.strip_suffix(')').context("unterminated .model")?,
            "lambda=",
            0.0..=1.,
        )?;
        let cap = |i: usize, pins: [&str; 3]| -> Result<f64> {
            ensure!(
                rows[i].len() == 4 && rows[i][..3] == pins,
                "model {} pins or capacitance missing",
                pins[0]
            );
            number(rows[i][3], "", 1e-15..=1e-5)
        };
        let cgs = cap(4, ["Cgs", "G", "S"])?;
        let cgd = cap(5, ["Cgd", "G", "D"])?;
        let cds = cap(6, ["Cds", "D", "S"])?;
        let netlist = format!(
            ".subckt {name} D G S\n\
            Mcore D G S S die L=1e-6 W=1e-6\n\
            .model die NMOS (level=1 vto={vto:e} kp={kp:e} lambda={lambda:e})\n\
            Cgs G S {cgs:e}\nCgd G D {cgd:e}\nCds D S {cds:e}\n.ends {name}\n"
        );
        Ok(Die {
            netlist,
            vto,
            kp,
            vendor: false,
        })
    }
}

#[test]
fn reject_unsafe_or_miswired_models_even_with_matching_digest() {
    let cfg: serde_json::Value =
        serde_json::from_str(include_str!("../../../../tests/platform/p4/double.json")).unwrap();
    let model: Model = serde_json::from_value(cfg["model"].clone()).unwrap();
    let source = include_str!("../../../../tests/platform/p4/demo.lib");
    for replacement in [
        ".control\nshell echo bad\n.endc",
        ".include arbitrary.lib",
        "Cgs S D 1e-9",
        "Cgs G S 1e-9;alter",
        "Cgs G S {script}",
        "Cgs G S inf",
    ] {
        assert!(
            model
                .parse(&source.replace("Cgs G S 1e-9", replacement))
                .is_err()
        );
    }
}
