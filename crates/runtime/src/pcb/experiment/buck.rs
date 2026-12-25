//! EKA 双相降压电路。控制器读上一已提交解，在计数器归零时装载影子值。
use super::report::metric;
use super::*;
use ddea_control::{Adc, AdcConfig, AdcSide, Pwm, PwmConfig};
use ddea_kernel::{Device, DeviceKind, Element, Gates, Kind, Network, SwitchOptions, Transient};
use std::fmt::Write;

const PERIOD: u64 = 400;
const DT: f64 = 1e-8;
const HALF: u64 = PERIOD / 2;
const RIPPLE: f64 = 12. * 2e-6 / 22e-6;
const SWITCHES: [&str; 4] = ["Q101", "Q102", "Q201", "Q202"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuckStudy {
    pub schema_version: u32,
    pub closed_loop: bool,
    pub cycles: u64,
    pub ground_offset_v: f64,
    pub max_order: usize,
}
impl BuckStudy {
    pub fn eka(closed_loop: bool) -> Self {
        Self {
            schema_version: 1,
            closed_loop,
            cycles: 20,
            ground_offset_v: 0.,
            max_order: 16,
        }
    }
    pub(super) fn validate(&self, b: &Board) -> Result<()> {
        validate_board(b)?;
        if self.schema_version != 1
            || !(20..=100).contains(&self.cycles)
            || !(1..=16).contains(&self.max_order)
            || !(0.0..=0.1).contains(&self.ground_offset_v.abs())
            || (!self.closed_loop && self.ground_offset_v != 0.)
        {
            return Err(problem(
                "buck",
                "需要 20～100 个完整周期、阶次上限 1～16，地偏移仅允许闭环且绝对值不超过 100 mV",
            ));
        }
        if self.closed_loop {
            line(b, self.max_order)?;
        }
        Ok(())
    }
}
pub(super) fn validate_board(b: &Board) -> Result<()> {
    let pad = |id: &str, pin: &str, net: &str| {
        b.copper.iter().any(|c| {
            c.net == net
                && c.pad
                    .as_ref()
                    .is_some_and(|p| p.reference == id && p.pin == pin)
        })
    };
    let out = "/Buck Stage 1/OUT";
    if b.sha256 != super::super::demo::BOARD_SHA256
        || !pad("J4", "2", out)
        || !pad("J4", "1", "GND")
        || !(1..=2).all(|i| {
            let sw = format!("/Buck Stage {i}/HS");
            let h = format!("Q{i}01");
            let l = format!("Q{i}02");
            let coil = format!("L{i}01");
            pad(&h, "5", "VIN")
                && pad(&h, "1", &sw)
                && pad(&l, "5", &sw)
                && pad(&l, "1", &format!("Net-(NT{i}01-Pad1)"))
                && pad(&coil, "1", &sw)
                && pad(&coil, "2", out)
        })
    {
        return Err(problem("ports", "原始双相功率级、采样回流或 J4 连接不符"));
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    digest: String,
    order: usize,
    r: f64,
    l: f64,
    return_r: f64,
    return_l: f64,
    max_error: f64,
}
// 两根导体相对提取端序均反向，串联电流相同。保留有符号互感；低频内阻极点取一阶矩。
// 用完整模型复查控制带内的阻抗，不能把此等效用于高频开关应力。
fn line(b: &Board, max_order: usize) -> Result<Line> {
    let source = reference("output", b, &pi::eka_output(b)?)?;
    let m = &source.reduced_model;
    if source.quality.reduced_order > max_order
        || m.port_names.len() != 2
        || m.frequency_hz[0] > 0.
        || m.frequency_hz[1] < 250000.
    {
        return Err(problem(
            "maxOrder",
            "输出模型超出闭环阶次、端口数或控制频段限制",
        ));
    }
    let mut ls = [
        m.inductance_h[0].iter().sum::<f64>(),
        m.inductance_h[1].iter().sum::<f64>(),
    ];
    for term in &m.skin {
        ls[term.port] += term.delta_ohm / term.pole_rad_s;
    }
    let r = m.resistance_ohm.iter().flatten().sum::<f64>();
    let l = ls[0] + ls[1];
    let mut max_error = 0_f64;
    for hz in [0., 1e3, 10e3, 50e3, 125e3, 250e3] {
        let z = source
            .model
            .impedance(hz)?
            .iter()
            .flatten()
            .copied()
            .sum::<parasitics::Complex>();
        let approx = parasitics::Complex::new(r, std::f64::consts::TAU * hz * l);
        max_error = max_error.max((z - approx).norm() / z.norm());
    }
    if max_error > 0.03 || r <= 0. || l <= 0. {
        return Err(problem("model", "低频串联等效超出容差或无法保持无源"));
    }
    Ok(Line {
        digest: source.model_digest,
        order: source.quality.reduced_order,
        r,
        l,
        return_r: m.resistance_ohm[1].iter().sum(),
        return_l: ls[1],
        max_error,
    })
}

fn circuit(link: Option<&Line>) -> Network {
    let mut net = Network::default();
    let node = if link.is_some() { "J4" } else { "OUT" };
    net.linear
        .push(Element::new(Kind::Voltage, "VBUS", "VIN", "0", 24.));
    net.linear
        .push(Element::new(Kind::R, "LOAD", node, "0", 6.));
    for (i, (sw, id)) in [("SW1", "L101"), ("SW2", "L201")].iter().enumerate() {
        let (hi, lo) = (SWITCHES[i * 2], SWITCHES[i * 2 + 1]);
        net.devices
            .push(Device::new(DeviceKind::Switch, hi, "VIN", sw, hi));
        net.devices
            .push(Device::new(DeviceKind::Switch, lo, sw, "0", lo));
        net.linear.push(Element::new(Kind::L, id, sw, "OUT", 22e-6));
        net.initial.insert(
            id.to_string(),
            1. + if i == 0 { -RIPPLE / 2. } else { RIPPLE / 2. },
        );
    }
    if let Some(line) = link {
        net.linear
            .push(Element::new(Kind::R, "RPCB", "OUT", "LINK", line.r));
        net.linear
            .push(Element::new(Kind::L, "LPCB", "LINK", node, line.l));
        net.initial.insert("LPCB".into(), 2.);
        net.linear
            .push(Element::new(Kind::C, "C10", node, "0", 100e-6));
        net.initial.insert("C10".into(), 12.);
    }
    net.linear.push(Element::new(
        Kind::C,
        "BANK",
        "OUT",
        "0",
        if link.is_some() { 132e-6 } else { 232e-6 },
    ));
    net.initial.insert("BANK".into(), 12.);
    net
}
fn failed<E: std::fmt::Display>(e: E) -> Diagnostic {
    problem("buck", &format!("双相计时或电路步进失败，{e}"))
}
fn initial() -> Gates {
    SWITCHES
        .iter()
        .enumerate()
        .map(|(i, s)| (s.to_string(), i == 0 || i == 3))
        .collect()
}
fn control(code: u32, phase_a: f64) -> u64 {
    // 12 V 经 1:8 分压的目标码为 1861，均流误差换算为每安培 2 tick。
    (200. + (1861. - f64::from(code)) * 0.5 + (1. - phase_a) * 2.)
        .round()
        .clamp(40., 360.) as u64
}
pub(super) fn run(
    b: &Board,
    s: &BuckStudy,
    cancel: &AtomicBool,
    notify: &mut Notify<'_>,
) -> Result<Outcome> {
    s.validate(b)?;
    let line = s.closed_loop.then(|| line(b, s.max_order)).transpose()?;
    let mut gates = initial();
    let network = circuit(line.as_ref());
    let components:Vec<_>=network.linear.iter().map(|e|json!({"id":e.id,"kind":format!("{:?}",e.kind),"positive":e.p,"negative":e.n,"value":e.value,"initial":network.initial.get(&e.id)})).collect();
    let mut solver = Transient::with_gates(
        network,
        SwitchOptions {
            tick_seconds: DT,
            max_step: DT,
            max_steps: 500000,
            ..Default::default()
        },
        &gates,
    )
    .map_err(failed)?;
    let make_pwm = || {
        Pwm::new(PwmConfig {
            period: PERIOD,
            initial_compare: HALF,
            ..Default::default()
        })
        .map_err(failed)
    };
    let make_adc = || {
        Adc::new(AdcConfig {
            lower: 0.,
            upper: 3.3,
            bits: 12,
            side: AdcSide::Right,
            ..Default::default()
        })
        .map_err(failed)
    };
    let mut pwm = [make_pwm()?, make_pwm()?];
    let mut adc = [make_adc()?, make_adc()?];
    for t in 0..HALF {
        pwm[1].step(t, None, false, None, false).map_err(failed)?;
    }
    let mut writes = [None, None];
    let mut edges = vec![];
    let mut samples = vec![];
    let mut rows = String::from(
        "时钟,时间_s,输出_V,参考地_V,相一开关_V,相二开关_V,L101_A,L201_A,Q101,Q102,Q201,Q202,相一比较,相二比较,相一采样码,相二采样码,分压前电位_V\n",
    );
    let mut passed = true;
    let mut means = [0.; 3];
    let mut ripples = [0.; 2];
    let mut max_ground = 0_f64;
    let mut cycles = vec![];
    for cycle in 0..s.cycles {
        check_cancel(cancel)?;
        notify("buck", Some(cycle as usize), Some(s.cycles as usize));
        let mut sum = [0.; 3];
        let mut min = [f64::INFINITY; 2];
        let mut max = [f64::NEG_INFINITY; 2];
        let mut rising = [Vec::new(), Vec::new()];
        for k in 0..PERIOD {
            let tick = cycle * PERIOD + k;
            let time = tick as f64 * DT;
            let frame = [
                pwm[0]
                    .step(tick, writes[0].take(), false, None, false)
                    .map_err(failed)?,
                pwm[1]
                    .step(tick + HALF, writes[1].take(), false, None, false)
                    .map_err(failed)?,
            ];
            let high = frame.map(|f| f.high);
            let low = frame.map(|f| f.low);
            let active = frame.map(|f| f.active);
            for i in 0..2 {
                if high[i] == low[i] {
                    return Err(problem("gates", "互补门极发生重叠或缺相"));
                }
                let changed = tick == 0 || gates[SWITCHES[2 * i]] != high[i];
                if changed {
                    if high[i] {
                        rising[i].push(k);
                    }
                    edges.push(json!({"tick":tick,"phase":i+1,"high":high[i],"low":low[i]}));
                }
                *gates.get_mut(SWITCHES[2 * i]).unwrap() = high[i];
                *gates.get_mut(SWITCHES[2 * i + 1]).unwrap() = low[i];
            }
            solver.advance(time, &gates).map_err(failed)?;
            let point = solver.sample();
            let a = [point.storage["L101"], point.storage["L201"]];
            let v = point.voltages[if s.closed_loop { "J4" } else { "OUT" }];
            let ground = line.as_ref().map_or(0., |m| {
                m.return_r * point.storage["LPCB"] + m.return_l * (point.voltages["LINK"] - v) / m.l
            }) + s.ground_offset_v;
            max_ground = max_ground.max(ground.abs());
            let sw = [
                point.voltages["SW1"] - ground,
                point.voltages["SW2"] - ground,
            ];
            let mut codes = [None, None];
            let sample = (point.voltages["OUT"] - ground) / 8.;
            for i in 0..2 {
                let reading = adc[i]
                    .step(tick, frame[i].count == active[i] / 2, sample, sample)
                    .map_err(failed)?;
                if reading.latched {
                    codes[i] = Some(reading.code);
                    if s.closed_loop {
                        writes[i] = Some(control(reading.code, a[i]));
                    }
                }
                min[i] = min[i].min(a[i]);
                max[i] = max[i].max(a[i]);
                sum[i] += a[i] / PERIOD as f64;
            }
            sum[2] += v / PERIOD as f64;
            samples.push(json!({"tick":tick,"timeS":time,"outputV":v,"senseV":point.voltages["OUT"],"groundV":ground,"switchV":sw,"currentA":a,"high":high,"low":low,"active":active,"adc":codes}));
            let code = codes.map(|x| x.map(|v| v.to_string()).unwrap_or_default());
            writeln!(
                rows,
                "{tick},{time},{v},{ground},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                sw[0],
                sw[1],
                a[0],
                a[1],
                high[0],
                low[0],
                high[1],
                low[1],
                active[0],
                active[1],
                code[0],
                code[1],
                point.voltages["OUT"]
            )
            .unwrap();
            solver
                .advance((tick + 1) as f64 * DT, &gates)
                .map_err(failed)?;
        }
        let pp = [max[0] - min[0], max[1] - min[1]];
        passed &= rising[0] == [0] && rising[1] == [HALF];
        if !s.closed_loop {
            passed &= (sum[2] / 12. - 1.).abs() <= 0.01
                && (0..2)
                    .all(|i| (sum[i] - 1.).abs() <= 0.01 && (pp[i] / RIPPLE - 1.).abs() <= 0.01);
        }
        cycles.push(json!({"cycle":cycle+1,"outputV":sum[2],"meanA":[sum[0],sum[1]],"rippleA":pp,"rising":rising}));
        for i in 0..3 {
            means[i] += sum[i] / s.cycles as f64;
        }
        for i in 0..2 {
            ripples[i] += pp[i] / s.cycles as f64;
        }
    }
    let metrics = vec![
        metric("outputV", "输出均值", "V", means[2]),
        metric("mean1A", "相一平均电流", "A", means[0]),
        metric("mean2A", "相二平均电流", "A", means[1]),
        metric("ripple1A", "相一平均峰峰值", "A", ripples[0]),
        metric("ripple2A", "相二平均峰峰值", "A", ripples[1]),
        metric("groundV", "参考地最大偏移", "V", max_ground),
    ];
    let diagnostics=vec![problem("buck","V1.1 电流取开关节点指向输出为正，分流回路视作理想短接。控制增益、1:8 分压、零死区与理想开关均为演示假设").warning()];
    Ok(Outcome {
        converged: passed,
        diagnostics,
        metrics,
        output: json!({"tickS":DT,"periodTicks":PERIOD,"cycles":cycles,"line":line,"components":components,"edges":edges,"buckSamples":samples}),
        files: BTreeMap::from([("buck.csv".into(), rows)]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn board() -> Frozen {
        crate::pcb::load(&crate::pcb::demo::case_path("t04-gnd-a").unwrap()).unwrap()
    }
    #[test]
    fn t05_entire_twenty_cycles_and_complementary_gates() {
        let b = board();
        let result = run(
            b.board(),
            &BuckStudy::eka(false),
            &AtomicBool::new(false),
            &mut |_, _, _| {},
        )
        .unwrap();
        assert!(result.converged);
        assert_eq!(result.output["buckSamples"].as_array().unwrap().len(), 8000);
        assert_eq!(result.output["edges"].as_array().unwrap().len(), 80);
        for row in result.output["buckSamples"].as_array().unwrap() {
            let k = row["tick"].as_u64().unwrap() % 400;
            assert_eq!(row["high"], json!([k < 200, k >= 200]));
            assert_eq!(row["low"], json!([k >= 200, k < 200]));
            assert!((row["outputV"].as_f64().unwrap() - 12.).abs() < 1e-4);
        }
    }
    #[test]
    fn v38_adc_ground_and_next_shadow_load() {
        let b = board();
        let mut study = BuckStudy::eka(true);
        study.max_order = 3;
        assert!(study.validate(b.board()).is_err());
        study.max_order = 16;
        for offset in [-0.008, 0.008] {
            study.ground_offset_v = offset;
            let r = run(
                b.board(),
                &study,
                &AtomicBool::new(false),
                &mut |_, _, _| {},
            )
            .unwrap();
            assert!(r.converged);
            let rows = &r.output["buckSamples"];
            let first = rows[100]["adc"][0].as_u64().unwrap();
            if offset > 0. {
                assert!(first < 1861);
            } else {
                assert!(first > 1861);
            }
            // 独立按计数器时钟构造逐拍表，期望值不能从被测 ADC 或 PWM 输出倒推。
            let mut held = [200_usize; 2];
            let mut pending = held;
            for (i, row) in rows.as_array().unwrap().iter().enumerate() {
                let adc_in =
                    (row["senseV"].as_f64().unwrap() - row["groundV"].as_f64().unwrap()) / 8.;
                let code = (adc_in.clamp(0., 3.3) * 4095. / 3.3).round() as u64;
                for phase in 0..2 {
                    let k = (i + phase * 200) % 400;
                    if k == 0 {
                        held[phase] = pending[phase];
                    }
                    assert_eq!(row["active"][phase], held[phase]);
                    assert_eq!(row["high"][phase], k < held[phase]);
                    assert_eq!(row["low"][phase], k >= held[phase]);
                    if k == held[phase] / 2 {
                        assert_eq!(row["adc"][phase], code);
                        let current = row["currentA"][phase].as_f64().unwrap();
                        pending[phase] = (200. + 0.5 * (1861. - code as f64) + 2. * (1. - current))
                            .round()
                            .clamp(40., 360.) as usize;
                    } else {
                        assert!(row["adc"][phase].is_null());
                    }
                }
            }
        }
    }
}
