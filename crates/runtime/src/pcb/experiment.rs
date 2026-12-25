//! 通过冻结板、独立分析设置与可选的直流运行组成可回放的多物理分析。
//! 直接驱动命令行及桌面作业。所有路径由宿主选取，设置本身不包含读写入口。
use super::{
    Archive, Frozen, Progress, Result, archive, check_cancel, local, peak_bytes, read_bound_level,
    read_limited, verify_record,
};
use ddea_pcb::{
    Board, Diagnostic, digest,
    parasitics::{self, ParasiticResult, ParasiticStudy},
    pi::{self, PdnStudy},
    thermal::{self, CopperLoss, ThermalStudy},
};
use ddea_pcb::{emi, parasitics::switching};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, sync::atomic::AtomicBool, time::Instant};
use uuid::Uuid;
mod buck;
mod load;
pub use buck::BuckStudy;
pub use load::LoadStudy;
mod comparison;
pub use comparison::{Comparison, compare};
mod window;
pub use window::{CommittedWindow, WindowMap, from_l1};
mod replay;
pub use replay::{ReplayStudy, replay_from_l1};
mod driven;
mod temperature;
pub use driven::set_source;
pub use temperature::{Temperature, set_temperature};
mod report;
mod storage;
pub use storage::{read_output, read_part, read_stride, verify};
const FORMAT: &str = "ddea.pcb.experiment/1";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "settings",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum Experiment {
    Buck(Box<BuckStudy>),
    Load(LoadStudy),
    Replay(Box<ReplayStudy>),
    Thermal(Box<ThermalStudy>),
    Parasitics(Box<Extraction>),
    Pdn(Box<PdnStudy>),
    Output(Box<OutputStudy>),
    Emi(Box<emi::EmiStudy>),
    Dpt(Box<DoublePulse>),
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Extraction {
    pub parameters: ParasiticStudy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_model: Option<String>,
    pub c103_offset_m: Option<[f64; 2]>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DoublePulse {
    pub extraction: Extraction,
    pub pulse: switching::DptStudy,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputStudy {
    pub parameters: ParasiticStudy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Temperature>,
    pub include_c106: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Parent {
    pub run_id: String,
    pub input_digest: String,
    pub manifest_hash: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExperimentRecord {
    pub format: String,
    pub run_id: String,
    pub board_sha256: String,
    pub study_digest: String,
    pub input_digest: String,
    pub kind: String,
    pub title: String,
    pub parent: Option<Parent>,
    pub converged: bool,
    pub measurements: String,
    pub metrics: Vec<Metric>,
    pub diagnostics: Vec<Diagnostic>,
    pub elapsed_ms: u64,
    pub peak_working_set_bytes: Option<usize>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Metric {
    pub key: String,
    pub title: String,
    pub unit: String,
    pub value: f64,
}
struct Outcome {
    converged: bool,
    diagnostics: Vec<Diagnostic>,
    metrics: Vec<Metric>,
    output: Value,
    files: BTreeMap<String, String>,
}
fn problem(field: &str, message: &str) -> Diagnostic {
    Diagnostic::new(
        "pcb.experiment.invalid",
        "experiment",
        message,
        "请核对工况版本、板号、端口和上游运行的摘要",
    )
    .at(field)
}

fn hash(data: &impl Serialize) -> Result<String> {
    serde_json::to_vec(data)
        .map(|bytes| digest(&bytes))
        .map_err(|_| problem("inputDigest", "无法冻结多物理分析输入"))
}
fn input_digest(base: &Frozen, exp: &Experiment, parent: &Option<Parent>) -> Result<String> {
    hash(&(FORMAT, base.digest(), exp, parent))
}
pub fn preset(base: &Frozen, id: &str) -> Result<Experiment> {
    let board = base.board();
    if board.sha256 != super::demo::BOARD_SHA256 {
        return Err(problem(
            "boardSha256",
            "内置演示仅适用于冻结的 EKA 原版，其他板须提供独立分析配置",
        ));
    }
    if let Some(name) = id.strip_suffix("-quick") {
        let mut study = match name {
            "parasitics" | "relocated" | "pdn" | "pdn-removed" | "dpt" | "dpt-relocated" => {
                preset(base, name)?
            }
            _ => return Err(problem("preset", "快速预设只能使用配套提取结果")),
        };
        let set = |p: &mut Extraction| -> Result<()> {
            let moved = derived(board, p)?;
            let key = if moved.is_some() {
                "relocated"
            } else {
                "original"
            };
            p.frozen_model =
                Some(reference(key, moved.as_ref().unwrap_or(board), &p.parameters)?.model_digest);
            Ok(())
        };
        match &mut study {
            Experiment::Parasitics(p) => set(p)?,
            Experiment::Dpt(p) => set(&mut p.extraction)?,
            Experiment::Output(p) => {
                p.frozen_model = Some(reference("output", board, &p.parameters)?.model_digest)
            }
            _ => unreachable!(),
        }
        return Ok(study);
    }
    match id {
        "load" => Ok(Experiment::Load(LoadStudy::eka())),
        "buck" | "closed-loop" => Ok(Experiment::Buck(Box::new(BuckStudy::eka(
            id == "closed-loop",
        )))),
        "thermal" | "transient" | "feedback" => Ok(Experiment::Thermal(Box::new(
            ThermalStudy::eka(id != "thermal", id == "feedback"),
        ))),
        "parasitics" | "relocated" => {
            let c103_offset_m = (id == "relocated").then_some([-0.001, 0.]);
            let changed = c103_offset_m
                .map(|x| parasitics::move_eka_c103(board, x))
                .transpose()?;
            let parameters = parasitics::eka_study(changed.as_ref().unwrap_or(board))?;
            Ok(Experiment::Parasitics(Box::new(Extraction {
                parameters,
                frozen_model: None,
                c103_offset_m,
            })))
        }
        "dpt" | "dpt-relocated" => {
            let mapped = if id == "dpt" {
                "parasitics"
            } else {
                "relocated"
            };
            let Experiment::Parasitics(extraction) = preset(base, mapped)? else {
                unreachable!()
            };
            Ok(Experiment::Dpt(Box::new(DoublePulse {
                extraction: *extraction,
                pulse: switching::eka_dpt(),
            })))
        }
        "emi" | "emi-filtered" => Ok(Experiment::Emi(Box::new(emi::eka_study(
            board,
            id == "emi-filtered",
        )?))),
        "pdn" | "pdn-removed" => Ok(Experiment::Output(Box::new(OutputStudy {
            parameters: pi::eka_output(board)?,
            frozen_model: None,
            temperature: None,
            include_c106: id == "pdn",
        }))),
        _ => Err(problem("preset", "未识别的演示工况")),
    }
}

impl Experiment {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Buck(s) => {
                if s.closed_loop {
                    "closed-loop"
                } else {
                    "buck"
                }
            }
            Self::Load(_) => "load",
            Self::Replay(_) => "replay",
            Self::Thermal(t) => match &t.transient {
                None => "thermal",
                Some(p) if p.feedback => "feedback",
                Some(_) => "transient",
            },
            Self::Parasitics(_) => "parasitics",
            Self::Emi(_) => "emi",
            Self::Dpt(_) => "dpt",
            Self::Pdn(_) | Self::Output(_) => "pdn",
        }
    }
    pub fn title(&self) -> &'static str {
        match self.kind() {
            "load" => "整机负载实测对照",
            "replay" => switching::REPLAY_LABEL,
            "buck" => "双相理想电路",
            "closed-loop" => "双相采样闭环",
            "thermal" => "稳态温升",
            "feedback" => "双向电热",
            "transient" => "瞬态热",
            "parasitics" => "回路寄生提取",
            "pdn" => "电源阻抗与去耦",
            "emi" => "输入传导干扰",
            "dpt" => "双脉冲联合仿真",
            _ => "PCB 分析",
        }
    }
    pub fn from_file(path: &Path) -> Result<Self> {
        let bytes = read_limited(path, 16 << 20)?;
        let value = ddea_project::parse_json(&bytes)
            .map_err(|_| problem("settings", "配置不是有效 JSON 或含重复字段"))?;
        serde_json::from_value(value)
            .map_err(|_| problem("settings", "分析类型或设置字段错误，请对照相应配置样例"))
    }
    pub fn preview(&self, base: &Frozen, cancel: &AtomicBool) -> Result<Value> {
        check_cancel(cancel)?;
        let board = base.board();
        let estimate = match self {
            Self::Buck(s) => {
                s.validate(board)?;
                json!({"cycles":s.cycles,"samples":400*s.cycles,"tickS":1e-8})
            }
            Self::Load(s) => {
                s.validate(board)?;
                json!({"rows":21,"heldOut":[12,21,23]})
            }
            Self::Replay(r) => {
                r.validate(board)?;
                let w = &r.committed.window;
                json!({"startS":w.start_s,"endS":w.end_s,"samples":((w.end_s-w.start_s)/r.pulse.step_s).ceil() as usize+w.events.len(),"sourceRunId":r.committed.run_id,"events":w.events.len()})
            }
            Self::Thermal(t) => json!(thermal::estimate(board, t)?),
            Self::Parasitics(p) => {
                let changed = derived(board, p)?;
                json!(parasitics::preflight(
                    changed.as_ref().unwrap_or(board),
                    &p.parameters,
                    cancel
                )?)
            }
            Self::Pdn(p) => {
                p.validate()?;
                json!({"ports":p.ports,"targets":p.targets,"branches":p.branches.len(),"stepSamples":p.step.as_ref().map(|s|s.samples)})
            }
            Self::Emi(p) => {
                check_emi(board, p)?;
                json!({"samples":p.validate()?,"bandHz":p.receiver.band_hz,"rbwHz":p.receiver.rbw_hz,"stepHz":p.receiver.step_hz})
            }
            Self::Dpt(p) => {
                p.pulse.validate()?;
                let changed = derived(board, &p.extraction)?;
                json!(parasitics::preflight(
                    changed.as_ref().unwrap_or(board),
                    &p.extraction.parameters,
                    cancel
                )?)
            }
            Self::Output(p) => {
                check_output(board, p)?;
                json!(parasitics::preflight(board, &p.parameters, cancel)?)
            }
        };
        Ok(
            json!({"format":FORMAT,"kind":self.kind(),"title":self.title(),"estimate":estimate,"boardSha256":board.sha256,"studyDigest":base.digest()}),
        )
    }
}
fn check_emi(board: &Board, p: &emi::EmiStudy) -> Result<()> {
    for name in &p.fixture.pads {
        let Some((reference, pin)) = name.rsplit_once('.') else {
            return Err(problem("fixture.pads", "LISN 端口须同时写明位号和焊盘"));
        };
        if !board.copper.iter().any(|c| {
            c.pad
                .as_ref()
                .is_some_and(|v| v.reference == reference && v.pin == pin)
        }) {
            return Err(problem("fixture.pads", "LISN 物理端口不在源板上"));
        }
    }
    Ok(())
}
fn check_output(board: &Board, p: &OutputStudy) -> Result<()> {
    if let Some(t) = &p.temperature {
        t.validate(board)?;
    }
    let template = pi::eka_output(board)?;
    if board.sha256 != super::demo::BOARD_SHA256
        || hash(&template.conductors)? != hash(&p.parameters.conductors)?
    {
        return Err(problem("ports", "EKA 输出端的供回端序或接触组已变化"));
    }
    Ok(())
}
fn derived(board: &Board, p: &Extraction) -> Result<Option<Board>> {
    if p.c103_offset_m.is_some() && board.sha256 != super::demo::BOARD_SHA256 {
        return Err(problem("board", "C103 演示派生只允许从 EKA 冻结原件生成"));
    }
    p.c103_offset_m
        .map(|offset| parasitics::move_eka_c103(board, offset))
        .transpose()
}

type Notify<'a> = dyn FnMut(&'static str, Option<usize>, Option<usize>) + 'a;
fn extract(
    board: &Board,
    study: &ParasiticStudy,
    key: &str,
    frozen: &Option<String>,
    cancel: &AtomicBool,
    notify: &mut Notify<'_>,
) -> Result<ParasiticResult> {
    check_cancel(cancel)?;
    if let Some(expected) = frozen {
        notify("reference", None, None);
        let mut result = reference(key, board, study)?;
        if result.model_digest != *expected {
            return Err(problem(
                "frozenModel",
                "寄生模型摘要不符，无法使用冻结的提取结果",
            ));
        }
        result.diagnostics.push(
            problem(
                "frozenModel",
                "已复用同一版图和参数的三档提取记录。重新划分网格时应选择完整提取工况",
            )
            .warning(),
        );
        return Ok(result);
    }
    parasitics::extract_with_progress(board, study, cancel, |i, n, _| {
        notify("extraction", Some(i), Some(n))
    })
}

fn reference(key: &str, board: &Board, study: &ParasiticStudy) -> Result<ParasiticResult> {
    // 仅接受编译时冻结样本。修改材料、网格、端序或派生位移后必须重新提取。
    let bytes: &[u8] = match key {
        "output" => include_bytes!("../../../../tests/pcb/parasitics/eka-output.json"),
        "original" => include_bytes!("../../../../tests/pcb/parasitics/eka-original.json"),
        "relocated" => include_bytes!("../../../../tests/pcb/parasitics/eka-relocated.json"),
        _ => return Err(problem("model", "未识别的寄生网络")),
    };
    let value: ParasiticResult =
        serde_json::from_slice(bytes).map_err(|_| problem("model", "内置寄生结果读取失败"))?;
    if value.board_sha256 != board.sha256 || value.input_digest != study.input_digest()? {
        return Err(problem(
            "model",
            "寄生参考与版图或分析参数不匹配，请重新提取",
        ));
    }
    value.check_for_use()?;
    Ok(value)
}

fn evaluate(
    base: &Frozen,
    exp: &Experiment,
    upstream: Option<(&Path, &Parent)>,
    cancel: &AtomicBool,
    notify: &mut Notify<'_>,
) -> Result<Outcome> {
    let board = base.board();
    match exp {
        Experiment::Buck(s) => buck::run(board, s, cancel, notify),
        Experiment::Load(s) => load::run(board, s),
        Experiment::Replay(r) => {
            notify("replay", None, None);
            r.evaluate(board, cancel)
        }
        Experiment::Thermal(settings) => {
            let mut fields = vec![];
            if let Some((dir, parent)) = upstream {
                for i in 0..base.study().paths.len() {
                    notify("copper", Some(i), None);
                    check_cancel(cancel)?;
                    fields.push(read_bound_level(
                        dir,
                        i,
                        base.study().mesh.levels - 1,
                        &parent.run_id,
                        &parent.input_digest,
                    )?);
                }
            }
            let sources: Vec<_> = fields
                .iter()
                .enumerate()
                .map(|(path, (mesh, analysis))| CopperLoss {
                    path,
                    mesh,
                    solution: &analysis.solution,
                })
                .collect();
            let r = thermal::solve_board_with(
                board,
                base.study(),
                &sources,
                settings,
                cancel,
                |stage, i, n| {
                    let stage = match stage {
                        "geometry" => "geometry",
                        "mesh" => "thermalMesh",
                        "projection" => "projection",
                        "steady" => "steady",
                        _ => "transient",
                    };
                    notify(stage, Some(i), Some(n));
                },
            )?;
            report::thermal(r, !sources.is_empty())
        }
        Experiment::Parasitics(p) => {
            let moved = derived(board, p)?;
            let r = extract(
                moved.as_ref().unwrap_or(board),
                &p.parameters,
                if moved.is_some() {
                    "relocated"
                } else {
                    "original"
                },
                &p.frozen_model,
                cancel,
                notify,
            )?;
            report::extraction(r)
        }
        Experiment::Pdn(p) => {
            notify("impedance", None, None);
            report::pdn(p, pi::analyze(p, cancel)?)
        }
        Experiment::Emi(p) => {
            check_emi(board, p)?;
            notify("spectrum", None, None);
            report::emi(emi::analyze(p, cancel)?)
        }
        Experiment::Dpt(p) => {
            p.pulse.validate()?;
            let moved = derived(board, &p.extraction)?;
            let net = extract(
                moved.as_ref().unwrap_or(board),
                &p.extraction.parameters,
                if moved.is_some() {
                    "relocated"
                } else {
                    "original"
                },
                &p.extraction.frozen_model,
                cancel,
                notify,
            )?;
            net.check_for_use()?;
            notify("dpt", None, None);
            report::dpt(switching::run_dpt(&net, &p.pulse, cancel)?, net)
        }
        Experiment::Output(p) => {
            check_output(board, p)?;
            let network = extract(
                board,
                &p.parameters,
                "output",
                &p.frozen_model,
                cancel,
                notify,
            )?;
            network.check_for_use()?;
            let mut link = pi::Interconnect {
                source_digest: network.model_digest.clone(),
                network: network.model.clone(),
                temperature_c: p.parameters.material.temperature_c,
                nodes: vec![[1, 2], [3, 0]],
            };
            if let Some(t) = &p.temperature {
                if t.study_digest != base.digest() {
                    return Err(problem("temperature", "温度来源的基础配置已改变"));
                }
                t.apply(&mut link)?;
            }
            let pdn = pi::eka_pdn(link, p.include_c106);
            notify("impedance", None, None);
            let mut result = report::pdn(&pdn, pi::analyze(&pdn, cancel)?)?;
            result
                .files
                .insert("network.s2p".into(), network.touchstone.clone());
            result
                .files
                .insert("network.cir".into(), network.spice.clone());
            if let Some(t) = &p.temperature {
                let model = &pdn.interconnect.as_ref().unwrap().network;
                let hz = &p.parameters.frequencies_hz;
                let z = model.sweep(hz, network.reference_ohm, cancel)?;
                let (reduced, quality) = model.reduce(hz, network.reference_ohm, cancel)?;
                if !quality.positive_real {
                    return Err(problem("temperature", "热态模型未通过无源性检查"));
                }
                result.files.insert(
                    "network.s2p".into(),
                    parasitics::touchstone(&z, network.reference_ohm)?,
                );
                result
                    .files
                    .insert("network.cir".into(), reduced.to_spice()?);
                result.output["temperature"] = json!(t);
                result.output["thermalQuality"] = json!(quality);
                result.metrics.push(report::metric(
                    "meanC",
                    "铜面积加权等效工作温度",
                    "℃",
                    t.mean_c,
                ));
                result.diagnostics.push(problem("temperature","使用全板等效铜温和假设温度系数修正电阻、集肤极点及电容 ESR，未解析局部温度梯度").warning());
            }
            result.diagnostics.extend(network.diagnostics.clone());
            result.output["extraction"] = json!(network);
            Ok(result)
        }
    }
}
fn bind(base: &Frozen, dir: &Path) -> Result<Parent> {
    let record = verify_record(dir)?;
    if record.input_digest != base.digest() || !record.converged {
        return Err(problem(
            "parent",
            "铜损来源与板、端口或材料设置不符，或三档复算尚未收敛",
        ));
    }
    let manifest_hash = digest(&read_limited(&dir.join("manifest.json"), 4 << 20)?);
    Ok(Parent {
        run_id: record.run_id,
        input_digest: record.input_digest,
        manifest_hash,
    })
}

/// 验证断点及其来源。新记录完整保存检查点，可在原目录移走后复算。
pub fn continue_at(
    base: &Frozen,
    exp: &mut Experiment,
    prior: Option<&Path>,
    copper: Option<&Path>,
    stop: Option<f64>,
) -> Result<()> {
    if prior.is_none() && stop.is_none() {
        return Ok(());
    }
    let Experiment::Thermal(t) = exp else {
        return Err(problem("continuation", "只有瞬态热或双向电热作业允许续算"));
    };
    if t.transient.is_none() || stop.is_some_and(|v| !v.is_finite() || v <= 0.) {
        return Err(problem("stopS", "请指定有效的瞬态热工况和正的暂停时刻"));
    }
    let mut resume = t.continuation.as_ref().and_then(|c| c.resume.clone());
    if let Some(dir) = prior {
        let prior = verify(dir)?;
        let Experiment::Thermal(mut initial) = archive::read::<Experiment>(dir, "experiment.json")?
        else {
            return Err(problem("resume", "来源不是热分析"));
        };
        initial.continuation = None;
        let mut next = t.clone();
        next.continuation = None;
        if initial != next
            || prior.study_digest != base.digest()
            || prior.parent != copper.map(|dir| bind(base, dir)).transpose()?
        {
            return Err(problem(
                "resume",
                "版图、损耗输入、热表、驱动或反馈配置已改变，不能沿用检查点",
            ));
        }
        let mut result = read_output(dir, &prior.run_id, &prior.input_digest)?;
        if result["transient"]["finished"] != false {
            return Err(problem("resume", "来源缺少未完成的瞬态计算"));
        }
        resume = Some(
            serde_json::from_value(result["transient"]["checkpoint"].take())
                .map_err(|_| problem("resume", "温度或已提交控制状态缺失"))?,
        );
    }
    if let (Some(c), Some(t)) = (&resume, stop)
        && t <= c.time_s
    {
        return Err(problem("stopS", "下一暂停点须晚于已提交时间"));
    }
    t.continuation = Some(thermal::Continuation {
        stop_s: stop,
        resume,
    });
    Ok(())
}

pub fn run(
    base: &Frozen,
    exp: &Experiment,
    copper: Option<&Path>,
    out: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> Result<ExperimentRecord> {
    let id = Uuid::new_v4().to_string();
    let start = Instant::now();
    let mut sequence = 0;
    let mut notify = |stage, path, level| {
        sequence += 1;
        progress(Progress {
            run_id: id.clone(),
            sequence,
            elapsed_us: start.elapsed().as_micros() as u64,
            stage,
            path,
            level,
        });
    };
    notify("validation", None, None);
    let task = (|| {
        check_cancel(cancel)?;
        if copper.is_some() && !matches!(exp, Experiment::Thermal(_)) {
            return Err(problem("copper", "仅热分析可附加直流铜损记录"));
        }
        let parent = copper.map(|dir| bind(base, dir)).transpose()?;
        let input_digest = input_digest(base, exp, &parent)?;
        let mut archive = Archive::create(out, cancel)?;
        let result = (|| {
            archive.freeze(base)?;
            archive.json("experiment.json", exp)?;
            let data = evaluate(base, exp, copper.zip(parent.as_ref()), cancel, &mut notify)?;
            check_cancel(cancel)?;
            if let Some((dir, prior)) = copper.zip(parent.as_ref())
                && bind(base, dir)? != *prior
            {
                return Err(problem("parent", "热分析期间上游运行被替换，已拒绝发布"));
            }
            notify("archive", None, None);
            let record = ExperimentRecord {
                format: FORMAT.into(),
                run_id: id.clone(),
                board_sha256: base.board().sha256.clone(),
                study_digest: base.digest().into(),
                input_digest,
                kind: exp.kind().into(),
                title: exp.title().into(),
                parent,
                converged: data.converged,
                measurements: "未经同板实测校准".into(),
                metrics: data.metrics,
                diagnostics: data.diagnostics,
                elapsed_ms: start.elapsed().as_millis() as u64,
                peak_working_set_bytes: peak_bytes(),
            };
            storage::publish(&mut archive, &record, &data.output, data.files, cancel)?;
            Ok(record)
        })();
        if let Err(d) = &result {
            archive.failure_for(FORMAT, &id, d);
        }
        result
    })();
    let status = match &task {
        Ok(_) => "completed",
        Err(e) if e.code == "pcb.cancelled" => "cancelled",
        Err(_) => "failed",
    };
    notify(status, None, None);
    task
}
