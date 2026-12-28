//! UC29 唯一测试入口。只在本测试进程的受测线程中计分配，不改变产品分配器。
use ddea_control::unified::{CachePolicy, Machine, PlanCache};
use ddea_project::{Project, control_plan, prepare_input, read_project};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    collections::BTreeMap,
    fs::OpenOptions,
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Clone, Copy, Default, Serialize)]
struct Sample {
    ns: u64,
    allocations: u64,
    bytes: u64,
}

thread_local! {
    static ACTIVE: Cell<Option<Sample>> = const { Cell::new(None) };
}

fn count(bytes: usize) {
    let _ = ACTIVE.try_with(|cell| {
        if let Some(mut cost) = cell.get() {
            cost.allocations += 1;
            cost.bytes += bytes as u64;
            cell.set(Some(cost));
        }
    });
}

struct Meter;
// 所有地址、大小、对齐和释放都原样委托给系统分配器，计数器本身不分配内存。
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static METER: Meter = Meter;

fn measured<T>(job: impl FnOnce() -> T) -> (T, Sample) {
    ACTIVE.set(Some(Sample::default()));
    let start = Instant::now();
    let output = job();
    let mut result = ACTIVE.take().unwrap();
    result.ns = start.elapsed().as_nanos() as u64;
    (output, result)
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn project() -> Project {
    read_project(root().join("tests/control/unified/independent/local-signals.ddea")).unwrap()
}

fn plan(project: &Project) -> Value {
    control_plan(&prepare_input(project).unwrap().1).unwrap()
}

fn wire(a: &str, b: &str, port: &str) -> Value {
    json!({"from":{"componentId":a,"portId":"out"},"to":{"componentId":b,"portId":port}})
}

fn dual() -> Project {
    let mut p = project();
    p.document["clocks"] = json!([
        {"clockId":"outer","period":0.0002},
        {"clockId":"inner","period":0.00001,"microstep":1}
    ]);
    p.document["components"] = json!([
        {"id":"ref","type":"Constant","clockId":"outer","value":0.7},
        {"id":"eV","type":"Sum","clockId":"outer","weights":{"in2":-1}},
        {"id":"v","type":"PI","clockId":"outer","kp":0.2,"ki":100},
        {"id":"eI","type":"Sum","clockId":"inner","weights":{"in2":-1}},
        {"id":"i","type":"PI","clockId":"inner","kp":0.1,"ki":20},
        {"id":"z","type":"UnitDelay","clockId":"inner"}
    ]);
    let mut down = wire("z", "eV", "in2");
    down["transfer"] = json!({"kind":"decimate","phase":19,"filter":"boxcar"});
    let mut up = wire("v", "eI", "in1");
    up["transfer"] = json!({"kind":"hold"});
    p.document["controlLinks"] = json!([
        wire("ref", "eV", "in1"),
        down,
        wire("eV", "v", "in"),
        up,
        wire("z", "eI", "in2"),
        wire("eI", "i", "in"),
        wire("i", "z", "in")
    ]);
    p.document["experiment"]["endTime"] = json!(0.001);
    p
}

fn chain() -> Project {
    let mut p = project();
    let mut blocks = vec![json!({"id":"b0","type":"Constant","clockId":"sample","value":1})];
    let mut links = vec![];
    for n in 1..128 {
        let id = format!("b{n}");
        links.push(wire(&format!("b{}", n - 1), &id, "in"));
        blocks.push(json!({"id":id,"type":"Gain","clockId":"sample","gain":1.001}));
    }
    p.document["components"] = blocks.into();
    p.document["controlLinks"] = links.into();
    p
}

fn linear() -> Project {
    let mut p = project();
    p.document["components"] = json!([
        {"id":"a","type":"Sum","clockId":"sample","weights":{"in2":0.5}},
        {"id":"b","type":"Gain","clockId":"sample","gain":0.2},
        {"id":"x","type":"Constant","clockId":"sample","value":1}
    ]);
    p.document["controlLinks"] = json!([
        wire("x", "a", "in1"),
        wire("b", "a", "in2"),
        wire("a", "b", "in")
    ]);
    p
}

fn percentile(samples: &[Sample], field: impl Fn(&Sample) -> u64) -> Value {
    let mut values: Vec<_> = samples.iter().map(field).collect();
    values.sort_unstable();
    let n = values.len();
    json!({"median":values[(n-1)/2],"p95":values[(95*n).div_ceil(100)-1]})
}

fn bench(plan: &Value, policy: CachePolicy) -> Value {
    let input = BTreeMap::new();
    let mut cache = PlanCache::new(policy);
    let (cold, compile) = measured(|| cache.compile(plan).unwrap());
    let (mut machine, rebind) = measured(|| cache.compile(plan).unwrap());
    let mut baseline = Machine::compile_uncached(plan).unwrap();
    let mut samples = Vec::new();
    let mut io = Vec::new();
    let mut count = 0;
    let mut bytes = 0;
    for _ in 0..100 {
        let t = baseline.next_tick().unwrap();
        assert_eq!(machine.next_tick(), Some(t));
        let expected = baseline.fire(t, &input).unwrap();
        let (events, cost) = measured(|| machine.fire(t, &input).unwrap());
        let (encoded, serialize) = measured(|| serde_json::to_vec(&events).unwrap());
        assert_eq!(encoded, serde_json::to_vec(&expected).unwrap());
        assert_eq!(machine.values(), baseline.values());
        samples.push(cost);
        io.push(serialize);
        count += events.len();
        bytes += encoded.len();
    }
    let stats = machine.cache_stats();
    if policy.combinations {
        let combinations = if plan["tasks"].as_array().unwrap().len() == 2 {
            2
        } else {
            1
        };
        assert_eq!(stats.combination_builds, combinations);
        assert_eq!(stats.combination_hits, 100 - combinations);
    } else {
        assert_eq!(stats.combination_hits, 0);
        assert_eq!(stats.combination_builds, 100);
    }
    assert_eq!(stats.graph_builds == 0, policy.topology);
    assert_eq!(
        stats.graph_hits,
        cold.cache_stats().graph_builds * u64::from(policy.topology)
    );
    let steady = &samples[1..];
    json!({"policy":policy,"coldCompile":compile,"coldStats":cold.cache_stats(),
        "rebind":rebind,"stats":stats,"first":samples[0],"events":count,"encodedBytes":bytes,
        "steady":{"ns":percentile(steady,|c|c.ns),"bytes":percentile(steady,|c|c.bytes),
            "allocations":percentile(steady,|c|c.allocations)},
        "fireSamples":samples,"serializeSamples":io,"identical":true})
}

fn compile_case(cache: &mut PlanCache, p: &Project) -> (Machine, Value) {
    let input = plan(p);
    let (mut actual, cost) = measured(|| cache.compile(&input).unwrap());
    let mut expected = Machine::compile_uncached(&input).unwrap();
    let inputs = BTreeMap::new();
    assert_eq!(actual.fire(0, &inputs), expected.fire(0, &inputs));
    let stats = actual.cache_stats();
    (actual, json!({"compile":cost,"stats":stats}))
}

fn invalidation() -> Value {
    let mut cache = PlanCache::default();
    let mut p = linear();
    let (machine, cold) = compile_case(&mut cache, &p);
    assert_eq!(machine.cache_stats().linear_builds, 1);
    let full = machine.values();
    let selected = machine
        .observation(&BTreeMap::from([("duty".into(), "b.out".into())]))
        .unwrap();
    let (one, one_cost) = measured(|| machine.read_selected(&selected).unwrap());
    let (_, all_cost) = measured(|| machine.values());
    assert_eq!(one["duty"], full["b.out"]);
    assert_eq!(one.len(), 1);
    assert_eq!(machine.clone().read_selected(&selected).unwrap(), one);
    assert!(
        machine
            .observation(&BTreeMap::from([("z".into(), "missing.out".into())]))
            .is_err()
    );
    p.document["experiment"]["samplePeriod"] = json!(0.00002);
    let (observed, observation) = compile_case(&mut cache, &p);
    assert_eq!(observed.cache_stats().linear_hits, 1);
    assert_eq!(observed.values(), full);
    assert!(observed.read_selected(&selected).is_err());
    let mut more = p.clone();
    more.document["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"A","type":"Scope","clockId":"sample"}));
    more.document["controlLinks"]
        .as_array_mut()
        .unwrap()
        .push(wire("b", "A", "in1"));
    let (added, add_scope) = compile_case(&mut cache, &more);
    let (removed, remove_scope) = compile_case(&mut cache, &p);
    for m in [added, removed] {
        assert_eq!(m.cache_stats().graph_hits, 1);
        assert_eq!(m.cache_stats().linear_hits, 1);
        assert_eq!(m.values(), full);
    }
    p.document["components"][2]["value"] = json!(2.);
    let (rhs, right) = compile_case(&mut cache, &p);
    assert_eq!(rhs.cache_stats().linear_hits, 1);
    assert_eq!(rhs.values()["b.out"], full["b.out"] * 2.);
    p.document["components"][1]["gain"] = json!(0.25);
    let (matrix, coefficient) = compile_case(&mut cache, &p);
    assert_eq!(matrix.cache_stats().graph_hits, 1);
    assert_eq!(matrix.cache_stats().linear_builds, 1);
    let without_linear = CachePolicy {
        linear: false,
        ..Default::default()
    };
    let mut no_linear = PlanCache::new(without_linear);
    compile_case(&mut no_linear, &p);
    let (recomputed, linear_off) = compile_case(&mut no_linear, &p);
    assert_eq!(recomputed.cache_stats().linear_builds, 1);
    assert_eq!(recomputed.values(), matrix.values());
    p.document["components"][1]["gain"] = json!(2.);
    assert!(
        cache
            .compile(&plan(&p))
            .err()
            .unwrap()
            .starts_with("control.loop_singular")
    );
    p.document["components"][1]["gain"] = json!(0.);
    let (zero, non_direct) = compile_case(&mut cache, &p);
    assert_eq!(zero.cache_stats().graph_builds, 1);
    assert_eq!(zero.cache_stats().linear_builds, 0);
    p.document["controlLinks"][2] = wire("x", "b", "in");
    let (wired, wiring) = compile_case(&mut cache, &p);
    assert_eq!(wired.cache_stats().graph_builds, 1);
    p.document["clocks"][0]["period"] = json!(0.00002);
    let (clock, timing) = compile_case(&mut cache, &p);
    assert_eq!(clock.cache_stats().graph_builds, 1);
    json!({"cold":cold,"oneOutput":one_cost,"allOutputs":all_cost,"observation":observation,
        "addScope":add_scope,"removeScope":remove_scope,
        "rightHandSide":right,"coefficient":coefficient,"linearOff":linear_off,"zeroWeight":non_direct,
        "wiring":wiring,"clock":timing})
}

fn isolation() {
    // 联合快照复制后共用暂存区，在 ISR 上交替推进和拒绝采样，不得串入上一条轨迹。
    let p = read_project(root().join("tests/control/unified/independent/buck-controller.ddea"))
        .unwrap();
    let input = plan(&p);
    let mut m = Machine::compile(&input).unwrap();
    let mut copy = m.clone();
    let r = Machine::compile_uncached(&input).unwrap();
    let mut a = r.clone();
    let mut b = r;
    let mut tick = 0;
    for n in 0..30 {
        let dt = if n % 2 == 0 { 10_000_000 } else { 9_000_000 };
        tick += dt;
        let before = m.values();
        assert!(m.fire_interrupt(tick, dt, &BTreeMap::new()).is_err());
        assert_eq!(before, m.values());
        for (actual, expected, measurement) in [(&mut m, &mut a, 11.), (&mut copy, &mut b, 13.)] {
            let sample = BTreeMap::from([
                ("reference".into(), 12.),
                ("measurement".into(), measurement),
            ]);
            assert_eq!(
                actual.fire_interrupt(tick, dt, &sample).unwrap(),
                expected.fire_interrupt(tick, dt, &sample).unwrap()
            );
            assert_eq!(actual.values(), expected.values());
        }
        assert_ne!(m.values(), copy.values());
    }
}

fn limits() -> Value {
    let mut input = plan(&project());
    let block = input["blocks"][0].clone();
    input["blocks"] = vec![block; 1025].into();
    let (error, cost) = measured(|| Machine::compile(&input).err().unwrap());
    assert!(error.starts_with("control.limit"));
    assert!(cost.bytes < 4096);
    let mut input = plan(&project());
    input["tasks"] = vec![input["tasks"][0].clone(); 257].into();
    let (error, clock) = measured(|| Machine::compile(&input).err().unwrap());
    assert!(error.starts_with("control.limit"));
    assert!(clock.bytes < 4096);
    json!({"blocks1025":cost,"tasks257":clock})
}

#[test]
fn uc29_cache_and_uncached_events() {
    isolation();
    let mut cases = json!({});
    for (name, p) in [
        ("small", project()),
        ("dual", dual()),
        ("chain128", chain()),
        ("linear", linear()),
    ] {
        let (input, planning) = measured(|| plan(&p));
        let mut variants = json!({});
        for (case, policy) in [
            ("off", CachePolicy::OFF),
            (
                "topology",
                CachePolicy {
                    topology: true,
                    linear: true,
                    ..CachePolicy::OFF
                },
            ),
            (
                "combinations",
                CachePolicy {
                    workspace: false,
                    ..Default::default()
                },
            ),
            (
                "workspace",
                CachePolicy {
                    combinations: false,
                    ..Default::default()
                },
            ),
            ("all", CachePolicy::default()),
        ] {
            variants[case] = bench(&input, policy);
        }
        let before = &variants["off"]["steady"]["allocations"]["median"];
        let after = &variants["all"]["steady"]["allocations"]["median"];
        assert!(after.as_u64() < before.as_u64());
        println!("{name} 的稳态每拍分配次数中位数从 {before} 降至 {after}。");
        cases[name] = json!({"planning":planning,"variants":variants});
    }
    let report = json!({"ok":true,"format":"ddea.control-cache-benchmark/1","ticks":100,
        "cases":cases,"invalidation":invalidation(),"overBudget":limits()});
    if let Some(target) = std::env::var_os("DDEA_U9_CONTROL") {
        let path = root().join(PathBuf::from(target));
        let parent = path.parent().unwrap().canonicalize().unwrap();
        assert!(parent.starts_with(root().join("target").canonicalize().unwrap()));
        let output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap();
        serde_json::to_writer(output, &report).unwrap();
    }
}
