//! 以已核验的稳态场或最后一次已提交热状态冻结输出回路的等效工作温度。
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Temperature {
    pub run_id: String,
    pub input_digest: String,
    pub manifest_hash: String,
    pub board_sha256: String,
    pub study_digest: String,
    pub time_s: Option<f64>,
    pub mean_c: f64,
    pub coefficient_per_k: f64,
    pub checksum: String,
}
impl Temperature {
    fn checksum(&self) -> Result<String> {
        hash(&(
            "ddea.pcb.temperature/1",
            &self.run_id,
            &self.input_digest,
            &self.manifest_hash,
            &self.board_sha256,
            &self.study_digest,
            self.time_s,
            self.mean_c,
            self.coefficient_per_k,
        ))
    }
    pub(super) fn validate(&self, board: &Board) -> Result<()> {
        if self.checksum != self.checksum()?
            || self.board_sha256 != board.sha256
            || Uuid::parse_str(&self.run_id).is_err()
            || !(-20.0..=105.).contains(&self.mean_c)
            || self.coefficient_per_k != 0.00393
            || self.time_s.is_some_and(|t| t <= 0. || !t.is_finite())
        {
            return Err(problem("temperature", "热态摘要、板号或等效铜温越界"));
        }
        Ok(())
    }
    pub(super) fn apply(&self, link: &mut pi::Interconnect) -> Result<()> {
        if link.temperature_c != 20. {
            return Err(problem(
                "temperature",
                "热态换算仅支持从 20 ℃ 的提取基准出发",
            ));
        }
        let k = 1. + (self.mean_c - 20.) * self.coefficient_per_k;
        // 导体几何不变时 R 和集肤极点均与电阻率成正比，L、C 保持不变。
        for r in link.network.resistance_ohm.iter_mut().flatten() {
            *r *= k;
        }
        for term in &mut link.network.skin {
            term.pole_rad_s *= k;
            term.delta_ohm *= k;
        }
        link.network.validate()?;
        link.temperature_c = self.mean_c;
        link.source_digest = hash(&(&link.source_digest, &self.checksum, &link.network))?;
        Ok(())
    }
}
pub fn set_temperature(base: &Frozen, exp: &mut Experiment, path: &Path) -> Result<()> {
    let Experiment::Output(p) = exp else {
        return Err(problem("temperature", "温度快照仅用于 EKA 输出端电源分析"));
    };
    let r = verify(path)?;
    if r.study_digest != base.digest()
        || !r.converged
        || !matches!(r.kind.as_str(), "thermal" | "feedback" | "transient")
    {
        return Err(problem(
            "temperature",
            "热源记录与基础板不匹配、计算未完成或未收敛",
        ));
    }
    let data: thermal::ThermalResult = archive::read(path, "result.json")?;
    let checkpoint = data.transient.as_ref().map(|s| &s.checkpoint);
    if data.board_sha256 != r.board_sha256
        || data.transient.as_ref().is_some_and(|s| !s.finished)
        || checkpoint.is_some_and(|c| c.temperature_c.len() < data.cells.len())
    {
        return Err(problem("temperature", "热场缺少已提交的整板温度"));
    }
    let mut sum = 0.;
    let mut area = 0.;
    for (i, c) in data.cells.iter().enumerate() {
        let t = checkpoint.map_or(c.temperature_c, |s| s.temperature_c[i]);
        sum += c.copper_area_m2 * t;
        area += c.copper_area_m2;
    }
    if area <= 0. {
        return Err(problem("temperature", "温度场中缺少铜单元"));
    }
    let mut temp = Temperature {
        run_id: r.run_id,
        input_digest: r.input_digest,
        manifest_hash: digest(&read_limited(&path.join("manifest.json"), 4 << 20)?),
        board_sha256: r.board_sha256,
        study_digest: r.study_digest,
        time_s: checkpoint.map(|c| c.time_s),
        mean_c: sum / area,
        coefficient_per_k: 0.00393,
        checksum: String::new(),
    };
    temp.checksum = temp.checksum()?;
    temp.validate(base.board())?;
    p.temperature = Some(temp);
    Ok(())
}
