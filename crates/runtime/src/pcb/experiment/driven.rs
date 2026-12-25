//! 用实际已提交的双相功率级和门极构造周期性双线激励，拒绝未稳态及不齐的采样。
use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Trace {
    tick_s: f64,
    period_ticks: usize,
    buck_samples: Vec<Sample>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
    tick: usize,
    time_s: f64,
    high: [bool; 2],
    low: [bool; 2],
    current_a: [f64; 2],
    switch_v: [f64; 2],
    output_v: f64,
}

fn period(trace: &Trace) -> Result<Vec<[f64; 2]>> {
    let bad = || {
        problem(
            "sourceRunId",
            "需要 20 个以上已提交的完整双相周期，时钟、极性和稳态必须一致",
        )
    };
    let n = trace.period_ticks;
    let x = &trace.buck_samples;
    if n != 400
        || trace.tick_s != 1e-8
        || x.len() < 20 * n
        || !x.len().is_multiple_of(n)
        || x.iter().enumerate().any(|(i, s)| {
            s.tick != i
                || (s.time_s - i as f64 * trace.tick_s).abs() > 1e-15
                || (0..2).any(|k| {
                    s.high[k] == s.low[k]
                        || !s.current_a[k].is_finite()
                        || !s.switch_v[k].is_finite()
                })
        })
    {
        return Err(bad());
    }
    for i in x.len() - 3 * n..x.len() {
        let (a, b) = (&x[i], &x[i - n]);
        if a.high != b.high
            || (a.output_v - b.output_v).abs() > 1e-4
            || (0..2).any(|j| {
                (a.current_a[j] - b.current_a[j]).abs() > 1e-4
                    || (a.switch_v[j] - b.switch_v[j]).abs() > 1e-4
            })
        {
            return Err(bad());
        }
    }
    let cycle = &x[x.len() - n..];
    // 将理想数字门极的跃迁按四个 tick 的升余弦边沿展开。
    let edge: [f64; 4] = std::array::from_fn(|j| {
        let phi = std::f64::consts::PI / 4.;
        ((phi * j as f64).cos() - (phi * (j + 1) as f64).cos()) * 0.5
    });
    let raw: Vec<_> = (0..n)
        .map(|i| {
            let mut line = 0.;
            let mut ground = 0.;
            for (phase, c) in [30e-12, 22e-12].into_iter().enumerate() {
                for (j, w) in edge.iter().enumerate() {
                    let k = (i + n - j) % n;
                    let s = &cycle[k];
                    if s.high[phase] {
                        line += w * s.current_a[phase];
                    }
                    ground += w * c * (s.switch_v[phase] - cycle[(k + n - 1) % n].switch_v[phase])
                        / trace.tick_s;
                }
            }
            [-line - 0.5 * ground, line - 0.5 * ground]
        })
        .collect();
    // 周期延拓的 Blackman 窗低通，81 抽头、35 MHz，保持群延迟对齐。
    let taps: Vec<_> = (-40..=40)
        .map(|j| {
            let x = f64::from(j) * std::f64::consts::PI;
            let sinc = if j == 0 { 0.7 } else { (0.7 * x).sin() / x };
            sinc * (0.42 + 0.5 * (x / 40.).cos() + 0.08 * (x / 20.).cos())
        })
        .collect();
    let dc = taps.iter().sum::<f64>();
    Ok((0..n)
        .map(|i| {
            std::array::from_fn(|ch| {
                taps.iter()
                    .enumerate()
                    .map(|(j, h)| h * raw[(i + n + 40 - j) % n][ch])
                    .sum::<f64>()
                    / dc
            })
        })
        .collect())
}

pub fn set_source(base: &Frozen, exp: &mut Experiment, path: &Path) -> Result<()> {
    let Experiment::Emi(p) = exp else {
        return Err(problem("sourceRunId", "双线同步激励仅支持传导分析"));
    };
    let r = verify(path)?;
    if r.kind != "buck" || !r.converged || r.study_digest != base.digest() {
        return Err(problem(
            "sourceRunId",
            "请使用同一基础配置的 24 V 理想双相稳态记录",
        ));
    }
    let trace: Trace = archive::read(path, "result.json")?;
    let cycle = period(&trace)?;
    let sha = digest(&read_limited(&path.join("manifest.json"), 4 << 20)?);
    p.source = format!(
        "L1 稳态记录 {}，输入摘要 {}，清单摘要 {}。最后一周期同步延拓 128 次，升余弦边沿 40 ns，机壳电容假设为 30、22 pF，35 MHz 数字低通。",
        r.run_id, r.input_digest, sha
    );
    p.sample_hz = 1. / trace.tick_s;
    let values = |i: usize| {
        cycle
            .iter()
            .map(|x| x[i])
            .cycle()
            .take(128 * cycle.len())
            .collect::<Vec<_>>()
    };
    let plus = values(0);
    let minus = values(1);
    if let Some(f) = &mut p.filter {
        f.load_a =
            cycle.iter().map(|v| 0.5 * (v[1] - v[0])).sum::<f64>().abs() / cycle.len() as f64;
    }
    p.excitation = emi::Excitation::Currents {
        plus_a: plus,
        minus_a: minus,
        synchronous: true,
        anti_alias_hz: 35e6,
    };
    p.validate()?;
    Ok(())
}
