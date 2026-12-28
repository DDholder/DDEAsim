//! 所有实例读取同一份电气截面，根端口只在自己的采样任务上更新。
use super::*;

enum Source {
    Voltage(String, String),
    Current(String, f64),
    Stimulus(Vec<(u64, f64)>),
}

pub(super) struct Measurement {
    pub(super) id: String,
    cycle: u64,
    source: Source,
}

impl Measurement {
    pub(super) fn new(plan: &Value, value: &Value) -> Result<Self> {
        let control = &plan["controlPlan"];
        let id = key(value, "portId")?;
        let port = rows(control, "ports")?
            .iter()
            .find(|v| root(v) && v["portId"] == id)
            .with_context(|| format!("缺少根测量端口 {id}。"))?;
        let task = rows(control, "tasks")?
            .iter()
            .find(|v| root(v) && v["clockId"] == port["clockId"])
            .with_context(|| format!("测量端口 {id} 未指定时钟。"))?;
        let cycle = control_ticks(task["period"].as_f64().context("测量缺少周期。")?)?;
        ensure!(cycle > 0, "测量端口 {id} 的周期必须为正。");
        let normalize = |k| -> Result<String> {
            let node = key(value, k)?;
            Ok(if plan["referenceDomains"][node] == node {
                "0"
            } else {
                node
            }
            .into())
        };
        let source = match key(value, "kind")? {
            "voltage" => Source::Voltage(normalize("p")?, normalize("n")?),
            "current" => Source::Current(
                key(value, "component")?.into(),
                value["sign"].as_f64().context("电流测量未指定方向。")?,
            ),
            "stimulus" => {
                let mut points = vec![(0, value["initial"].as_f64().context("激励缺少初值。")?)];
                for change in value["changes"].as_array().into_iter().flatten() {
                    points.push((
                        control_ticks(change["time"].as_f64().context("激励缺少变化时刻。")?)?,
                        change["value"].as_f64().context("激励缺少变化值。")?,
                    ));
                }
                Source::Stimulus(points)
            }
            _ => anyhow::bail!("端口 {id} 的测量类型不受支持。"),
        };
        Ok(Self {
            id: id.into(),
            cycle,
            source,
        })
    }

    pub(super) fn instant(
        &self,
        tick: u64,
        plant: &Transient,
        stop: Option<&ddea_kernel::AdvanceStop>,
    ) -> Result<f64> {
        let v = match &self.source {
            Source::Voltage(p, n) => {
                let sample = stop
                    .and_then(|s| s.left.as_ref())
                    .unwrap_or_else(|| plant.settled());
                voltage(sample, p)? - voltage(sample, n)?
            }
            Source::Current(id, sign) => {
                let readings;
                let currents = if let Some(left) = stop.and_then(|s| s.left_currents.as_ref()) {
                    left
                } else {
                    readings = plant.feedback_currents([id.as_str()])?;
                    &readings
                };
                sign * currents
                    .get(id)
                    .with_context(|| format!("采样支路 {id} 不存在。"))?
            }
            Source::Stimulus(points) => {
                points[points.partition_point(|&(time, _)| time <= tick) - 1].1
            }
        };
        ensure!(v.is_finite(), "端口 {} 的采样值不是有限数。", self.id);
        Ok(v)
    }
}

pub(super) fn capture(
    sensors: &[Measurement],
    tick: u64,
    plant: &Transient,
    values: &mut Storage,
) -> Result<()> {
    let point = plant.settled();
    let mut currents = None;
    for m in sensors.iter().filter(|m| tick.is_multiple_of(m.cycle)) {
        let v = match &m.source {
            Source::Voltage(p, n) => voltage(point, p)? - voltage(point, n)?,
            Source::Current(id, sign) => {
                if currents.is_none() {
                    currents = Some(
                        plant.feedback_currents(
                            sensors
                                .iter()
                                .filter(|m| tick.is_multiple_of(m.cycle))
                                .filter_map(|m| match &m.source {
                                    Source::Current(id, _) => Some(id.as_str()),
                                    _ => None,
                                }),
                        )?,
                    );
                }
                let reading = currents
                    .as_ref()
                    .and_then(|v| v.get(id))
                    .with_context(|| format!("端口 {} 找不到支路 {id} 的电流。", m.id))?;
                reading * sign
            }
            Source::Stimulus(points) => {
                points[points.partition_point(|&(time, _)| time <= tick) - 1].1
            }
        };
        ensure!(v.is_finite(), "端口 {} 的测量值不是有限数。", m.id);
        values.insert(m.id.clone(), v);
    }
    Ok(())
}
