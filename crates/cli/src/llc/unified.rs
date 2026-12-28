//! UC25 联合时序。频率控制只在真实装载边界执行，电气侧仅消费互补门极的实际跳变。
use super::*;
use ddea_control::{llc::LlcFrame, unified::Machine};
use ddea_kernel::LlcStepper;
use ddea_project::{Project, control_plan, prepare_input};
use serde::Deserialize;

const PS_PER_TICK: u64 = 100;
const GAIN_HZ: f64 = 5000.;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    requested_hz: f64,
    load_ohm: f64,
    dead_ticks: u64,
    #[serde(default)]
    feedback: bool,
}

// 单一零相位控制任务。调度时传入两次实际装载间隔，频率和增益分别为 Hz、1。
fn controller(period: u64, feedback: bool) -> Result<(Machine, Value)> {
    let k = if feedback { GAIN_HZ } else { 0. };
    let port = |id: &str, name: &str, unit: &str| {
        json!({"portId":id,"name":name,"direction":"input","unit":unit,
        "clockId":"pfm","width":1,"dtype":"double","kind":"signal"})
    };
    let project = Project {
        source: "llc-frequency.ddea".into(),
        document: json!({
            "schemaVersion":"1.0","interfaceVersion":"1.0","kind":"control","projectId":"llc-frequency",
            "clocks":[{"clockId":"pfm","period":seconds(period)}],
            "ports":[port("target","目标频率","Hz"),port("gain","基波增益","1")],
            "components":[
                {"id":"correction","type":"Gain","gain":k,"bias":-k,"clockId":"pfm",
                 "ports":[{"portId":"in","unit":"1"},{"portId":"out","unit":"Hz"}]},
                {"id":"command","type":"Sum","clockId":"pfm","unit":"Hz","weights":{"in1":1,"in2":1}}
            ],
            "controlLinks":[
                {"from":{"portId":"gain"},"to":{"componentId":"correction","portId":"in"}},
                {"from":{"portId":"target"},"to":{"componentId":"command","portId":"in1"}},
                {"from":{"componentId":"correction","portId":"out"},"to":{"componentId":"command","portId":"in2"}}
            ],
            "experiment":{"workload":{"kind":"control-unified"},"endTime":0.001,"samplePeriod":seconds(period),
                "inputs":{"target":{"initial":100000},"gain":{"initial":1}}}
        }),
    };
    let (_, snapshot) = prepare_input(&project)?;
    let plan = control_plan(&snapshot)?;
    let machine = Machine::compile(&plan).map_err(anyhow::Error::msg)?;
    Ok((machine, plan["digest"].clone()))
}

fn check(cancel: &dyn Fn() -> bool) -> Result<()> {
    ensure!(!cancel(), "LLC 运行已取消。");
    Ok(())
}

struct Interval {
    ticks: [u64; 4],
    edges: [PfmEdge; 4],
    spans: [f64; 4],
    record: Value,
}

// 只观察计数器真正发布的两个门极。版本切换和死区内撤销均由公用 PWM 完成。
fn interval(timer: &mut LlcPfm, first: LlcFrame, cancel: &dyn Fn() -> bool) -> Result<Interval> {
    let load = first.pwm;
    ensure!(
        load.load
            && load.count == 0
            && load.active * 2 == load.period
            && first.dead_time < load.active,
        "LLC 周期起点缺少装载，或死区吞没了互补脉冲。"
    );
    let end = load.tick + load.period;
    let mut ticks = Vec::with_capacity(4);
    let mut edges = Vec::with_capacity(4);
    let mut rows = Vec::with_capacity(4);
    let mut previous = None;
    for tick in load.tick..end {
        if tick.is_multiple_of(4096) {
            check(cancel)?;
        }
        let frame = if tick == load.tick {
            first
        } else {
            timer
                .step(tick, None, false, false)
                .map_err(|_| anyhow!("LLC 计数器推进失败。"))?
        };
        let p = frame.pwm;
        ensure!(
            p.tick == tick
                && !p.blocked
                && p.load == (tick == load.tick)
                && p.version == load.version
                && p.period == load.period,
            "LLC 第 {tick} 拍发生封波、错误装载或过期周期。"
        );
        let (gate, name) = match (p.high, p.low) {
            (false, false) => (Off, "off"),
            (true, false) => (High, "high"),
            (false, true) => (Low, "low"),
            _ => anyhow::bail!("LLC 第 {tick} 拍出现上下管同时导通。"),
        };
        if previous == Some(gate) {
            ensure!(
                frame.pre_turn_on.is_none(),
                "LLC 第 {tick} 拍存在已撤销的开通探针。"
            );
            continue;
        }
        let dead = match frame.pre_turn_on {
            Some(probe) => {
                ensure!(
                    probe.tick == tick
                        && probe.version == load.version
                        && probe.side == AdcSide::Left
                        && matches!(
                            (gate, probe.gate),
                            (High, LlcGate::High) | (Low, LlcGate::Low)
                        )
                        && ticks.last() == Some(&probe.dead_time_start)
                        && tick - probe.dead_time_start == first.dead_time,
                    "LLC 第 {tick} 拍开通左值或死区不完整。"
                );
                Some(probe.dead_time_start)
            }
            None => {
                ensure!(gate == Off, "LLC 第 {tick} 拍缺少开通前探针。");
                None
            }
        };
        ticks.push(tick);
        rows.push(json!({"tick":tick,"gate":name,"version":p.version,"dead_time_start":dead}));
        edges.push(PfmEdge {
            time: seconds(tick),
            gate,
            version: p.version,
            cycle_end: seconds(end),
            dead_time_start: dead.map(seconds),
        });
        previous = Some(gate);
    }
    let &[start, high, off, low] = ticks.as_slice() else {
        anyhow::bail!("LLC 实际门极未形成完整的两个死区和两次导通。")
    };
    ensure!(
        start == load.tick && off - start == load.active && low < end,
        "LLC 实际门极与活动比较寄存器不符。"
    );
    let record = json!({"load_tick":start,"time_s":seconds(start),"period_ticks":load.period,"version":load.version,
        "active_write_tick":first.active_write_tick,"actual_hz":first.actual_hz,"shadow_hz":first.shadow_hz,
        "write_hz":first.write.map(|w|w.requested_hz),"high_tick":high,"high_off_tick":off,"low_tick":low,
        "cycle_end_tick":end,"time":seconds(end),"edges":rows});
    Ok(Interval {
        ticks: [start, high, off, low],
        edges: edges
            .try_into()
            .map_err(|_| anyhow!("LLC 实际门极数量错误。"))?,
        spans: [high - start, off - high, low - off, end - low].map(seconds),
        record,
    })
}

fn measurement(cycle: LlcCycle, cycle_ticks: [u64; 4]) -> Result<Value> {
    let mut value = Measurement::from(cycle).json();
    for (name, probe, tick, gate) in [
        ("high", cycle.high, cycle_ticks[1], High),
        ("low", cycle.low, cycle_ticks[3], Low),
    ] {
        ensure!(
            probe.gate == gate && probe.time == seconds(tick),
            "LLC 第 {tick} 拍开通探针与实际门极未对齐。"
        );
        let p = &mut value[name];
        p["tick"] = json!(tick);
        p["side"] = json!("left");
        p["q_high_nc"] = json!(probe.q_high * 1e9);
        p["q_low_nc"] = json!(probe.q_low * 1e9);
        p["q_stray_nc"] = json!(probe.q_stray * 1e9);
    }
    Ok(value)
}

pub fn run(
    input: &Value,
    cancel: &dyn Fn() -> bool,
    emit: &mut dyn FnMut(&Value) -> Result<()>,
) -> Result<Value> {
    ensure!(input.is_object(), "LLC 工况须为对象。");
    let config = Config::deserialize(input).map_err(|_| {
        anyhow!("LLC 工况需要 requested_hz、load_ohm、dead_ticks 和可选布尔字段 feedback。")
    })?;
    check(cancel)?;
    ensure!(
        (80_000.0..=130_000.).contains(&config.requested_hz)
            && (5.0..=20.).contains(&config.load_ohm)
            && (1..62_500).contains(&config.dead_ticks),
        "LLC 频率应在 80 至 130 kHz，等效负载在 5 至 20 Ω，死区须为正且短于半周期。"
    );
    let hz = config.requested_hz;
    let initial_hz = if hz == 100e3 { 120e3 } else { 100e3 };
    let mut timer = LlcPfm::new(LlcConfig {
        timer_hz: CLOCK,
        min_hz: 80e3,
        max_hz: 130e3,
        initial_hz,
        slew_hz_per_s: None,
        dead_time: config.dead_ticks,
        latch_fault: true,
    })
    .map_err(|_| anyhow!("LLC 频率或死区设置无效。"))?;
    let initial = timer
        .step(0, None, false, false)
        .map_err(|_| anyhow!("LLC 初始周期无效。"))?;
    let mut dt = initial.pwm.period;
    let (mut machine, digest) =
        controller(dt, config.feedback).context("LLC 频率控制图编译失败。")?;
    let model = LlcModel {
        load: config.load_ohm,
        ..LlcModel::synthetic()
    };
    let mut fine =
        LlcStepper::new(&model, FINE, 16, 2 * DEAD_STEPS).context("LLC 功率级初始化失败。")?;
    let mut tick = 0;
    let mut feedback_gain = 1.;
    let mut control_calls = 0;
    let mut cycles = Vec::with_capacity(CYCLES);
    let mut loads = Vec::with_capacity(CYCLES);
    let mut edges = Vec::with_capacity(CYCLES * 4);
    let mut spans = Vec::with_capacity(CYCLES);
    for index in 0..CYCLES {
        check(cancel)?;
        let target = if index < BEFORE - 1 { initial_hz } else { hz };
        let control_events = machine
            .fire_interrupt(
                tick * PS_PER_TICK,
                dt * PS_PER_TICK,
                &[
                    ("target".to_owned(), target),
                    ("gain".to_owned(), feedback_gain),
                ]
                .into(),
            )
            .map_err(anyhow::Error::msg)?;
        control_calls += 1;
        let output = *machine
            .values()
            .get("command.out")
            .context("LLC 频率控制图没有命令输出。")?;
        let write = (index == BEFORE - 1 || config.feedback && index >= BEFORE).then_some(output);
        let first = if index == 0 {
            initial
        } else {
            timer
                .step(tick, write, false, false)
                .map_err(|_| anyhow!("LLC 第 {tick} 拍装载频率失败。"))?
        };
        let interval = interval(&mut timer, first, cancel)?;
        let cycle = fine
            .cycle(&interval.edges, |_| {})
            .with_context(|| format!("LLC 第 {} 周期换流求解失败。", index + 1))?;
        let mut row = interval.record;
        row["s"] = json!(index + 1);
        row["feedback_gain"] = json!(feedback_gain);
        row["dt_ticks"] = json!(dt);
        row["control_events"] = json!(control_events);
        row["measurement"] = measurement(cycle, interval.ticks)?;
        check(cancel)?;
        emit(&row)?;
        loads.push(row);
        edges.extend(interval.edges);
        spans.push(interval.spans);
        cycles.push(cycle);
        feedback_gain = cycle.gain;
        dt = first.pwm.period;
        tick += dt;
    }
    check(cancel)?;
    // 固定表逐拍对照旧 G2 调度。反馈模式用已经记录的实际门极旁路重算，
    // 不把反馈得到的频率重新合成一套门极。
    let fixed_table_match = if !config.feedback {
        let legacy =
            drive(hz, config.dead_ticks, CYCLES).context("LLC 旧频率表无法形成有效窗口。")?;
        let matched = legacy.edges == edges
            && legacy.windows == spans
            && legacy.loads.len() == loads.len()
            && loads
                .iter()
                .zip(&legacy.loads)
                .all(|(row, old)| old.as_object().unwrap().iter().all(|(k, v)| row[k] == *v));
        ensure!(
            matched,
            "LLC 固定频率表的门极、装载版本或死区与原始调度不符。"
        );
        Some(matched)
    } else {
        None
    };
    check(cancel)?;
    let bypass = run_llc_edges(&model, &edges, FINE, 16, 2 * DEAD_STEPS, |_| {})
        .context("LLC 实际门极重算失败。")?;
    let legacy_match = bypass.cycles == cycles && bypass.accepted_steps == fine.accepted_steps();
    ensure!(legacy_match, "LLC 逐周期反馈与整表实际门极重算不一致。");
    check(cancel)?;
    let coarse = run_llc_edges(&model, &edges, COARSE, 16, DEAD_STEPS, |_| {})
        .context("LLC 粗步换流求解失败。")?;
    check(cancel)?;
    let reference = llc_reference::simulate_windows(model.load, &spans);
    check(cancel)?;
    let last = CYCLES - 1;
    let c = Measurement::from(coarse.cycles[last]);
    let f = Measurement::from(cycles[last]);
    let r = Measurement::from(reference);
    let (step_error, step_ok) = STEP.compare(c, f);
    let (reference_error, ref_ok) = REFERENCE.compare(f, r);
    let (coarse_reference_error, coarse_ok) = REFERENCE.compare(c, r);
    let (fine_drift, fine_settled) = SETTLED.compare(f, cycles[last - 1].into());
    let (coarse_drift, coarse_settled) = SETTLED.compare(c, coarse.cycles[last - 1].into());
    let settled = fine_settled && coarse_settled;
    let passed = step_ok && ref_ok && coarse_ok && settled;
    let mut summary = json!({"actual_hz":loads[last]["actual_hz"],"load_ohm":model.load,
        "coarse":c.json(),"fine":f.json(),"reference":r.json(),
        "step_error":step_error,"reference_error":reference_error,"coarse_reference_error":coarse_reference_error,
        "fine_drift":fine_drift,"coarse_drift":coarse_drift,
        "accepted_steps":{"coarse":coarse.accepted_steps,"fine":fine.accepted_steps()},
        "settled":settled,"passed":passed,"requested_hz":hz,"dead_time_ns":config.dead_ticks as f64/10.,
        "period_ticks":loads[last]["period_ticks"],"algorithm":"llc-unified/1","synthetic":true,
        "config":input,"cycles":CYCLES,"tick_s":CLOCK.recip(),"control_calls":control_calls,
        "feedback":config.feedback,"legacy_match":legacy_match,"fixed_table_match":fixed_table_match,"plan_digest":digest});
    let limits = json!({"step_limits":STEP.json(),"reference_limits":REFERENCE.json(),"settled_limits":SETTLED.json(),
        "coarse_step_ns":COARSE*1e9,"fine_step_ns":FINE*1e9,"reference_step_ns":llc_reference::MAX_STEP*1e9,
        "coarse_dead_subdivisions":DEAD_STEPS,"fine_dead_subdivisions":2*DEAD_STEPS});
    summary
        .as_object_mut()
        .unwrap()
        .extend(limits.as_object().unwrap().clone());
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(feedback: bool) -> Value {
        json!({"requested_hz":120000,"load_ohm":10,"dead_ticks":2000,"feedback":feedback})
    }

    #[test]
    fn uc25_bad_windows_cancellation_and_failed_delivery_preserve_the_prefix() {
        use std::cell::Cell;
        for (field, value) in [
            ("unknown", json!(0)),
            ("feedback", json!(1)),
            ("requested_hz", json!(0)),
            ("dead_ticks", json!(0)),
            ("dead_ticks", json!(50000)),
            ("dead_ticks", json!(12.3)),
            ("load_ohm", json!(-1)),
        ] {
            let mut invalid = config(false);
            invalid[field] = value;
            assert!(
                run(&invalid, &|| false, &mut |_| panic!(
                    "错误地推进了无效 LLC 工况 {field}"
                ))
                .is_err()
            );
        }
        let count = Cell::new(0);
        let err = run(&config(false), &|| count.get() == 3, &mut |row| {
            count.set(count.get() + 1);
            assert_eq!(row["s"], count.get());
            Ok(())
        })
        .unwrap_err();
        assert!(err.to_string().contains("取消"));
        assert_eq!(count.get(), 3);
        let err = run(&config(false), &|| false, &mut |row| {
            assert_eq!(row["s"], 1);
            anyhow::bail!("接收失败")
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "接收失败");
    }

    #[test]
    fn uc25_three_distinct_dead_time_intervals_match_both_devices_and_rk4() -> Result<()> {
        for (dead, verdict, clamped) in [
            (1430, "Failed", false),
            (1440, "Critical", false),
            (1451, "Critical", false),
            (1452, "Critical", true),
            (1550, "Critical", true),
            (1560, "Established", true),
        ] {
            let input = json!({"requested_hz":100000,"load_ohm":10,"dead_ticks":dead});
            let report = run(&input, &|| false, &mut |_| Ok(()))?;
            assert_eq!(report["passed"], true, "死区 {dead}，{report}");
            assert_eq!(report["fixed_table_match"], true);
            for method in ["coarse", "fine", "reference"] {
                for gate in ["high", "low"] {
                    let p = &report[method][gate];
                    assert_eq!(p["verdict"], verdict, "{method} {gate}，死区 {dead}");
                    assert_eq!(p["clamp_ns"].as_f64().unwrap() > 0., clamped);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn uc25_cancel_pending_turn_on_cannot_publish_a_probe() -> Result<()> {
        let mut timer = LlcPfm::new(LlcConfig {
            timer_hz: 2e6,
            min_hz: 50e3,
            max_hz: 200e3,
            initial_hz: 100e3,
            dead_time: 2,
            latch_fault: true,
            slew_hz_per_s: None,
        })
        .map_err(anyhow::Error::msg)?;
        let mut on = vec![];
        for tick in 0..28 {
            let command = (tick == 19).then_some(125e3);
            let f = timer
                .step(tick, command, tick == 21, tick == 23)
                .map_err(anyhow::Error::msg)?;
            if let Some(probe) = f.pre_turn_on {
                on.push((probe.tick, probe.version, probe.dead_time_start));
            }
            if (21..25).contains(&tick) {
                assert!(!f.pwm.high && !f.pwm.low && f.pre_turn_on.is_none());
            }
        }
        assert_eq!(on, [(2, 0, 0), (12, 0, 10), (25, 1, 23)]);
        Ok(())
    }

    #[test]
    fn uc25_version_or_window_error_emits_nothing_and_preserves_the_tank() -> Result<()> {
        let d = drive(120e3, 2000, BEFORE + 1)?;
        let model = LlcModel::synthetic();
        let mut power = LlcStepper::new(&model, FINE, 16, 2 * DEAD_STEPS)?;
        let first: [PfmEdge; 4] = d.edges[0..4].try_into().unwrap();
        for field in 0..3 {
            let mut invalid = first;
            match field {
                0 => invalid[1].version += 1,
                1 => invalid[1].dead_time_start = None,
                _ => invalid[3].time = invalid[2].time,
            }
            assert!(
                power
                    .cycle(&invalid, |_| panic!("错误的窗口发布了电气样本"))
                    .is_err()
            );
            assert_eq!(power.accepted_steps(), 0);
        }
        let good = power.cycle(&first, |_| {})?;
        assert_eq!(good.high.time, first[1].time);
        assert_eq!(good.high.vds, model.bus);
        assert!(
            power
                .cycle(&first, |_| panic!("重复周期发布了电气样本"))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn uc25_real_gates_and_accepted_probes_match_the_original_table() -> Result<()> {
        let mut frames = vec![];
        let result = run(&config(false), &|| false, &mut |f| {
            frames.push(f.clone());
            Ok(())
        })?;
        assert_eq!(result["passed"], true, "{result}");
        assert_eq!(frames.len(), 65);
        assert_eq!(frames[4]["write_hz"], 120000.);
        assert_eq!(frames[5]["active_write_tick"], 400000);
        assert_eq!(frames[5]["load_tick"], 500000);
        assert_eq!(frames[5]["period_ticks"], 83334);
        assert_eq!(frames[5]["high_tick"], 502000);
        assert_eq!(frames[5]["version"], 1);
        assert_eq!(frames[5]["actual_hz"], CLOCK / 83334.);
        for (index, f) in frames.iter().enumerate() {
            assert_eq!(f["control_events"].as_array().unwrap().len(), 2);
            for e in f["control_events"].as_array().unwrap() {
                assert_eq!(e["sequence"], index);
                assert_eq!(e["tick"], f["load_tick"].as_u64().unwrap() * PS_PER_TICK);
            }
            let edges = f["edges"].as_array().unwrap();
            assert_eq!(edges.len(), 4);
            for (name, i) in [("high", 1), ("low", 3)] {
                let p = &f["measurement"][name];
                assert_eq!(p["side"], "left");
                assert_eq!(p["tick"], edges[i]["tick"]);
                assert_eq!(edges[i]["version"], f["version"]);
                let q = ["q_high_nc", "q_low_nc", "q_stray_nc"]
                    .iter()
                    .map(|k| p[k].as_f64().unwrap())
                    .sum::<f64>();
                assert!((q - p["required_nc"].as_f64().unwrap()).abs() < 1e-10);
            }
        }
        Ok(())
    }

    #[test]
    fn uc25_closed_loop_commands_use_the_previous_cycle_and_load_one_boundary_later() -> Result<()>
    {
        let mut frames = vec![];
        let result = run(&config(true), &|| false, &mut |f| {
            frames.push(f.clone());
            Ok(())
        })?;
        assert_eq!(result["passed"], true, "{result}");
        assert_ne!(frames[5]["period_ticks"], 83334);
        for i in BEFORE - 1..CYCLES - 1 {
            let gain = frames[i - 1]["measurement"]["gain"].as_f64().unwrap();
            let hz = 120000. + GAIN_HZ * (gain - 1.);
            assert!((frames[i]["write_hz"].as_f64().unwrap() - hz).abs() < 1e-9);
            assert_eq!(frames[i + 1]["active_write_tick"], frames[i]["load_tick"]);
            assert_eq!(
                frames[i + 1]["period_ticks"],
                2 * (0.5 * CLOCK / hz).round() as u64
            );
        }
        Ok(())
    }
}
