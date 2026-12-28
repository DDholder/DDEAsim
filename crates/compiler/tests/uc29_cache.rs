//! UC29 真实联合电路。三种试验配置共用同一冻结输入，并以正式入口逐帧对照。
use anyhow::{Context, Result, ensure};
use ddea_compiler::{CacheStudy, CircuitRun, compile_static};
use ddea_kernel::{Device, DeviceKind, Element, Gates, Kind, Network, SwitchOptions, Transient};
use ddea_project::{Project, prepare_input, read_project, sha256};
use serde_json::{Value, json};
use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

fn fixture(name: &str) -> Result<Project> {
    let mut p = read_project(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/control/unified/joint")
            .join(format!("{name}.ddec")),
    )?;
    if name != "dual" {
        p.document["experiment"]["endTime"] = json!(0.0002);
        p.document["experiment"]["step"]["time"] = json!(0.0001);
    }
    // 同步比较器和 M3 硬件的基准计数均为 100 ns，每拍留一帧。
    p.document["experiment"]["samplePeriod"] = json!(1e-7);
    Ok(p)
}

struct Trace {
    channels: Value,
    frames: Vec<Value>,
    digest: String,
}

fn trace(
    snapshot: &Value,
    root: &Path,
    policy: Option<CacheStudy>,
    name: &str,
) -> Result<(Trace, Value)> {
    let start = Instant::now();
    let ready = match policy {
        Some(policy) => CircuitRun::initialize_profiled(snapshot, root, policy)?,
        None => CircuitRun::initialize(snapshot, root)?,
    };
    let initialized = start.elapsed();
    let (mut run, plan) = ready.accept_initial()?;
    let accepted = start.elapsed();
    let mut frames = vec![run.step()?];
    let first = start.elapsed();
    let count = plan["samples"].as_u64().context("缺少记录帧数。")?;
    let advancing = Instant::now();
    for _ in 1..count {
        frames.push(run.step()?);
    }
    let advanced = advancing.elapsed();
    ensure!(frames.last().unwrap()["done"] == true, "未接受终帧。");
    for (tick, row) in frames.iter().enumerate() {
        assert_eq!(row["seq"], tick + 1);
        assert!((row["time"].as_f64().unwrap() - tick as f64 * 1e-7).abs() < 1e-16);
    }
    let recorded = Instant::now();
    let mut bytes = Vec::new();
    for row in &frames {
        serde_json::to_writer(&mut bytes, row)?;
        bytes.push(b'\n');
    }
    let serialized = recorded.elapsed();
    let digest = sha256(&bytes);
    let stats = run.stats();
    let solver = stats.solver;
    let events = frames.iter().flat_map(|f| f["events"].as_array().unwrap());
    let mut record = json!({
        "mode":name,"samples":count,"framesSha256":digest,"bytes":bytes.len(),
        "samplePeriod":plan["samplePeriod"],"endTime":plan["endTime"],"maxStep":plan["maxStep"],
        "initialRows":plan["rows"].as_array().unwrap().len(),
        "channels":plan["channels"].as_array().unwrap().len(),
        "events":events.clone().count(),"controlCommits":events.filter(|e|e["source"]=="control.sample").count(),
        "timingNs":{"initialize":initialized.as_nanos(),"acceptInitial":(accepted-initialized).as_nanos(),
            "firstFromStart":first.as_nanos(),"advance":advanced.as_nanos(),"serialize":serialized.as_nanos()},
        "steps":stats.frames-1,"retries":stats.retries,"roots":stats.roots,"edges":stats.edges,
        "lu":{"requests":solver.requests,"hits":solver.hits,"factorizations":solver.factorizations,
            "invalidations":solver.invalidations}
    });
    if let Some(profile) = run.profile() {
        let p = profile.plant;
        assert_eq!(p.hits + p.assemblies, p.attempts);
        assert!(p.peak_matrix_bytes <= 16 * 1024 * 1024);
        assert!(p.resolutions <= p.attempts);
        assert_eq!(
            solver.hits == 0,
            matches!(policy, Some(CacheStudy::Disabled))
        );
        match policy {
            Some(CacheStudy::LuAndTopology(n)) => assert!(p.peak_entries <= n),
            _ => assert_eq!((p.hits, p.peak_entries, p.peak_matrix_bytes), (0, 0, 0)),
        }
        record["topology"] = json!({"assemblies":p.assemblies,"hits":p.hits,
            "resolutions":p.resolutions,"iterations":p.attempts,"revisions":p.revisions,
            "evictions":p.evictions,"invalidations":p.invalidations,"oversize":p.oversize,
            "peakEntries":p.peak_entries,"peakMatrixBytes":p.peak_matrix_bytes});
        record["appointments"] = json!(profile.appointments);
        record["gateIterations"] = json!(profile.gate_iterations);
        let as_ns = |d: Duration| json!(d.as_nanos());
        let timing = &mut record["timingNs"];
        timing["joint"] = as_ns(profile.joint);
        timing["observations"] = as_ns(profile.observations);
        timing["modeResolution"] = as_ns(p.settle);
        timing["integration"] = as_ns(p.integration);
        timing["rootCandidates"] = as_ns(p.probes);
    } else {
        assert!(policy.is_none());
    }
    Ok((
        Trace {
            channels: plan["channels"].clone(),
            frames,
            digest,
        },
        record,
    ))
}

fn compare(expected: &Trace, actual: &Trace, label: &str) -> Result<()> {
    ensure!(
        expected.channels == actual.channels && expected.frames.len() == actual.frames.len(),
        "{label} 通道或记录帧数不同。"
    );
    for (k, (a, b)) in expected.frames.iter().zip(&actual.frames).enumerate() {
        if a != b {
            let diff = |field: &str| {
                a[field]
                    .as_array()
                    .unwrap()
                    .iter()
                    .zip(b[field].as_array().unwrap())
                    .position(|(x, y)| x != y)
            };
            anyhow::bail!(
                "{label} 第 {} 帧首次不同，首个通道 {:?}，首个事件 {:?}，时刻 {}。",
                k + 1,
                diff("values"),
                diff("events"),
                a["time"]
            );
        }
    }
    ensure!(
        expected.digest == actual.digest,
        "{label} 原始帧字节不一致。"
    );
    Ok(())
}

fn experiment(p: &Project, id: &str, cases: &mut Vec<Value>) -> Result<Trace> {
    let before = Instant::now();
    let (root, snapshot) = prepare_input(p)?;
    let frozen = before.elapsed();
    let compiling = Instant::now();
    let plan = compile_static(&snapshot)?;
    let compiled = compiling.elapsed();
    let (expected, baseline) = trace(&snapshot, &root, None, "default")?;
    let mut profiles = vec![baseline];
    for (study, name) in [
        (CacheStudy::Disabled, "disabled"),
        (CacheStudy::LuOnly, "lu"),
        (CacheStudy::LuAndTopology(16), "lu+topology"),
    ] {
        let (result, metrics) = trace(&snapshot, &root, Some(study), name)?;
        compare(&expected, &result, &format!("{id}/{name}"))?;
        for field in [
            "steps",
            "retries",
            "roots",
            "edges",
            "events",
            "controlCommits",
        ] {
            assert_eq!(profiles[0][field], metrics[field], "{id}/{name}/{field}");
        }
        if name != "disabled" {
            assert_eq!(profiles[0]["lu"], metrics["lu"]);
        }
        profiles.push(metrics);
    }
    let optimized = &profiles[3]["topology"];
    if id != "protection" {
        assert!(optimized["hits"].as_u64().unwrap() > 0, "{id}");
        assert!(optimized["assemblies"].as_u64() < profiles[2]["topology"]["assemblies"].as_u64());
    }
    if p.document["experiment"].get("step").is_some() {
        assert_eq!(optimized["revisions"], 1);
        assert!(optimized["invalidations"].as_u64().unwrap() > 0);
    }
    cases.push(json!({"case":id,"snapshotDigest":snapshot["digest"],"planDigest":plan["planDigest"],
        "freezeNs":frozen.as_nanos(),"compileNs":compiled.as_nanos(),"equivalent":true,"profiles":profiles}));
    Ok(expected)
}

fn observations(a: &Trace, b: &Trace) {
    let original = a.channels.as_array().unwrap();
    let extra = b.channels.as_array().unwrap();
    assert!(extra.len() > original.len());
    assert_eq!(a.frames.len(), b.frames.len());
    for (left, right) in a.frames.iter().zip(&b.frames) {
        assert_eq!(left["events"], right["events"]);
        for (i, channel) in original.iter().enumerate() {
            let j = extra.iter().position(|c| c["id"] == channel["id"]).unwrap();
            assert_eq!(left["values"][i], right["values"][j]);
        }
    }
}

fn rollback() -> Result<Value> {
    let mut net = Network::default();
    net.linear.extend([
        Element::new(Kind::R, "load", "p", "0", 10.),
        Element::new(Kind::Current, "i", "0", "p", 1.),
        Element::new(Kind::Current, "j", "0", "p", 0.),
        Element::new(Kind::R, "r", "v", "0", 1000.),
        Element::new(Kind::C, "c", "v", "0", 1e-6),
    ]);
    net.initial.insert("c".into(), 1.);
    let mut sw = Device::new(DeviceKind::Switch, "sw", "p", "0", "g");
    sw.on_resistance = 10.;
    net.devices.extend([
        sw,
        Device::new(DeviceKind::Switch, "short", "v", "0", "fault"),
    ]);
    let off = Gates::new();
    let on = Gates::from([("g".to_owned(), true)]);
    let fault = Gates::from([("fault".to_owned(), true)]);
    assert!(Transient::profiled(net.clone(), Default::default(), &off, 33).is_err());
    let mut fresh = Transient::new(
        net.clone(),
        SwitchOptions {
            cache_capacity: 0,
            ..Default::default()
        },
    )?;
    let mut job = Transient::profiled(net, Default::default(), &off, 2)?;
    for k in 1..=6 {
        let gates = if k % 2 == 0 { &off } else { &on };
        job.advance(k as f64 * 1e-5, gates)?;
        fresh.advance(k as f64 * 1e-5, gates)?;
        assert_eq!(job.sample(), fresh.sample());
    }
    let before = job.sample();
    let stats = job.profile().unwrap();
    assert!(stats.hits > 0 && stats.peak_entries == 2);
    // 两个独立源各自有限，但同节点叠加导致重建失败，旧网络和旧表都要保留。
    assert!(
        job.set_values([
            ("i", Kind::Current, f64::MAX),
            ("j", Kind::Current, f64::MAX)
        ])
        .is_err()
    );
    assert_eq!(job.profile(), Some(stats));
    assert_eq!(job.sample(), before);
    assert!(job.advance(0.0001, &fault).is_err());
    assert_eq!(job.sample(), before);
    for r in [10., 10f64.next_up(), 20.] {
        job.set_resistance("load", r)?;
        fresh.set_resistance("load", r)?;
        assert_eq!(job.sample(), fresh.sample());
        for gates in [&on, &off] {
            let next = job.time() + 1e-5;
            job.advance(next, gates)?;
            fresh.advance(next, gates)?;
            assert_eq!(job.sample(), fresh.sample());
        }
    }
    let p = job.profile().unwrap();
    assert_eq!(p.revisions, 2);
    assert!(p.evictions > 0 && p.invalidations >= 2);
    Ok(
        json!({"capacity":2,"invalidations":p.invalidations,"evictions":p.evictions,
        "revisions":p.revisions,"hits":p.hits,"updateRolledBack":true,"gateRolledBack":true}),
    )
}

#[test]
fn uc29_cache_equivalence_and_profile() -> Result<()> {
    let mut cases = Vec::new();
    let m2 = fixture("m2")?;
    let reference = experiment(&m2, "m2", &mut cases)?;
    experiment(&fixture("m3")?, "m3", &mut cases)?;
    experiment(&fixture("dual")?, "dual", &mut cases)?;
    let mut changed = m2.clone();
    changed.document["instances"][0]["overrides"]["kp"] = json!(0.04);
    let parameter = experiment(&changed, "parameter", &mut cases)?;
    assert_ne!(reference.digest, parameter.digest);
    let mut wired = m2.clone();
    wired.document["experiment"]["coupling"]["measurements"][1]["p"] = json!("in");
    let rewire = experiment(&wired, "feedback", &mut cases)?;
    assert_ne!(reference.digest, rewire.digest);
    let mut network = m2.clone();
    let parts = network.document["components"].as_array_mut().unwrap();
    // 对称地互换物理负载两端，输出电压相同，支路电流方向必须翻转。
    let load = parts.iter_mut().find(|c| c["id"] == "load").unwrap();
    load["p"] = json!("0");
    load["n"] = json!("out");
    let reversed = experiment(&network, "rewire", &mut cases)?;
    assert_ne!(reference.digest, reversed.digest);
    let channel = |t: &Trace| {
        t.channels
            .as_array()
            .unwrap()
            .iter()
            .position(|c| c["kind"] == "current" && c["component"] == "load")
            .unwrap()
    };
    let i = channel(&reference);
    let j = channel(&reversed);
    for (a, b) in reference.frames.iter().zip(&reversed.frames) {
        assert_eq!(
            a["values"][i].as_f64().unwrap(),
            -b["values"][j].as_f64().unwrap()
        );
        assert_eq!(a["events"], b["events"]);
    }
    let mut observed = m2.clone();
    observed.document["experiment"]["observations"] =
        json!({"version":1,"pairs":[{"p":"in","n":"out"}]});
    observations(
        &reference,
        &experiment(&observed, "observations", &mut cases)?,
    );
    // M3 硬件门极被异步比较器截断，随后发生二极管自然截止，再由故障封波。
    let mut protected = fixture("m3")?;
    let exp = &mut protected.document["experiment"];
    exp.as_object_mut().unwrap().remove("step");
    exp["endTime"] = json!(20e-6);
    exp["faults"] = json!([{"time":8e-6,"drive":"duty","active":true}]);
    exp["coupling"]["drivers"][0]["protection"] = json!({"kind":"current","component":"L1","sign":1,
        "direction":"rising","threshold":0.25,"release":0.05,"latched":true});
    for c in protected.document["components"].as_array_mut().unwrap() {
        if c["id"] == "L1" {
            c["initialCurrent"] = json!(0.);
        }
        if c["id"] == "C1" {
            *c = json!({"id":"clamp","type":"Voltage","p":"out","n":"0","value":12});
        }
    }
    let capture = experiment(&protected, "protection", &mut cases)?;
    let events = capture
        .frames
        .iter()
        .flat_map(|r| r["events"].as_array().unwrap());
    assert!(
        events
            .clone()
            .any(|e| e["kind"] == "root" && e["source"] == "D1")
    );
    assert!(events.clone().any(|e| e["kind"] == "protection"));
    let rollback = rollback()?;
    if let Some(path) = std::env::var_os("DDEA_U9_CIRCUIT") {
        let report = json!({"format":"ddea.uc29-circuit/1","cases":cases,"checks":rollback,
            "timingNotes":[
                "每种配置单次运行，计时为纳秒。相同冻结快照，禁缓存、仅 LU、LU 加装配表分别与正式入口逐帧、逐事件及完整字节对照。",
                "冻结包括依赖读取。编译为纯结构计划。初始化含重新校验和数值装配，首次接受单列。首帧从初始化开始，推进不含首帧，JSONL 序列化不含落盘。",
                "联合调度含传感、任务、门极准备和硬件提交。模式求解含初始与换流时的装配和一致性求解。寻根候选含探测重积分，积分含步长调整、排除界及根残差复查。子区间与总耗时有包含关系。",
                "矩阵字节只计装配缓存内 E、G、约束和储能矩阵。未计进程峰值、分配次数、磁盘、UI 或独立 LU 耗时。"]});
        serde_json::to_writer_pretty(File::create_new(path)?, &report)?;
    }
    Ok(())
}
