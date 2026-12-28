//! 通用 L1 的右极限提交窗口。仅消费完整 P2 归档，不调用求解器、不修改源记录。
//! 旧版 G1 刻度记录继续由 crate::window 独立处理。
use super::*;
use ddea_project::{circuit_plan, local_root, verify_snapshot};
use sha2::{Digest, Sha256};
use switching::{GateEvent, ReplayInitial, ReplayWindow};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowMap {
    /// 起止均为 P2 提交序号，编号从 1 开始，包含两端。
    pub start_commit: u64,
    pub end_commit: u64,
    /// 电气栅极按器件实例标识选择，不可使用调制器标识或模拟电压。
    pub high_drive: String,
    pub low_drive: String,
    pub bus_node: String,
    pub switch_node: String,
    pub output_node: String,
    pub reference_node: String,
    pub load_inductor: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommittedWindow {
    pub run_id: String,
    /// L1 原始输入摘要。
    pub digest: String,
    /// 整个 P2 记录的清单及所有已提交帧摘要，包括裁窗之外的控制状态和事件。
    pub record_digest: String,
    pub mapping: WindowMap,
    pub side: String,
    pub load_h: f64,
    pub window: ReplayWindow,
    /// 将电感参数、门极序列和初态绑定到来源，避免离线误用其他窗口。
    pub window_digest: String,
}

impl CommittedWindow {
    fn seal(&self) -> Result<String> {
        hash(&(
            "ddea.pcb.l1-window/1",
            &self.run_id,
            &self.digest,
            &self.record_digest,
            &self.mapping,
            &self.side,
            self.load_h,
            &self.window,
        ))
    }
    pub fn validate(&self) -> Result<()> {
        self.mapping.validate()?;
        if self.run_id.trim().is_empty()
            || self.side != "right"
            || !self.load_h.is_finite()
            || self.load_h <= 0.
            || [&self.digest, &self.record_digest]
                .iter()
                .any(|d| d.len() != 64 || !d.bytes().all(|c| c.is_ascii_hexdigit()))
            || self.window_digest != self.seal()?
        {
            return Err(problem(
                "windowDigest",
                "裁窗摘要、侧别、元件参数或来源信息不符",
            ));
        }
        Ok(())
    }
}

struct Channels {
    names: [String; 6],
    sources: [String; 2],
    load_h: f64,
}

impl WindowMap {
    pub fn eka() -> Self {
        Self {
            start_commit: 1,
            end_commit: 11,
            high_drive: "hi".into(),
            low_drive: "lo".into(),
            bus_node: "in".into(),
            switch_node: "sw".into(),
            output_node: "out".into(),
            reference_node: "0".into(),
            load_inductor: "L1".into(),
        }
    }
    fn validate(&self) -> Result<()> {
        let nodes = [
            &self.bus_node,
            &self.switch_node,
            &self.output_node,
            &self.reference_node,
        ];
        if self.start_commit == 0
            || self.end_commit <= self.start_commit
            || nodes
                .iter()
                .enumerate()
                .any(|(i, n)| n.trim().is_empty() || nodes[..i].contains(n))
            || self.high_drive == self.low_drive
            || [&self.high_drive, &self.low_drive, &self.load_inductor]
                .iter()
                .any(|s| s.trim().is_empty())
        {
            return Err(problem(
                "windowMap",
                "提交范围或端子映射无效，高低侧、供电、开关点、输出和参考必须分别指定",
            ));
        }
        Ok(())
    }

    fn channels(&self, plan: &Value) -> Result<Channels> {
        self.validate()?;
        let channels = plan["channels"]
            .as_array()
            .ok_or_else(|| problem("channels", "缺少通道目录"))?;
        let parts = plan["components"]
            .as_array()
            .ok_or_else(|| problem("components", "冻结电路缺少元件目录"))?;
        let find = |kind: &str, unit: &str, fields: &[(&str, &String)]| -> Result<String> {
            let mut candidates = channels.iter().filter(|c| {
                c["kind"] == kind
                    && c["unit"] == unit
                    && c["side"] == "right"
                    && fields.iter().all(|(key, v)| c[*key] == v.as_str())
            });
            let Some(id) = candidates.next().and_then(|c| c["id"].as_str()) else {
                return Err(problem(
                    "channels",
                    "找不到指定的右极限通道，须核对信号种类、端序和单位",
                ));
            };
            if candidates.next().is_some() {
                return Err(problem(id, "通道映射不唯一"));
            }
            Ok(id.to_owned())
        };
        let voltage = |node| find("voltage", "V", &[("p", node), ("n", &self.reference_node)]);
        let gate = |drive: &String, p: &String, n: &String| -> Result<String> {
            let mut chips = parts.iter().filter(|c| {
                (if c["gate"].is_string() {
                    &c["id"]
                } else {
                    &c["drive"]
                }) == drive.as_str()
                    && c["p"] == p.as_str()
                    && c["n"] == n.as_str()
                    && matches!(c["type"].as_str(), Some("Mosfet" | "Switch" | "IGBT"))
            });
            if chips.next().is_none() || chips.next().is_some() {
                return Err(problem(
                    drive,
                    "请指定半桥高侧或低侧开关器件的唯一标识，并核对端序和器件状态通道",
                ));
            }
            find("gate", "1", &[("drive", drive)])
        };
        let coil = &self.load_inductor;
        let load_h = parts
            .iter()
            .find(|p| p["id"] == coil.as_str() && p["type"] == "L")
            .and_then(|p| p["value"].as_f64())
            .filter(|l| l.is_finite() && *l > 0.)
            .ok_or_else(|| problem(coil, "所选支路缺少有效负载电感"))?;
        Ok(Channels {
            names: [
                gate(&self.high_drive, &self.bus_node, &self.switch_node)?,
                gate(&self.low_drive, &self.switch_node, &self.reference_node)?,
                voltage(&self.bus_node)?,
                voltage(&self.output_node)?,
                voltage(&self.switch_node)?,
                find(
                    "current",
                    "A",
                    &[
                        ("component", coil),
                        ("p", &self.switch_node),
                        ("n", &self.output_node),
                    ],
                )?,
            ],
            sources: [
                format!("gate.{}", self.high_drive),
                format!("gate.{}", self.low_drive),
            ],
            load_h,
        })
    }
}

fn level(q: &Value) -> Result<bool> {
    match q.as_f64() {
        Some(0.) => Ok(false),
        Some(1.) => Ok(true),
        _ => Err(problem("gate", "门极状态必须是数值 0 或 1")),
    }
}

fn push_edge(events: &mut Vec<GateEvent>, time_s: f64, gates: [bool; 2]) -> Result<()> {
    if gates == [true, true]
        || !time_s.is_finite()
        || events.last().is_some_and(|p| p.time_s >= time_s)
        || events.len() >= 8192
    {
        return Err(problem(
            "events",
            "门极同时导通、时间轴不严格递增或窗口已超过 8192 个事件",
        ));
    }
    events.push(GateEvent {
        time_s,
        high_on: gates[0],
        low_on: gates[1],
    });
    Ok(())
}

// 事件使用 eventTime。一个采样间隔可能含多个边沿，同一时刻两个门极的切换必须原子提交。
// 逐帧核对左右值，即使这些采样位于窗口之外。
fn decode(
    frames: &mut dyn Iterator<Item = Value>,
    manifest: &Value,
    map: &WindowMap,
    channels: &Channels,
) -> Result<(ReplayWindow, String)> {
    let mut hash = Sha256::new();
    let mut update = |v: &Value| -> Result<()> {
        let bytes = serde_json::to_vec(v).map_err(|_| problem("record", "无法序列化 L1 提交"))?;
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
        Ok(())
    };
    update(manifest)?;
    let mut gates = [false; 2];
    let mut previous = None;
    let mut start = None;
    let mut stop = None;
    let mut events = Vec::new();
    let mut seq = 0;
    for frame in frames {
        update(&frame)?;
        seq += 1;
        let time = frame["time"]
            .as_f64()
            .filter(|t| t.is_finite())
            .ok_or_else(|| problem("time", "L1 缺少提交时刻"))?;
        if frame["s"] != seq || frame["microstep"] != 0 || previous.is_some_and(|t| time <= t) {
            return Err(problem("time", "L1 提交序号、时间轴或微步不连续"));
        }
        let include = seq > map.start_commit && seq <= map.end_commit;
        let mut selected = frame["events"]
            .as_array()
            .ok_or_else(|| problem("events", "缺少提交事件"))?
            .iter()
            .filter_map(|e| {
                channels
                    .sources
                    .iter()
                    .position(|id| e["source"] == id.as_str())
                    .map(|i| (i, e))
            })
            .peekable();
        while let Some(&(_, event)) = selected.peek() {
            let t = event["eventTime"]
                .as_f64()
                .filter(|t| t.is_finite())
                .ok_or_else(|| problem("eventTime", "门极事件未提供物理时刻"))?;
            if t < 0. || t > time || previous.is_some_and(|last| t <= last) {
                return Err(problem("eventTime", "门极事件不在当前提交所属的时间区间内"));
            }
            let mut seen = [false; 2];
            while let Some((i, e)) = selected.next_if(|(_, e)| e["eventTime"].as_f64() == Some(t)) {
                let left = level(&e["left"])?;
                let right = level(&e["right"])?;
                if seen[i] || left != gates[i] || left == right {
                    return Err(problem(
                        &channels.sources[i],
                        "门极左右极限与上次提交不符、边沿无变化或同刻重复",
                    ));
                }
                gates[i] = right;
                seen[i] = true;
            }
            if gates == [true, true] {
                return Err(problem("events", "提交状态存在上下管同时导通"));
            }
            if include {
                push_edge(&mut events, t, gates)?;
            }
        }
        let read = |i: usize| &frame["values"][channels.names[i].as_str()];
        if [level(read(0))?, level(read(1))?] != gates {
            return Err(problem("gate", "门极边沿与已提交的右极限状态不一致"));
        }
        if seq == map.start_commit {
            let get = |i| {
                read(i)
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .ok_or_else(|| problem("initial", "起点缺少有效电感电流或端口电压"))
            };
            let initial = ReplayInitial {
                bus_v: get(2)?,
                output_v: get(3)?,
                switch_v: get(4)?,
                load_a: get(5)?,
            };
            if initial.bus_v <= 0. {
                return Err(problem("busV", "窗口母线初始电压须为正"));
            }
            start = Some((time, initial));
            push_edge(&mut events, time, gates)?;
        }
        if seq == map.end_commit {
            stop = Some(time);
        }
        previous = Some(time);
    }
    let (start_s, initial) = start.ok_or_else(|| problem("startCommit", "起点没有已提交状态"))?;
    let end_s = stop.ok_or_else(|| problem("endCommit", "终点超出完整提交范围"))?;
    Ok((
        ReplayWindow {
            start_s,
            end_s,
            initial,
            events,
        },
        format!("{:x}", hash.finalize()),
    ))
}

/// 完整校验通用 L1 P2 归档及资源。按块解码，P2 确认所有提交和指标后才返回窗口。
pub fn from_l1(dir: &Path, map: &WindowMap) -> Result<CommittedWindow> {
    map.validate()?;
    let dir = local(dir)?;
    let read = |name: &str| -> Result<Value> {
        ddea_project::parse_json(&read_limited(&dir.join(name), 64 << 20)?)
            .map_err(|_| problem(name, "通用 L1 归档 JSON 无效"))
    };
    let manifest = read("manifest.json")?;
    if manifest["engine"] != "circuit-l1/1" {
        return Err(problem(
            "engine",
            "需要完整通用 L1 记录，旧版 G1 请使用原来的刻度短窗",
        ));
    }
    let run_id = manifest["runId"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| problem("runId", "缺少 L1 运行标识"))?;
    let root = manifest["projectRoot"]
        .as_str()
        .map(Path::new)
        .filter(|p| local_root(p))
        .ok_or_else(|| problem("projectRoot", "L1 工程根目录必须是本机绝对路径"))?;
    let frozen = read("snapshot/input.json")?;
    let snapshot = verify_snapshot(&frozen, root)
        .map_err(|_| problem("snapshot", "L1 输入摘要或原始资源校验失败"))?;
    let plan =
        circuit_plan(&snapshot).map_err(|_| problem("plan", "无法从冻结电路还原提交计划"))?;
    let channels = map.channels(&plan)?;
    let (window, record_digest) =
        ddea_record::verify_record_with(&dir, &manifest, &snapshot, |frames| {
            decode(frames, &manifest, map, &channels)
        })
        .map_err(|_| {
            problem(
                "record",
                "P2 记录未完成，或采样时钟、单位、通道、事件和归档校验失败",
            )
        })??;
    let mut output = CommittedWindow {
        window,
        run_id: run_id.to_owned(),
        digest: snapshot["digest"]
            .as_str()
            .ok_or_else(|| problem("digest", "L1 缺少输入摘要"))?
            .to_owned(),
        record_digest,
        load_h: channels.load_h,
        side: "right".into(),
        mapping: map.clone(),
        window_digest: String::new(),
    };
    output.window_digest = output.seal()?;
    output.validate()?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ddea_record::{Recorder, RunResult, circuit_worker, publish_record};
    use std::path::PathBuf;

    fn example(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/pcb/parasitics")
            .join(name)
    }

    fn archive(change: impl FnOnce(&mut [Value])) -> anyhow::Result<tempfile::TempDir> {
        let out = tempfile::tempdir()?;
        let dir = out.path();
        let (root, snapshot) = ddea_project::prepare_entry(example("eka-l1.ddec"))?;
        fs::create_dir(dir.join("snapshot"))?;
        fs::write(
            dir.join("snapshot/input.json"),
            serde_json::to_vec(&snapshot)?,
        )?;
        let info = circuit_worker(&snapshot)?;
        let mut frames: Vec<Value> =
            serde_json::from_slice(&fs::read(example("eka-commits.json"))?)?;
        change(&mut frames);
        let count = frames.len() as u64;
        let mut writer = Recorder::new(dir, 4, 2)?;
        for frame in frames {
            writer.push(frame)?;
        }
        writer.flush()?;
        assert_eq!(writer.durable(), count);
        drop(writer);
        let status = RunResult {
            status: "completed".into(),
            last_seen: count,
            durable: count,
            complete: true,
            final_commit_known: true,
            ..RunResult::default()
        };
        publish_record(
            dir,
            "eka-window",
            root.to_str().unwrap(),
            &snapshot,
            &status,
            &info,
            &["accepted".into(), "completed".into()],
        )?;
        Ok(out)
    }

    fn verify(dir: &Path) {
        let mapping = WindowMap::eka();
        assert_eq!(
            serde_json::from_slice::<WindowMap>(&fs::read(example("eka-window.json")).unwrap())
                .unwrap(),
            mapping
        );
        let before = from_l1(dir, &mapping).unwrap();
        assert_eq!(before.load_h, 22e-6);
        assert_eq!(
            before.window.initial,
            ReplayInitial {
                bus_v: 24.,
                switch_v: 24.,
                output_v: 12.,
                load_a: 4.
            }
        );
        assert_eq!(
            before.window.events,
            vec![
                GateEvent {
                    time_s: 0.,
                    high_on: true,
                    low_on: false
                },
                GateEvent {
                    time_s: 2e-6,
                    high_on: false,
                    low_on: true
                },
                GateEvent {
                    time_s: 4e-6,
                    high_on: true,
                    low_on: false
                },
            ]
        );
        let mut changed = before.clone();
        changed.window.initial.load_a += 0.5;
        assert!(changed.validate().is_err());
        let mut study = switching::eka_dpt();
        study.load_h = before.load_h;
        let result: ParasiticResult =
            serde_json::from_slice(&fs::read(example("eka-original.json")).unwrap()).unwrap();
        let run = || {
            switching::run_replay(&result, &study, &before.window, &AtomicBool::new(false)).unwrap()
        };
        let replay = run();
        assert_eq!(replay.label, "开环重放（不向 L1 反馈）");
        assert_eq!(replay.window, before.window);
        assert_eq!(hash(&replay).unwrap(), hash(&run()).unwrap());
        assert_eq!(from_l1(dir, &mapping).unwrap(), before);
        let mut cropped = mapping.clone();
        cropped.start_commit = 6;
        cropped.end_commit = 10;
        let crop = from_l1(dir, &cropped).unwrap();
        assert_eq!(crop.record_digest, before.record_digest);
        assert_ne!(crop.window_digest, before.window_digest);
        assert_eq!(crop.window.start_s, 2.25e-6);
        assert_eq!(crop.window.initial.switch_v, 0.);
        assert!(crop.window.events[0].low_on && !crop.window.events[0].high_on);
        assert_eq!(crop.window.events.len(), 2);
        assert_eq!(crop.window.events[1].time_s, 4e-6);
        cropped.end_commit = 12;
        assert!(from_l1(dir, &cropped).is_err());
        let mut bad = mapping;
        std::mem::swap(&mut bad.high_drive, &mut bad.low_drive);
        assert!(from_l1(dir, &bad).is_err());
    }

    #[test]
    fn electrical_window_maps_device_ids_and_excludes_modulators() -> anyhow::Result<()> {
        let (_, snapshot) = ddea_project::prepare_entry(example("eka-l1.ddec"))?;
        let mut plan = circuit_plan(&snapshot)?;
        let mut map = WindowMap::eka();
        for drive in [&mut map.high_drive, &mut map.low_drive] {
            let switch = plan["components"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|c| c["drive"] == *drive)
                .unwrap();
            switch.as_object_mut().unwrap().remove("drive");
            switch["gate"] = json!(format!("g_{drive}"));
            let id = switch["id"].as_str().unwrap().to_owned();
            plan["channels"].as_array_mut().unwrap().push(json!({
                "kind":"gate","unit":"1","side":"right","drive":id,"id":format!("G{}",json!([id]))
            }));
            *drive = id;
        }
        let selected = map.channels(&plan).unwrap();
        assert_eq!(selected.sources[0], format!("gate.{}", map.high_drive));
        assert_eq!(selected.sources[1], format!("gate.{}", map.low_drive));
        assert!(WindowMap::eka().channels(&plan).is_err());
        Ok(())
    }

    #[test]
    fn v37_verified_p2_replay() -> anyhow::Result<()> {
        let sample = archive(|_| {})?;
        verify(sample.path());
        let dir = sample.path();
        let f = dir.join("manifest.json");
        let mut m: Value = serde_json::from_slice(&fs::read(&f)?)?;
        m["worker"]["channels"][0]["unit"] = json!("A");
        fs::write(&f, serde_json::to_vec(&m)?)?;
        assert!(from_l1(dir, &WindowMap::eka()).is_err());
        m["engine"] = json!("buck-g1/1");
        fs::write(&f, serde_json::to_vec(&m)?)?;
        assert!(from_l1(dir, &WindowMap::eka()).is_err());
        Ok(())
    }

    #[test]
    fn v37_rejects_inconsistent_gate_history_and_truncated_tail() -> anyhow::Result<()> {
        for mode in 0..4 {
            let sample = archive(|frames| match mode {
                0 => frames[5]["events"][0]["left"] = json!(0.),
                1 => frames[5]["events"] = json!([]),
                2 => frames[5]["events"][0]["right"] = json!(0.4),
                _ => {}
            })?;
            if mode == 3 {
                fs::write(sample.path().join("waves/3.json"), b"{")?;
            }
            let mut window = WindowMap::eka();
            window.end_commit = 5;
            assert!(from_l1(sample.path(), &window).is_err());
        }
        Ok(())
    }

    #[test]
    #[ignore = "需指定由通用 L1 工作进程生成的 EKA 归档目录"]
    fn v37_real_run() {
        let dir = std::env::var_os("DDEA_PCB_L1_RECORD").expect("请指定 DDEA_PCB_L1_RECORD");
        verify(Path::new(&dir));
    }
}
