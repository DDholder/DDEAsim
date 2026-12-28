//! 在 M2 的已接受控制拍注入。每档重建同一冻结电路，不复用上一档的末态。
use crate::feedback::FeedbackRun;
use anyhow::{Context, Result, ensure};
use ddea_control::injection::{Quantity, Sample, Stimulus};
use ddea_project::{canonical_json, circuit_plan, control_ticks, sha256};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Ports {
    instance: Vec<String>,
    command: String,
    enable: String,
    feedback: String,
    inductor: String,
}

struct Binding {
    ports: Ports,
    drive: String,
    diode: String,
    controller: String,
    current: usize,
    gate: usize,
}

fn rows<'a>(v: &'a Value, name: &str) -> Result<&'a [Value]> {
    v[name]
        .as_array()
        .map(Vec::as_slice)
        .with_context(|| format!("注入计划缺少 {name}。"))
}

fn negative_feedback(routes: &[Value], error: &Value, ports: &Ports, path: &Value) -> Result<()> {
    let params = &error["parameters"];
    let mut signs = (0, 0);
    for edge in routes
        .iter()
        .filter(|r| r["to"]["componentId"] == error["id"])
    {
        let pin = edge["to"]["portId"]
            .as_str()
            .context("误差求和端口缺失。")?;
        let i = pin
            .strip_prefix("in")
            .and_then(|x| x.parse::<usize>().ok())
            .and_then(|i| i.checked_sub(1))
            .context("误差求和输入端口无效。")?;
        let weight = params["weights"]
            .get(pin)
            .or_else(|| params["signs"].get(i))
            .map_or(Some(1.), Value::as_f64)
            .context("电压误差求和权重无效。")?;
        ensure!(
            edge["from"]["path"] == *path && edge["from"].get("componentId").is_none(),
            "电压误差仅允许参考和实际反馈两项。"
        );
        if edge["from"]["portId"] == ports.feedback && weight < 0. {
            signs.0 += 1;
        } else if edge["from"]["portId"] != ports.feedback && weight > 0. {
            signs.1 += 1;
        } else {
            anyhow::bail!("参考电压权重须为正，反馈电压权重须为负。");
        }
    }
    ensure!(signs == (1, 1), "电压误差需要唯一参考与反馈。");
    Ok(())
}

/// 只接受开关、续流二极管、电感和并联 RC 构成的单支路降压级。
/// 电感按从开关节点流向输出端的方向读取，换流时电流连续。
fn buck<'a>(plan: &'a Value, drive: &Value, sensor: &Value, inductor: &str) -> Result<&'a str> {
    let parts = rows(plan, "components")?;
    let part = |kind: &str| {
        parts
            .iter()
            .find(|v| v["type"] == kind)
            .with_context(|| format!("注入电路缺少 {kind}。"))
    };
    let source = part("Voltage")?;
    let switch = part("Switch")?;
    let diode = part("Diode")?;
    let l = part("L")?;
    let c = part("C")?;
    let r = part("R")?;
    let ground = &source["n"];
    ensure!(
        parts.len() == 6
            && source["value"].as_f64().is_some_and(|v| v > 0.)
            && switch["drive"] == *drive
            && switch["p"] == source["p"]
            && switch["n"] == diode["n"]
            && diode["p"] == *ground
            && l["id"] == inductor
            && l["p"] == switch["n"]
            && l["n"] == c["p"]
            && c["n"] == *ground
            && r["p"] == c["p"]
            && r["n"] == *ground
            && sensor["kind"] == "voltage"
            && sensor["p"] == c["p"]
            && sensor["n"] == *ground
            && c["p"] != source["p"],
        "注入仅支持单驱动 Buck 的正向电感电流及输出端电压反馈。"
    );
    diode["id"].as_str().context("续流二极管缺少标识。")
}

impl Binding {
    fn resolve(plan: &Value, spec: &Value) -> Result<Self> {
        let ports =
            Ports::deserialize(spec).context("请按实例路径指定命令、使能、反馈端口和电感。")?;
        let control = &plan["controlPlan"];
        let coupling = &plan["coupling"];
        let path = &spec["instance"];
        let routes = rows(control, "routes")?;
        let driver = &coupling["drivers"][0];
        ensure!(
            ports.instance.len() == 1
                && rows(control, "instances")?
                    .iter()
                    .filter(|v| v["kind"] == "control")
                    .count()
                    == 1
                && rows(control, "tasks")?
                    .iter()
                    .filter(|v| v["path"] == *path)
                    .count()
                    == 1
                && rows(coupling, "continuous")?.is_empty(),
            "注入试验要求单个直接相连的离散控制实例和唯一控制时钟。"
        );
        // 实例端口、根端口、载波、控制块和电气支路的标识彼此独立。
        let alias = |local: &str, from: &str, to: &str| {
            routes
                .iter()
                .find(|r| {
                    r[from]["path"] == *path
                        && r[from]["portId"] == local
                        && r[to]["path"].as_array().is_some_and(Vec::is_empty)
                })
                .map(|r| &r[to]["portId"])
                .with_context(|| format!("实例 {path} 的端口 {local} 未连接根端口。"))
        };
        ensure!(
            alias(&ports.command, "from", "to")? == &driver["dutyPort"]
                && alias(&ports.enable, "from", "to")? == &driver["enablePort"],
            "实例 {path} 的占空比或使能端口与驱动不符。"
        );
        let sense = alias(&ports.feedback, "to", "from")?;
        let sensors = rows(coupling, "measurements")?;
        ensure!(
            sensors.len() == 2
                && sensors.iter().any(|v| v["kind"] == "stimulus"
                    && v.get("changes")
                        .is_none_or(|a| a.as_array().is_some_and(Vec::is_empty))),
            "单支路 Buck 注入只允许固定参考量和电压反馈。"
        );
        let sensor = sensors
            .iter()
            .find(|v| v["portId"] == *sense)
            .context("缺少反馈端口对应的实际电压测量。")?;
        let diode = buck(plan, &driver["id"], sensor, &ports.inductor)?;
        let blocks = rows(control, "blocks")?;
        let source = |port: &str| {
            routes
                .iter()
                .find(|r| {
                    r["to"]["path"] == *path
                        && r["to"]["portId"] == port
                        && r["to"].get("componentId").is_none()
                        && r["from"]["path"] == *path
                })
                .and_then(|r| {
                    blocks
                        .iter()
                        .find(|v| v["id"] == r["from"]["componentId"] && v["path"] == *path)
                })
                .with_context(|| format!("找不到控制端口 {port} 的输出块。"))
        };
        let pi = source(&ports.command)?;
        let error = blocks
            .iter()
            .find(|v| v["path"] == *path && v["type"] == "Sum")
            .context("缺少电压误差求和块。")?;
        negative_feedback(routes, error, &ports, path)?;
        ensure!(
            blocks.len() == 3
                && matches!(pi["type"].as_str(), Some("PI" | "PID"))
                && source(&ports.enable)?["type"] == "Constant"
                && routes
                    .iter()
                    .any(|r| r["from"]["componentId"] == error["id"]
                        && r["to"]["componentId"] == pi["id"]
                        && r["to"]["portId"] == "in"),
            "请使用 M2 的电压误差、PI 或 PID 和固定使能构成闭环。"
        );
        let channels = rows(plan, "channels")?;
        let current = channels
            .iter()
            .position(|v| v["kind"] == "current" && v["component"] == ports.inductor)
            .context("未找到指定的电感电流。")?;
        let gate = channels
            .iter()
            .position(|v| v["kind"] == "gate" && v["drive"] == driver["id"])
            .context("未找到实际开关门极。")?;
        Ok(Self {
            ports,
            current,
            gate,
            drive: driver["id"].as_str().context("缺少驱动标识。")?.into(),
            diode: diode.into(),
            controller: format!("{}.out", pi["id"].as_str().context("缺少控制块标识。")?),
        })
    }
}

pub struct Bench {
    snapshot: Value,
    root: PathBuf,
    quantity: Quantity,
    period: u64,
    warmup: usize,
    binding: Binding,
    prefix: Vec<String>,
    run: Option<FeedbackRun>,
    previous: Option<Sample>,
    next: Option<(f64, f64, usize)>,
}

impl Bench {
    pub fn new(snapshot: &Value, root: &Path, spec: &Value) -> Result<Self> {
        let quantity = match spec["quantity"].as_str() {
            Some("loop_gain") => Quantity::NegativeFeedbackReturn,
            Some("plant") => Quantity::Plant,
            Some("closed_loop") => Quantity::ClosedLoop,
            _ => anyhow::bail!("未知的 L1 注入测量定义。"),
        };
        ensure!(
            spec["format"] == "ddea.l1-injection/1"
                && spec["unit"] == "1"
                && spec["direction"] == "add",
            "L1 注入仅支持 M2 Buck 的占空比正向叠加和输出电压反馈。"
        );
        let period = spec["periodPs"].as_u64().context("缺少注入拍周期。")?;
        let warmup = spec["warmupTicks"].as_u64().context("缺少预热拍数。")?;
        let plan = circuit_plan(snapshot)?;
        let exp = &snapshot["model"]["experiment"];
        ensure!(
            exp["wiringVersion"] != 2,
            "L1 注入需要 M2 单路 Buck 的联合控制时钟和明确的注入端口，无法在电气栅极上用逻辑门极替代实际过零。"
        );
        let coupling = &plan["coupling"];
        let driver = &coupling["drivers"][0];
        ensure!(
            period > 0
                && warmup <= 100_000
                && warmup + 1 < plan["samples"].as_u64().unwrap_or(0)
                && control_ticks(plan["samplePeriod"].as_f64().context("缺少采样周期。")?)?
                    == period
                && coupling["drivers"].as_array().is_some_and(|v| v.len() == 1)
                && driver["mode"] == "ideal"
                && control_ticks(1. / driver["frequency"].as_f64().context("载波频率缺失。")?)?
                    == period
                && ["step", "sources", "faults", "signals", "loads"]
                    .iter()
                    .all(|&k| exp.get(k).is_none()),
            "L1 注入需要固定工况、唯一理想 PWM、同周期控制和足够的预热时间。"
        );
        let binding = Binding::resolve(&plan, spec)?;
        Ok(Self {
            snapshot: snapshot.clone(),
            root: root.to_owned(),
            quantity,
            period,
            warmup: warmup as usize,
            binding,
            prefix: Vec::new(),
            run: None,
            previous: None,
            next: None,
        })
    }

    /// 一个周期包含两个端点。相邻周期共享边界的同一次测量，不能多触发一次 PI。
    pub fn cycle(
        &mut self,
        s: Stimulus,
        emit: &mut dyn FnMut(&Value) -> Result<()>,
    ) -> Result<Vec<Sample>> {
        let dt = self.period as f64 / 1e12;
        let ratio = s.period_s() / dt;
        let n = ratio.round();
        ensure!(
            (3.0..=100_000.).contains(&n)
                && (ratio - n).abs() <= n * 1e-13
                && s.amplitude.is_finite()
                && s.amplitude > 0.,
            "扰动频率必须对应整数个控制拍，每周期至少 3 拍，幅度必须为有限正值。"
        );
        let n = n as usize;
        let mut run = if s.cycle == 0 {
            self.previous = None;
            self.next = None;
            self.run = None;
            self.start(emit)?
        } else {
            ensure!(
                self.next == Some((s.omega_rad_s, s.amplitude, s.cycle)),
                "扰动频率、幅度或周期序号不连续。"
            );
            self.run.take().context("注入试验未启动或已失败。")?
        };
        let mut samples = Vec::with_capacity(n + 1);
        if let Some(last) = self.previous.take() {
            samples.push(Sample { t_s: 0., ..last });
        }
        for j in samples.len()..=n {
            let t_s = j as f64 * dt;
            let delta = if j == n { 0. } else { s.value(t_s) };
            let (sample, row) = self.step(&mut run, delta, false)?;
            emit(&row)?;
            samples.push(Sample { t_s, ..sample });
        }
        self.previous = samples.last().copied();
        self.next = Some((s.omega_rad_s, s.amplitude, s.cycle + 1));
        self.run = Some(run);
        Ok(samples)
    }

    fn start(&mut self, emit: &mut dyn FnMut(&Value) -> Result<()>) -> Result<FeedbackRun> {
        let mut run = FeedbackRun::new(&self.snapshot, &self.root)?;
        let mut prefix = Vec::with_capacity(self.warmup);
        for k in 0..self.warmup {
            let (_, row) = self.step(&mut run, 0., true)?;
            let digest = row["frameDigest"].as_str().context("预热帧缺少摘要。")?;
            if self.prefix.is_empty() {
                emit(&row)?;
            } else {
                ensure!(
                    self.prefix[k] == digest,
                    "L1 注入预热第 {k} 拍与首档不同，预期 {}，实际 {digest}。",
                    self.prefix[k]
                );
            }
            prefix.push(digest.to_owned());
        }
        self.prefix = prefix;
        Ok(run)
    }

    fn step(&self, run: &mut FeedbackRun, delta: f64, warmup: bool) -> Result<(Sample, Value)> {
        let mut captured = None;
        let b = &self.binding;
        let ports = &b.ports;
        let mut frame = run.step(&mut |path, tick, inputs, outputs| {
            ensure!(
                path == ports.instance && captured.is_none(),
                "第 {tick} ps 控制触发路径或次数异常。"
            );
            let feedback = inputs
                .get(&ports.feedback)
                .copied()
                .context("缺少电压反馈。")?;
            let enable = outputs
                .get(&ports.enable)
                .copied()
                .context("缺少使能命令。")?;
            let duty = outputs
                .get_mut(&ports.command)
                .context("缺少占空比命令。")?;
            let command = *duty;
            if !warmup {
                *duty = (command + delta).clamp(0., 1.);
            }
            captured = Some((tick, command, *duty, feedback, enable != 0.));
            Ok(None)
        })?;
        let (tick, command, loaded, feedback, enabled) =
            captured.context("控制任务漏拍或超过试验时长。")?;
        ensure!(
            frame["seq"].as_u64() == Some(tick / self.period + 1)
                && tick.is_multiple_of(self.period),
            "第 {tick} ps 控制拍时间与电路接受帧不同。"
        );
        let current = frame["values"][b.current]
            .as_f64()
            .context("缺少电感电流。")?;
        let gate = frame["values"][b.gate].as_f64().context("缺少门极值。")? != 0.;
        let events = frame["events"].as_array().context("缺少控制事件。")?;
        for source in ["isr.write", "pwm.load"] {
            ensure!(
                events.iter().any(|v| v["source"] == source
                    && v["drive"] == b.drive
                    && v["tick"] == tick
                    && v["right"].as_f64() == Some(loaded)),
                "第 {tick} ps 实际 {source} 与注入命令不同。"
            );
        }
        let state = &events
            .iter()
            .find(|e| e["source"] == b.controller && e["tick"] == tick)
            .context("控制器状态缺失。")?["state"];
        let raw = command + delta;
        let limited = raw != loaded
            || state["frozen"] == true
            || state["unclamped"].as_f64() != Some(command);
        let applied = if gate { loaded } else { 0. };
        let mode_changed = !enabled
            || applied != loaded
            || current <= 0.
            || events
                .iter()
                .any(|e| e["kind"] == "root" && e["source"] == b.diode);
        let (input, output) = match self.quantity {
            Quantity::Plant => (applied, feedback),
            Quantity::ClosedLoop => (delta, feedback),
            Quantity::NegativeFeedbackReturn => (applied, command),
        };
        let sample = Sample {
            input,
            output,
            limited,
            mode_changed,
            ..Sample::default()
        };
        let digest = warmup.then(|| sha256(canonical_json(&frame).as_bytes()));
        let mut row = json!({"tick":tick,"warmup":warmup,"delta":delta,"command":command,
            "applied":applied,"feedback":feedback,"current":current,"limited":limited,
            "lostLock":false,"modeChanged":mode_changed,"gate":gate,"enabled":enabled,
            "raw":raw,"loaded":loaded});
        row["events"] = frame["events"].take();
        if let Some(digest) = digest {
            row["frameDigest"] = digest.into();
        }
        Ok((sample, row))
    }
}
