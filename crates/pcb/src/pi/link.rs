//! 连接真实的多端口提取模型。频域串入 Z 矩阵，时域分别实现磁耦合、扩散和介质松弛。
use super::*;
use crate::{
    Board, Port,
    parasitics::{self, Conductor, Network, ParasiticStudy},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Interconnect {
    pub source_digest: String,
    pub temperature_c: f64,
    pub network: Network,
    pub nodes: Vec<[usize; 2]>,
}

impl Interconnect {
    pub(super) fn validate(&self, p: &PdnStudy) -> Result<()> {
        self.network.validate()?;
        let range = self.network.frequency_hz;
        if self.source_digest.len() != 64
            || !self.source_digest.bytes().all(|v| v.is_ascii_hexdigit())
            || self.temperature_c != p.temperature_c
            || self.nodes.len() != self.network.port_names.len()
            || self.nodes.iter().any(|pair| !valid_pair(*pair))
            || range[0] > p.model_frequency_hz[0]
            || range[1] < p.model_frequency_hz[1]
        {
            return Err(error(
                "interconnect",
                "板级网络与偏置温度、端序、端口数、摘要或提取频带不匹配",
            ));
        }
        Ok(())
    }
    pub(super) fn stamp(&self, a: &mut Matrix, k: usize) {
        for (i, p) in self.nodes.iter().enumerate() {
            ac::stamp(a, k + i, *p);
        }
    }
    pub(super) fn stamp_frequency(&self, a: &mut Matrix, k: usize, hz: f64) -> Result<()> {
        let net = &self.network;
        let [lo, hi] = net.frequency_hz;
        if hz < lo * (1. - 1e-13) || hz > hi * (1. + 1e-13) {
            return Err(error("frequencyHz", "所选频率超出板上网络范围"));
        }
        // 串联阻抗按支路电流，Maxwell 电容按各导体流入端相对公共参考面。
        // 仅当所有流出端均接地时，才能将两者合并为独立端口 Z。
        let s = C::new(0., TAU * hz);
        let dielectric = net
            .dielectric()
            .into_iter()
            .fold(s, |y, (pole, w)| y - w * s * s / (s + pole));
        for (i, row) in net.external_l().iter().enumerate() {
            let u = self.nodes[i][0];
            for (j, l) in row.iter().enumerate() {
                let v = self.nodes[j][0];
                a[k + i][k + j] = -(net.resistance_ohm[i][j] + s * l);
                if u != 0 && v != 0 {
                    a[u - 1][v - 1] += dielectric * net.capacitance_f[i][j];
                }
            }
        }
        for term in &net.skin {
            let port = k + term.port;
            a[port][port] -= term.delta_ohm * s / (s + term.pole_rad_s);
        }
        Ok(())
    }
}

struct Memory {
    gain: f64,
    factor: f64,
    history: f64,
}
impl Memory {
    // y = s/(s+p)·x。双线性变换后只需留存一个历史量。
    fn pole(a: f64, p: f64, scale: f64) -> Self {
        let q = a / (a + p);
        Self {
            gain: q * scale,
            factor: 2. * q - 1.,
            history: 0.,
        }
    }
    fn derivative(a: f64) -> Self {
        Self {
            gain: a,
            factor: -1.,
            history: 0.,
        }
    }
    fn advance(&mut self, x: f64) {
        let y = self.gain * x + self.history;
        self.history = self.factor * y - self.gain * x;
    }
}
pub(super) struct Dynamic<'a> {
    link: &'a Interconnect,
    k: usize,
    inductors: Vec<Memory>,
    skin: Vec<(usize, Memory)>,
    dielectric: Vec<Vec<Memory>>,
    l: Vec<Vec<f64>>,
}
impl<'a> Dynamic<'a> {
    pub(super) fn new(link: &'a Interconnect, m: &mut Matrix, k: usize, dt: f64) -> Self {
        let net = &link.network;
        let a = 2. / dt;
        let l = net.external_l();
        let spectrum = net.dielectric();
        let constant = 1. - spectrum.iter().map(|t| t.1).sum::<f64>();
        let mut inductors = vec![];
        let mut dielectric = vec![];
        let mut skin = vec![];
        for (i, p) in link.nodes.iter().enumerate() {
            inductors.push(Memory::derivative(a));
            let mut modes = vec![Memory::derivative(a * constant)];
            modes.extend(
                spectrum
                    .iter()
                    .map(|(pole, weight)| Memory::pole(a, *pole, pole * weight)),
            );
            let conductance = modes.iter().map(|v| v.gain).sum::<f64>();
            dielectric.push(modes);
            for (j, q) in link.nodes.iter().enumerate() {
                m[k + i][k + j] -= net.resistance_ohm[i][j] + a * l[i][j];
                if p[0] != 0 && q[0] != 0 {
                    m[p[0] - 1][q[0] - 1] += conductance * net.capacitance_f[i][j];
                }
            }
        }
        for term in &net.skin {
            let mode = Memory::pole(a, term.pole_rad_s, term.delta_ohm);
            m[k + term.port][k + term.port] -= mode.gain;
            skin.push((term.port, mode));
        }
        Self {
            link,
            k,
            inductors,
            skin,
            dielectric,
            l,
        }
    }
    pub(super) fn rhs(&self, b: &mut [f64]) {
        for (i, p) in self.link.nodes.iter().enumerate() {
            b[self.k + i] = self.l[i]
                .iter()
                .zip(&self.inductors)
                .map(|(l, s)| l * s.history)
                .sum();
            let shunt = self.link.network.capacitance_f[i]
                .iter()
                .zip(&self.dielectric)
                .map(|(c, m)| c * m.iter().map(|v| v.history).sum::<f64>())
                .sum::<f64>();
            if p[0] != 0 {
                b[p[0] - 1] -= shunt;
            }
        }
        for (i, m) in &self.skin {
            b[self.k + i] += m.history;
        }
    }
    pub(super) fn advance(&mut self, x: &[f64]) {
        for (i, p) in self.link.nodes.iter().enumerate() {
            self.inductors[i].advance(x[self.k + i]);
            let volts = if p[0] == 0 { 0. } else { x[p[0] - 1] };
            for mode in &mut self.dielectric[i] {
                mode.advance(volts);
            }
        }
        for (i, m) in &mut self.skin {
            m.advance(x[self.k + *i]);
        }
    }
}

/// 在输出口和电容焊盘之间按实际板图提取供电及回流，保留磁耦合方向。
pub fn eka_output(board: &Board) -> Result<ParasiticStudy> {
    let mut p = parasitics::eka_study(board)?;
    let pad = |reference: &str, pin: &str| {
        vec![Port {
            reference: reference.into(),
            pin: pin.into(),
            layer: "F.Cu".into(),
            id: None,
        }]
    };
    p.conductors = vec![
        Conductor {
            name: "负载供电".into(),
            role: "positive".into(),
            net: "/Buck Stage 1/OUT".into(),
            inlet: pad("J4", "2"),
            outlet: pad("C106", "1"),
        },
        Conductor {
            name: "负载回流".into(),
            role: "return".into(),
            net: "GND".into(),
            inlet: pad("C106", "2"),
            outlet: pad("J4", "1"),
        },
    ];
    Ok(p)
}

pub fn eka_pdn(link: Interconnect, include_c106: bool) -> PdnStudy {
    let source = "演示假设，未校准控制输出阻抗、温变参数与电容降容";
    let mut branches = vec![Branch::series(
        "电源小信号终接",
        [2, 3],
        0.018,
        12e-9,
        0.,
        source,
    )];
    for name in ["C106", "C107", "C108", "C206", "C207", "C208", "C10"] {
        if name == "C106" && !include_c106 {
            continue;
        }
        let mut b = if name == "C10" {
            Branch::series(name, [1, 0], 0.023, 3.1e-9, 100e-6, source)
        } else {
            let mut b = Branch::series(name, [2, 3], 0.003, 0.5e-9, 22e-6, source);
            b.bias_curve = vec![[0., 1.], [12., 0.64], [16., 0.45]];
            b
        };
        b.resistance_alpha_per_k = 0.003;
        branches.push(b);
    }
    for (i, (cap, esr, cost)) in [(1e-6, 0.02, 1.), (100e-9, 0.04, 0.5), (4.7e-6, 0.008, 2.)]
        .into_iter()
        .enumerate()
    {
        let mut b = Branch::series(
            &format!("J4 旁候选 {}", i + 1),
            [1, 0],
            esr,
            0.5e-9,
            cap,
            "演示假设，候选位置位于输出端",
        );
        b.optional_cost = Some(cost);
        b.mounting_h = 0.3e-9;
        branches.push(b);
    }
    PdnStudy {
        schema_version: 1,
        rail: "OUT".into(),
        reference_plane: "J4.2 相对 J4.1".into(),
        loop_state: "固定偏置等效源，电容组集中在 C106 端口，C10 接于输出".into(),
        temperature_c: link.temperature_c,
        temperature_range_c: [-20., 105.],
        bias_v: Some(12.),
        model_frequency_hz: link.network.frequency_hz,
        ports: vec![
            PdnPort {
                name: "负载".into(),
                nodes: [1, 0],
                pads: ["J4.2".into(), "J4.1".into()],
            },
            PdnPort {
                name: "电容组".into(),
                nodes: [2, 3],
                pads: ["C106.1".into(), "C106.2".into()],
            },
        ],
        branches,
        interconnect: Some(link),
        targets: vec![TargetBand {
            frequency_hz: [1e4, 10e6],
            allowed_v: 0.05,
            delta_a: 2.,
        }],
        points_per_decade: 24,
        max_cost: Some(3.),
        step: Some(LoadStep {
            linear_ramp: false,
            delta_a: 2.,
            rise_s: 2e-6,
            tick_s: 20e-9,
            samples: 4096,
            max_linear_a: 2.,
            recovery_band_v: 0.001,
        }),
    }
}
