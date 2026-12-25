//! 双线传导电压。采用同步波形和明确的回流边界，频谱仅用于设计对照。
use crate::{
    Board, Diagnostic,
    ac::{Result, error},
    poll,
};
use num_complex::Complex64 as C;
use rustfft::FftPlanner;
use serde::{Deserialize, Serialize};
use std::{
    f64::consts::{SQRT_2, TAU},
    sync::atomic::AtomicBool,
};
mod receiver;
pub use receiver::{Channel, Detector, Reading, Receiver, Spectrum, Window, preview_tone, scan};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Lisn {
    pub name: String,
    pub pads: [String; 2],
    pub ground: String,
    pub calibration_plane: String,
    pub supply_ohm: f64,
    pub feed_h: f64,
    pub coupling_f: f64,
    pub termination_ohm: f64,
    pub cable_length_m: f64,
    pub cable_ohm_pm: f64,
    pub cable_h_pm: f64,
    pub cable_mutual_h_pm: f64,
    pub cable_to_ground_f_pm: f64,
    pub return_ohm: Option<f64>,
    pub return_h: Option<f64>,
    pub input_f: f64,
    pub input_esr_ohm: f64,
    pub input_esl_h: f64,
    pub max_hz: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Filter {
    pub series_ohm: f64,
    pub series_h: f64,
    pub mutual_h: f64,
    pub across_f: f64,
    pub across_esr_ohm: f64,
    pub to_ground_f: f64,
    pub max_drop_v: f64,
    pub load_a: f64,
    pub min_converter_input_ohm: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    tag = "type",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Excitation {
    /// 同时刻、相同参考地的双通道原始接收机输入，不能再次接入 LISN。
    Measured {
        plus_v: Vec<f64>,
        minus_v: Vec<f64>,
        synchronous: bool,
        anti_alias_hz: f64,
    },
    /// 两线 Norton 端电流，正向均指向接收网络。
    Currents {
        plus_a: Vec<f64>,
        minus_a: Vec<f64>,
        synchronous: bool,
        anti_alias_hz: f64,
    },
    /// 交错同步 Buck，给定单相三角纹波与有限边沿、开关节点到参考地的等效位移电流。
    Buck {
        input_v: f64,
        frequency_hz: f64,
        duty: f64,
        edge_s: f64,
        phase_a: [f64; 2],
        ripple_pp_a: f64,
        case_f: [f64; 2],
        samples: usize,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmiStudy {
    pub schema_version: u32,
    pub source: String,
    pub sample_hz: f64,
    pub excitation: Excitation,
    pub fixture: Lisn,
    pub receiver: Receiver,
    pub filter: Option<Filter>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmiResult {
    pub schema_version: u32,
    pub input_digest: String,
    pub common_mode: bool,
    pub frequency_step_hz: f64,
    pub spectrum: Vec<Spectrum>,
    pub readings: Vec<Reading>,
    pub maxima: Vec<Reading>,
    pub source: Vec<[f64; 2]>,
    pub max_input_ohm: Option<f64>,
    pub dc_drop_v: Option<f64>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn dbuv(rms: f64) -> Option<f64> {
    (rms.is_finite() && rms > 0.).then(|| 20. * (rms.log10() + 6.))
}
pub fn modes(plus: C, minus: C) -> [C; 2] {
    [(plus + minus) / 2., plus - minus]
}
fn valid(v: f64) -> bool {
    v.is_finite() && v >= 0.
}
fn positive(v: f64) -> bool {
    valid(v) && v > 0.
}
pub fn divider(open_v: C, source_ohm: C, load_ohm: C) -> Result<C> {
    if !open_v.is_finite()
        || !source_ohm.is_finite()
        || !load_ohm.is_finite()
        || (source_ohm + load_ohm).norm() == 0.
    {
        return Err(error("termination", "校准分压的电压或阻抗无效"));
    }
    Ok(open_v * load_ohm / (source_ohm + load_ohm))
}
pub fn rc_filter(r: f64, c: f64, hz: f64) -> Result<C> {
    if ![r, c, hz].into_iter().all(positive) {
        return Err(error("filter", "RC 元件与频率必须为有限正值"));
    }
    Ok(C::ONE / C::new(1., TAU * hz * r * c))
}

impl Lisn {
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty()
            || self.ground.trim().is_empty()
            || self.calibration_plane.trim().is_empty()
            || self.pads[0] == self.pads[1]
            || self.pads.iter().any(|p| p.trim().is_empty())
            || self.termination_ohm != 50.
            || ![
                self.feed_h,
                self.coupling_f,
                self.cable_length_m,
                self.cable_h_pm,
                self.max_hz,
            ]
            .into_iter()
            .all(positive)
            || ![
                self.supply_ohm,
                self.cable_ohm_pm,
                self.cable_to_ground_f_pm,
                self.input_f,
                self.input_esr_ohm,
                self.input_esl_h,
            ]
            .into_iter()
            .all(valid)
            || !self.cable_mutual_h_pm.is_finite()
            || self.cable_mutual_h_pm.abs() >= self.cable_h_pm
            || self.return_h.is_none() != self.return_ohm.is_none()
            || self.return_h.is_some_and(|v| !valid(v))
            || self.return_ohm.is_some_and(|v| !valid(v))
        {
            return Err(error(
                "fixture",
                "请检查输入端子、LISN 的 50 Ω 终接、线缆互感、接地与校准面",
            ));
        }
        Ok(())
    }
    // 对称双线网络按模态求解。差模时跨线电容折到半电路为 2C，共模时公共返回阻抗为 2Z。
    fn mode(&self, hz: f64, common: bool, filter: Option<&Filter>) -> Result<(C, C)> {
        let s = C::new(0., TAU * hz);
        let feed = self.supply_ohm + s * self.feed_h;
        let detector = self.termination_ohm + (s * self.coupling_f).inv();
        let mut load = (feed.inv()
            + detector.inv()
            + s * (self.cable_length_m * self.cable_to_ground_f_pm / 2.))
            .inv();
        let sign = if common { 1. } else { -1. };
        let mut line = self.cable_length_m
            * (self.cable_ohm_pm + s * (self.cable_h_pm + sign * self.cable_mutual_h_pm));
        let mut y = s * (self.cable_length_m * self.cable_to_ground_f_pm / 2.);
        if common {
            line += 2. * (self.return_ohm.unwrap_or(0.) + s * self.return_h.unwrap_or(0.));
        } else if self.input_f > 0. {
            y += 2. * (self.input_esr_ohm + s * self.input_esl_h + (s * self.input_f).inv()).inv();
        }
        let pickup = self.termination_ohm / detector;
        let mut through = C::ONE;
        if let Some(f) = filter {
            let shunt = s * f.to_ground_f
                + if common || f.across_f == 0. {
                    C::ZERO
                } else {
                    2. * (f.across_esr_ohm + (s * f.across_f).inv()).inv()
                };
            through = (C::ONE + shunt * load).inv();
            load *= through;
            line += f.series_ohm + s * (f.series_h + sign * f.mutual_h);
        }
        let division = (C::ONE + y * (line + load)).inv();
        let terminal = division * load * pickup;
        // 负载节点电压已含并联电容的分流，不能再乘一次分流比例。
        let input = division * (line + load);
        if !terminal.is_finite() || !input.is_finite() || !through.is_finite() {
            return Err(error("fixture", "传导回路奇异，检查端口终接与参考地"));
        }
        Ok((terminal, input))
    }
}
impl Filter {
    fn validate(&self) -> Result<()> {
        if ![
            self.series_ohm,
            self.series_h,
            self.across_f,
            self.across_esr_ohm,
            self.to_ground_f,
            self.load_a,
        ]
        .into_iter()
        .all(valid)
            || !positive(self.max_drop_v)
            || !self.mutual_h.is_finite()
            || self.mutual_h.abs() > self.series_h
            || self.min_converter_input_ohm.is_some_and(|v| !positive(v))
        {
            return Err(error(
                "filter",
                "请核对滤波器参数、耦合系数、允许压降和输入阻抗下界",
            ));
        }
        Ok(())
    }
}
impl EmiStudy {
    pub fn validate(&self) -> Result<usize> {
        if self.schema_version != 1 || self.source.trim().is_empty() || !positive(self.sample_hz) {
            return Err(error("source", "缺少激励来源、采样率或版本"));
        }
        self.fixture.validate()?;
        if let Some(f) = &self.filter {
            f.validate()?;
        }
        let high = self.receiver.band_hz[1] + 2. * self.receiver.rbw_hz;
        if high > self.fixture.max_hz {
            return Err(error("bandHz", "接收带宽超出 LISN 与线缆模型的有效频带"));
        }
        let n = match &self.excitation {
            Excitation::Measured {
                plus_v: a,
                minus_v: b,
                synchronous,
                anti_alias_hz,
            }
            | Excitation::Currents {
                plus_a: a,
                minus_a: b,
                synchronous,
                anti_alias_hz,
            } => {
                if !synchronous
                    || a.len() != b.len()
                    || a.iter().chain(b).any(|v| !v.is_finite())
                    || !positive(*anti_alias_hz)
                    || *anti_alias_hz >= self.sample_hz * 0.5
                    || *anti_alias_hz < high
                {
                    return Err(error(
                        "excitation",
                        "两通道须同参考、同步、等长且有覆盖测量带的抗混叠设置",
                    ));
                }
                if matches!(self.excitation, Excitation::Measured { .. }) && self.filter.is_some() {
                    return Err(error(
                        "filter",
                        "接收机实测电压已含传导路径，不能再次接入外部滤波器",
                    ));
                }
                a.len()
            }
            Excitation::Buck {
                input_v,
                frequency_hz,
                duty,
                edge_s,
                phase_a,
                ripple_pp_a,
                case_f,
                samples,
            } => {
                let cycles = *samples as f64 * frequency_hz / self.sample_hz;
                if ![input_v, frequency_hz, edge_s]
                    .iter()
                    .all(|x| positive(**x))
                    || !valid(*ripple_pp_a)
                    || !phase_a.iter().chain(case_f).all(|x| valid(*x))
                    || !(0.0..1.).contains(duty)
                    || *edge_s * self.sample_hz < 2.
                    || *edge_s * frequency_hz >= duty.min(1. - duty)
                    || !cycles.is_finite()
                    || cycles < 1.
                    || (cycles - cycles.round()).abs() > 1e-8
                {
                    return Err(error(
                        "buck",
                        "激励边沿需至少两个采样间隔，记录须覆盖完整开关周期，并核对占空比",
                    ));
                }
                *samples
            }
        };
        self.receiver.validate(self.sample_hz, n)?;
        Ok(n)
    }
    fn waveforms(&self, n: usize) -> Vec<[f64; 2]> {
        match &self.excitation {
            Excitation::Currents {
                plus_a: a,
                minus_a: b,
                ..
            }
            | Excitation::Measured {
                plus_v: a,
                minus_v: b,
                ..
            } => a.iter().zip(b).map(|(&a, &b)| [a, b]).collect(),
            Excitation::Buck {
                input_v,
                frequency_hz,
                duty,
                edge_s,
                phase_a,
                ripple_pp_a,
                case_f,
                ..
            } => {
                let w = edge_s * frequency_hz;
                (0..n)
                    .map(|i| {
                        let mut line = 0.;
                        let mut displacement = 0.;
                        for j in 0..2 {
                            let phi =
                                (i as f64 * frequency_hz / self.sample_hz + 0.5 * j as f64).fract();
                            let shape = |t: f64| {
                                let rad = std::f64::consts::PI * t / w;
                                (
                                    0.5 * (1. - rad.cos()),
                                    std::f64::consts::PI * rad.sin() / (2. * edge_s),
                                )
                            };
                            let (d, rate) = if phi < w {
                                shape(phi)
                            } else if phi < *duty {
                                (1., 0.)
                            } else if phi < duty + w {
                                let (v, r) = shape(phi - duty);
                                (1. - v, -r)
                            } else {
                                (0., 0.)
                            };
                            let ramp = if phi < *duty {
                                phi / duty
                            } else {
                                (1. - phi) / (1. - duty)
                            };
                            line += d * (phase_a[j] + ripple_pp_a * (ramp - 0.5));
                            displacement += input_v * case_f[j] * rate;
                        }
                        [-line - displacement / 2., line - displacement / 2.]
                    })
                    .collect()
            }
        }
    }
}
pub fn analyze(study: &EmiStudy, cancel: &AtomicBool) -> Result<EmiResult> {
    poll(cancel)?;
    let n = study.validate()?;
    let source = study.waveforms(n);
    let input_digest = crate::digest(
        &serde_json::to_vec(study).map_err(|_| error("study", "无法冻结激励与接收机设置"))?,
    );
    let fs = study.sample_hz;
    let df = fs / n as f64;
    let receiver = &study.receiver;
    let measured = matches!(study.excitation, Excitation::Measured { .. });
    let common = measured || study.fixture.return_ohm.is_some();
    let mut bins = vec![[C::ZERO; 2]; n / 2 + 1];
    let fft = FftPlanner::new().plan_fft_forward(n);
    for i in 0..2 {
        poll(cancel)?;
        let mut buf: Vec<C> = source.iter().map(|ab| C::new(ab[i], 0.)).collect();
        fft.process(&mut buf);
        for (dst, v) in bins.iter_mut().zip(buf) {
            dst[i] = v * (SQRT_2 / n as f64);
        }
    }
    let [lo, hi] = receiver.band_hz;
    let mut max_input = 0.0_f64;
    let mut diagnostics = vec![];
    for (i, pair) in bins.iter_mut().enumerate().skip(1) {
        if i % 512 == 0 {
            poll(cancel)?;
        }
        let f = i as f64 * df;
        if f < lo - 2. * receiver.rbw_hz - df
            || f > hi + 2. * receiver.rbw_hz + df
            || f > study.fixture.max_hz
        {
            *pair = [C::ZERO; 2];
            continue;
        }
        if !measured {
            let [a, b] = modes(pair[0], pair[1]);
            let (gain, z) = study.fixture.mode(f, false, study.filter.as_ref())?;
            let dm = b * gain / 2.;
            let cm = if common {
                a * study.fixture.mode(f, true, study.filter.as_ref())?.0
            } else {
                C::ZERO
            };
            *pair = [cm + dm, cm - dm];
            if f >= lo && f <= hi {
                max_input = max_input.max(2. * z.norm());
            }
        }
        for (j, x) in pair.iter_mut().enumerate() {
            *x *= C::from_polar(
                10f64.powf(receiver.correction_db[j] / 20.),
                TAU * f * receiver.delay_s[j],
            );
        }
    }
    let readings = scan(&bins, fs, n, receiver, common, cancel)?;
    let maxima = [
        Channel::Plus,
        Channel::Minus,
        Channel::Common,
        Channel::Differential,
    ]
    .into_iter()
    .filter_map(|channel| {
        readings
            .iter()
            .filter(|v| v.channel == channel)
            .max_by(|a, b| a.rms_v.total_cmp(&b.rms_v))
            .cloned()
    })
    .collect();
    let spectrum = ((lo / df).ceil() as usize..=(hi / df).floor() as usize)
        .map(|k| receiver::spectrum(&bins, k, df, receiver.preview_window, common))
        .collect();
    if !common {
        diagnostics.push(error("return", "缺少共模返回边界，仅报告差模量").warning());
    }
    if let Some(f) = &study.filter {
        if f.series_ohm * 2. * f.load_a > f.max_drop_v {
            diagnostics.push(error("filter", "两线滤波器直流压降超过预算").warning());
        }
        if f.min_converter_input_ohm.is_none_or(|v| max_input >= v) {
            diagnostics.push(
                error(
                    "filter",
                    "滤波输出阻抗与变换器输入阻抗的隔离条件尚未满足，不能推荐",
                )
                .warning(),
            );
        }
    }
    diagnostics.push(
        Diagnostic::new(
            "pcb.emi.scope",
            "frequency",
            "传导分析采用给定线缆和接地边界，结果仅供设计对照",
            "仪器扫频、检波和校正应单独校准，不能据此作合规判定",
        )
        .warning(),
    );
    Ok(EmiResult {
        schema_version: 1,
        input_digest,
        common_mode: common,
        frequency_step_hz: df,
        spectrum,
        readings,
        maxima,
        source,
        max_input_ohm: (!measured).then_some(max_input),
        dc_drop_v: study.filter.as_ref().map(|v| 2. * v.load_a * v.series_ohm),
        diagnostics,
    })
}

pub fn eka_study(board: &Board, filtered: bool) -> Result<EmiStudy> {
    for (reference, pin, net) in [
        ("J1", "1", "Net-(J1-Pin_1)"),
        ("J1", "2", "GND"),
        ("C103", "1", "VIN"),
        ("C103", "2", "GND"),
    ] {
        if !board.copper.iter().any(|c| {
            c.layer == 0
                && c.net == net
                && c.pad
                    .as_ref()
                    .is_some_and(|p| p.reference == reference && p.pin == pin)
        }) {
            return Err(error(reference, "缺少 EKA 输入端与旁路支路的物理映射"));
        }
    }
    Ok(EmiStudy{
        schema_version:1,
        source:"EKA 双相 250 kHz，24 V、8 A 输出。以电流源和集中输入网络近似 J1 至 VIN，边沿、机壳电容、线缆与滤波参数为演示假设".into(),
        sample_hz:128e6,
        excitation:Excitation::Buck{input_v:24.,frequency_hz:250e3,duty:0.47,edge_s:40e-9,phase_a:[4.,4.],ripple_pp_a:1.09,case_f:[30e-12,22e-12],samples:65536},
        fixture:Lisn{name:"双线 5 µH 演示夹具".into(),pads:["J1.1".into(),"J1.2".into()],ground:"铜参考地平面".into(),calibration_plane:"两路接收机输入".into(),
            supply_ohm:0.1,feed_h:5e-6,coupling_f:0.1e-6,termination_ohm:50.,cable_length_m:0.2,cable_ohm_pm:0.02,cable_h_pm:0.8e-6,cable_mutual_h_pm:0.3e-6,
            cable_to_ground_f_pm:100e-12,return_ohm:Some(0.05),return_h:Some(40e-9),input_f:60e-6,input_esr_ohm:0.006,input_esl_h:2e-9,max_hz:40e6},
        receiver:Receiver{band_hz:[150e3,30e6],rbw_hz:30e3,step_hz:15e3,dwell_s:512e-6,detector:Detector::Peak,preview_window:Window::Hann,correction_db:[0.,0.],delay_s:[0.,0.],pre_corrected:false,noise_floor_dbuv:-20.},
        filter:filtered.then_some(Filter{series_ohm:0.006,series_h:1.2e-6,mutual_h:0.9e-6,across_f:1e-6,across_esr_ohm:0.03,to_ground_f:2.2e-9,max_drop_v:0.08,load_a:4.,min_converter_input_ohm:None}),
    })
}
