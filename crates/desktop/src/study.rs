//! 只读还原专项采样和实际门极。校验整个流后才向示波器发布，绝不执行快照。
use anyhow::{Context, Result, ensure};
use ddea_app::{
    SampleSide, SignalDescriptor, SignalQuantity, SignalSeries, WaveformDataset, WaveformSample,
};
use ddea_record::study;
use serde_json::{Value, json};
use std::{fs::File, io::Read, path::Path};

const PFC_PERIOD_NS: u64 = 20_000;
const LLC_TICK: f64 = 1e-10;

pub fn open(dir: &Path, expected: Option<&Value>) -> Result<Option<(Value, WaveformDataset)>> {
    // 常规、旧版及 C-Block 目录均沿用原加载器。未指定批次时仅探测清单。
    if expected.is_none() {
        let manifest = dir.join("manifest.json");
        if !manifest.is_file() || !dir.join("snapshot.json").is_file() {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        const MAX: u64 = 2 * 1024 * 1024;
        File::open(manifest)?
            .take(MAX + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= MAX, "运行清单超过读取限制。");
        let probe: Value = serde_json::from_slice(&bytes).context("运行清单无法识别。")?;
        if probe["format"] != study::FORMAT {
            return Ok(None);
        }
    }
    let mut traces = Traces::default();
    let m = study::read(dir, &mut |row| {
        if row.get("sample").is_some() {
            traces.pfc(row)
        } else {
            traces.llc(row)
        }
    })?;
    if let Some(expected) = expected {
        for key in ["kind", "runId", "caseId"] {
            ensure!(expected[key] == m[key], "批次与运行清单的 {key} 不匹配。");
        }
        for key in ["framesSha256", "snapshotSha256"] {
            ensure!(
                expected[key].is_null() || expected[key] == m[key],
                "批次与运行清单的 {key} 不匹配。"
            );
        }
    }
    let pfc = m["kind"] == "pfc";
    ensure!(traces.first_tick.is_some() == pfc, "专项帧与类别不一致。");
    if let Some(first) = traces.first_tick {
        ensure!(m["summary"]["first_tick"] == first, "PFC 窗口起点不一致。");
    }
    traces.finish();
    let mut ds = traces.dataset;
    ds.fixture_id = m["runId"].as_str().context("运行标识缺失。")?.to_owned();
    ds.timescale.tick_seconds = if pfc { 1e-9 } else { LLC_TICK };
    let data = json!({
        "runId":m["runId"],"format":study::FORMAT,
        "engine":if pfc {"study-pfc/1"} else {"study-llc/1"},
        "study":{"caseId":m["caseId"],"kind":m["kind"],"summary":m["summary"]},
        "sourcePath":dir,"status":"completed","isComplete":true,"simulated":true,
        "hasWaveforms":true,"verifiedPrefixD":m["D"],"lastCommitS":m["S"],
        "inferredCrash":false,"hasGap":false,"hasPartialTail":false,"diagnostics":[]
    });
    Ok(Some((data, ds)))
}

#[derive(Default)]
struct Traces {
    dataset: WaveformDataset,
    first_tick: Option<u64>,
    end: f64,
}

fn number(row: &Value, key: &str) -> Result<f64> {
    row[key]
        .as_f64()
        .filter(|v| v.is_finite())
        .with_context(|| format!("缺少有限数值 {key}。"))
}
fn tick(row: &Value, key: &str) -> Result<u64> {
    row[key]
        .as_u64()
        .with_context(|| format!("缺少非负整数 {key}。"))
}
fn flag(row: &Value, key: &str) -> Result<bool> {
    row[key]
        .as_bool()
        .with_context(|| format!("缺少布尔标记 {key}。"))
}

impl Traces {
    fn series(&mut self, id: &str, name: &str, unit: &str) -> &mut Vec<WaveformSample> {
        let signals = &mut self.dataset.signals;
        let index = signals
            .iter()
            .position(|s| s.descriptor.id == id)
            .unwrap_or_else(|| {
                let quantity = match unit {
                    "V" => SignalQuantity::Voltage,
                    "A" => SignalQuantity::Current,
                    "Hz" => SignalQuantity::Frequency,
                    "ns" => SignalQuantity::Time,
                    "" => SignalQuantity::Logic,
                    _ => SignalQuantity::Dimensionless,
                };
                signals.push(SignalSeries {
                    descriptor: SignalDescriptor {
                        id: id.into(),
                        name: name.into(),
                        quantity,
                        unit: if unit.is_empty() { "1" } else { unit }.into(),
                        kind: if unit.is_empty() {
                            "discrete"
                        } else {
                            "analog"
                        }
                        .into(),
                    },
                    samples: Vec::new(),
                });
                signals.len() - 1
            });
        &mut signals[index].samples
    }

    fn point(&mut self, id: &str, name: &str, unit: &str, time: f64, value: f64, side: SampleSide) {
        self.series(id, name, unit)
            .push(WaveformSample { time, side, value });
    }

    // 每次跳变保留同一时刻的左右值，封波或长时间恒定不创建伪边沿。
    fn logic(&mut self, id: &str, name: &str, time: f64, on: bool) {
        let samples = self.series(id, name, "");
        let value = f64::from(on);
        if let Some(last) = samples.last() {
            if last.value == value {
                return;
            }
            samples.push(WaveformSample {
                time,
                side: SampleSide::Left,
                value: last.value,
            });
        }
        samples.push(WaveformSample {
            time,
            side: SampleSide::Right,
            value,
        });
    }

    fn finish(&mut self) {
        for series in &mut self.dataset.signals {
            if series.descriptor.quantity == SignalQuantity::Logic
                && let Some(last) = series.samples.last()
                && last.time < self.end
            {
                series.samples.push(WaveformSample {
                    time: self.end,
                    side: SampleSide::Left,
                    value: last.value,
                });
            }
        }
    }

    fn pfc(&mut self, row: &Value) -> Result<()> {
        let sample = &row["sample"];
        let gates = &row["gates"];
        let control = &row["control"];
        let index = tick(sample, "tick")?;
        let first = *self.first_tick.get_or_insert(index);
        ensure!(index >= first, "PFC 采样早于窗口起点。");
        let start_ns = index
            .checked_mul(PFC_PERIOD_NS)
            .context("PFC 周期起点越界。")?;
        let end_ns = start_ns
            .checked_add(PFC_PERIOD_NS)
            .context("PFC 周期终点越界。")?;
        let offset = first * PFC_PERIOD_NS;
        let t = (start_ns - offset) as f64 * 1e-9;
        self.end = (end_ns - offset) as f64 * 1e-9;
        for (id, name, unit, value) in [
            ("vdc_v", "母线电压", "V", number(sample, "vdc_v")?),
            ("vac_v", "交流输入", "V", number(sample, "vac_v")?),
            (
                "boundary_current_a",
                "边界电流",
                "A",
                number(row, "boundary_current_a")?,
            ),
            (
                "current_a",
                "控制器采样电流",
                "A",
                number(sample, "current_a")?,
            ),
            (
                "reference_a",
                "电流参考",
                "A",
                number(control, "reference_a")?,
            ),
            ("duty", "占空比命令", "1", number(control, "duty")?),
            (
                "frequency_hz",
                "PLL 频率",
                "Hz",
                number(&row["pll"], "frequency_hz")?,
            ),
        ] {
            self.point(id, name, unit, t, value, SampleSide::Continuous);
        }
        self.point(
            "mean_current_a",
            "周期平均电流",
            "A",
            self.end,
            number(row, "mean_current_a")?,
            SampleSide::Left,
        );
        if !row["timed_current_a"].is_null() {
            self.point(
                "timed_current_a",
                "本拍锁存电流（周期末报告）",
                "A",
                self.end,
                number(row, "timed_current_a")?,
                SampleSide::Left,
            );
        }
        let blocked = flag(gates, "blocked")?;
        self.logic("blocked", "封波", t, blocked);
        self.logic("locked", "PLL 锁定", t, flag(&row["pll"], "locked")?);
        self.logic("fault", "故障输入", t, flag(sample, "fault")?);
        self.logic(
            "voltage_limited",
            "电压环限幅",
            t,
            flag(control, "voltage_limited")?,
        );
        self.logic(
            "current_limited",
            "电流环限幅",
            t,
            flag(control, "current_limited")?,
        );
        let segments = gates["segments"].as_array().context("PFC 门极段缺失。")?;
        ensure!((1..=16).contains(&segments.len()), "PFC 单拍门极段数异常。");
        let mut cursor = start_ns;
        for seg in segments {
            let end = tick(seg, "end_ns")?;
            ensure!(
                tick(seg, "start_ns")? == cursor && cursor < end && end <= end_ns,
                "PFC 门极区间有缺口或越界。"
            );
            let time = (cursor - offset) as f64 * 1e-9;
            for (hi, lo, hi_name, lo_name) in [
                ("fast_high", "fast_low", "高频桥臂上管", "高频桥臂下管"),
                ("line_high", "line_low", "工频桥臂上管", "工频桥臂下管"),
            ] {
                let (high, low) = (flag(seg, hi)?, flag(seg, lo)?);
                ensure!(
                    !(high && low || blocked && (high || low)),
                    "PFC 实际门极与封波或互锁冲突。"
                );
                self.logic(hi, hi_name, time, high);
                self.logic(lo, lo_name, time, low);
            }
            cursor = end;
        }
        ensure!(cursor == end_ns, "PFC 门极区间没有覆盖整拍。");
        Ok(())
    }

    fn llc(&mut self, row: &Value) -> Result<()> {
        let load = tick(row, "load_tick")?;
        let end = tick(row, "cycle_end_tick")?;
        let time = load as f64 * LLC_TICK;
        self.end = end as f64 * LLC_TICK;
        let measurement = &row["measurement"];
        let version = tick(row, "version")?;
        for (id, name, unit, value) in [
            ("actual_hz", "实际频率", "Hz", number(row, "actual_hz")?),
            ("shadow_hz", "影子频率", "Hz", number(row, "shadow_hz")?),
            ("version", "活动版本", "1", version as f64),
            (
                "feedback_gain",
                "反馈增益",
                "1",
                number(row, "feedback_gain")?,
            ),
        ] {
            self.point(id, name, unit, time, value, SampleSide::Right);
        }
        if !row["write_hz"].is_null() {
            self.point(
                "write_hz",
                "频率命令",
                "Hz",
                time,
                number(row, "write_hz")?,
                SampleSide::Right,
            );
        }
        self.point(
            "gain",
            "周期增益",
            "1",
            self.end,
            number(measurement, "gain")?,
            SampleSide::Left,
        );
        let high = tick(row, "high_tick")?;
        let low = tick(row, "low_tick")?;
        let off = tick(row, "high_off_tick")?;
        ensure!(
            load < high && high < off && off < low && low < end,
            "LLC 门极次序错误。"
        );
        for (i, (at, gate)) in [(load, "off"), (high, "high"), (off, "off"), (low, "low")]
            .iter()
            .enumerate()
        {
            let e = &row["edges"][i];
            ensure!(
                e["tick"] == *at && e["gate"] == *gate && e["version"] == version,
                "LLC 门极边沿与活动周期不一致。"
            );
            self.logic(
                "gate_high",
                "上管实际门极",
                *at as f64 * LLC_TICK,
                *gate == "high",
            );
            self.logic(
                "gate_low",
                "下管实际门极",
                *at as f64 * LLC_TICK,
                *gate == "low",
            );
        }
        for (arm, at, label) in [("high", high, "上管"), ("low", low, "下管")] {
            let probe = &measurement[arm];
            ensure!(
                probe["tick"] == at && probe["side"] == "left",
                "LLC 开通探针没有对齐 t⁻。"
            );
            for (key, unit, title) in [
                ("vds_v", "V", "Vds"),
                ("current_a", "A", "电流"),
                ("margin_ns", "ns", "ZVS 裕量"),
            ] {
                self.point(
                    &format!("{arm}.{key}"),
                    &format!("{label}开通前 {title}"),
                    unit,
                    at as f64 * LLC_TICK,
                    number(probe, key)?,
                    SampleSide::Left,
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn pfc_preserves_actual_gates_and_distinguishes_current_sources() -> Result<()> {
        let mut row = json!({
            "sample":{"tick":4,"fault":false,"vac_v":220,"vdc_v":400,"current_a":3},
            "boundary_current_a":4,"mean_current_a":2,"timed_current_a":1,
            "pll":{"frequency_hz":50,"locked":true},
            "control":{"reference_a":3.5,"duty":0.67,"voltage_limited":false,"current_limited":true},
            "gates":{"blocked":false,"segments":[
                {"start_ns":80000,"end_ns":84000,"fast_high":false,"fast_low":false,"line_high":false,"line_low":true},
                {"start_ns":84000,"end_ns":100000,"fast_high":true,"fast_low":false,"line_high":false,"line_low":true}
            ]}
        });
        let mut traces = Traces::default();
        traces.pfc(&row)?;
        traces.finish();
        let channel = |id: &str| {
            &traces
                .dataset
                .signals
                .iter()
                .find(|v| v.descriptor.id == id)
                .unwrap()
                .samples
        };
        for (id, value) in [
            ("current_a", 3.),
            ("mean_current_a", 2.),
            ("timed_current_a", 1.),
            ("boundary_current_a", 4.),
        ] {
            assert_eq!(channel(id)[0].value, value);
        }
        let high = channel("fast_high");
        assert_eq!(
            (high[1].side, high[2].side),
            (SampleSide::Left, SampleSide::Right)
        );
        assert_eq!((high[1].value, high[2].value), (0., 1.));
        assert_eq!(high[1].time, high[2].time);
        assert!((high[2].time - 4e-6).abs() < 1e-18);
        assert!((high[3].time - 20e-6).abs() < 1e-18);
        row["gates"]["blocked"] = true.into();
        assert!(Traces::default().pfc(&row).is_err());
        row["gates"]["blocked"] = false.into();
        row["gates"]["segments"][1]["start_ns"] = 84001.into();
        assert!(Traces::default().pfc(&row).is_err());
        Ok(())
    }

    #[test]
    fn opens_verified_study_and_rejects_wrong_case_or_modified_frames() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        assert!(open(dir, None)?.is_none());
        let case = json!({"format":"ddea.study/1","kind":"llc","config":{},"caseId":"x","seed":0});
        let mut writer = study::Writer::create(dir, &case, "actual")?;
        for i in 0..65 {
            let t = i * 100;
            let probe = |tick| json!({"tick":tick,"side":"left","vds_v":0.07,"current_a":-3,"margin_ns":0.45});
            writer.push(&json!({
                "s":i+1,"load_tick":t,"cycle_end_tick":t+100,"period_ticks":100,
                "high_tick":t+2,"high_off_tick":t+50,"low_tick":t+52,
                "actual_hz":1e8,"shadow_hz":1e8,"write_hz":null,"feedback_gain":1,"version":3,
                "edges":[{"tick":t,"gate":"off","version":3},{"tick":t+2,"gate":"high","version":3},
                         {"tick":t+50,"gate":"off","version":3},{"tick":t+52,"gate":"low","version":3}],
                "measurement":{"gain":0.95,"high":probe(t+2),"low":probe(t+52)}
            }))?;
        }
        let manifest = writer.finish(dir, &Ok(json!({"actual_hz":1e8})), false)?;
        let (data, ds) = open(dir, Some(&manifest))?.unwrap();
        assert_eq!(data["verifiedPrefixD"], 65);
        assert_eq!(data["study"]["caseId"], "x");
        assert_eq!(data["study"]["summary"], manifest["summary"]);
        let high = &ds
            .signals
            .iter()
            .find(|s| s.descriptor.id == "high.vds_v")
            .unwrap()
            .samples;
        assert_eq!(high.len(), 65);
        assert_eq!((high[0].time, high[0].side), (2e-10, SampleSide::Left));
        for field in ["runId", "caseId", "kind", "snapshotSha256", "framesSha256"] {
            let mut bad = manifest.clone();
            bad[field] = "wrong".into();
            assert!(open(dir, Some(&bad)).is_err());
        }
        assert!(open(dir, None)?.is_some());
        let frames = dir.join("frames.jsonl");
        let text = fs::read_to_string(&frames)?;
        fs::write(&frames, text.replacen("0.95", "0.96", 1))?;
        assert!(open(dir, None).is_err());
        Ok(())
    }
}
