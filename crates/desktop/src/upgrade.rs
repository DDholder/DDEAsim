//! 组合工程升级只生成新的闭合目录。预览无写入，提交从磁盘重建预览并核对摘要。
use super::project_ops::{ProjectOps, requires_native_trust, template_digest};
use anyhow::{Context, Result, ensure};
use ddea_project::{BuckPlant, BuckTiming, parse_json, read_project, sha256};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

struct CopyPlan {
    parent: PathBuf,
    entry: String,
    source: BTreeMap<String, String>,
    files: BTreeMap<String, Vec<u8>>,
    changes: Vec<String>,
}

fn leaf(path: &Path) -> Result<String> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("文件名无效。")?;
    ensure!(
        path == Path::new(name) && !name.contains([':', '/', '\\']),
        "只支持与工程同目录的直接文件依赖。"
    );
    Ok(name.to_owned())
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path).context("工程依赖已移动或缺失。")?;
    ensure!(meta.is_file() && !meta.is_symlink(), "不复制目录或链接。");
    const MAX: u64 = 16 * 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX,
        "单份工程文件超过 16 MiB 的副本预算。"
    );
    Ok(bytes)
}

fn migrate(root: &mut Value, ctrl: &mut Value, source: &Path) -> Result<Vec<String>> {
    let original = &ctrl["components"][0];
    ensure!(
        original["type"] == "PI"
            && [
                "realization",
                "method",
                "kd",
                "filterRadS",
                "initialFilter",
                "clockId"
            ]
            .into_iter()
            .all(|k| original.get(k).is_none()),
        "仅支持旧版单 PI。PID、离散实现或显式时序含义不明，不能自动升级。"
    );
    let snapshot =
        ddea_project::prepare_project(source).context("原工程无法冻结，请核对参数和依赖。")?;
    let old = ddea_project::compile_coupled_buck(&snapshot)
        .context("仅支持可验证的旧版单 PI Buck 及其原始双向接线。")?;
    ensure!(
        old.fixed_duty.is_none()
            && old.duty_source.is_none()
            && [
                "feedback",
                "drives",
                "controls",
                "coupling",
                "samplePeriod",
                "maxStep"
            ]
            .iter()
            .all(|k| root["experiment"].get(k).is_none()),
        "原实验含额外驱动、测点或独立时序，不能推断唯一的闭环行为。"
    );
    let timing = BuckTiming::from_model(root)?;
    let output = BuckPlant::from_model(root)?.output;
    let period = timing.period() as f64 / 10_000_000.;
    let clock = ctrl["clocks"][0]["clockId"]
        .as_str()
        .context("缺少控制时钟。")?
        .to_owned();
    let nominal = ctrl["clocks"][0]["period"]
        .as_f64()
        .context("模板缺少标称周期。")?;
    let id = original["id"]
        .as_str()
        .context("PI 没有稳定标识。")?
        .to_owned();
    let target = original["target"]
        .as_f64()
        .context("原控制器没有明确的参考值。")?;
    let mut pi = original.clone();
    pi.as_object_mut()
        .context("PI 必须是对象。")?
        .remove("target");
    pi["clockId"] = json!(clock);
    pi["ports"] = json!([{"portId":"in","unit":"V"}]);
    ctrl["components"] = json!([
        {"id":"reference","type":"Constant","clockId":clock,"unit":"V","value":target},
        {"id":"error","type":"Sum","clockId":clock,"unit":"V","weights":{"in1":1,"in2":-1}},
        pi
    ]);
    ensure!(
        ctrl.get("probes")
            .is_none_or(|v| v.as_array().is_some_and(|a| a.is_empty()
                || (a.len() == 1
                    && a[0]["probeId"] == "p_duty"
                    && a[0]["side"] == "right"
                    && a[0]["unit"] == "1"
                    && a[0]["policy"] == "commit"))),
        "旧版探针无法唯一映射至统一通道。"
    );
    let probe = ctrl["probes"][0].is_object();
    ctrl["probes"] = json!([]);
    ctrl["controlLinks"] = json!([
        {"from":{"componentId":"reference","portId":"out"},"to":{"componentId":"error","portId":"in1"}},
        {"from":{"portId":"vout"},"to":{"componentId":"error","portId":"in2"}},
        {"from":{"componentId":"error","portId":"out"},"to":{"componentId":id,"portId":"in"}},
        {"from":{"componentId":id,"portId":"out"},"to":{"portId":"duty"}}
    ]);
    ctrl["clocks"][0]["period"] = period.into();
    root["clocks"][0]["period"] = period.into();
    let exp = &mut root["experiment"];
    exp["workload"] = json!({"kind":"circuit-l1","mode":"unified"});
    exp["samplePeriod"] = period.into();
    exp["maxStep"] = BuckTiming::TICK_SECONDS.into();
    // 旧 Controller::channel 固定初始占空比为 1/2，独立于 PI 偏置。
    exp["coupling"] = json!({"version":1,
        "measurements":[{"portId":"vout","kind":"voltage","p":output,"n":"0"}],
        "drivers":[{"id":"duty","dutyPort":"duty","frequency":exp["switchFrequency"],"mode":"synchronous","initialDuty":0.5}]
    });
    Ok(vec![
        "执行器由专用 Buck G1 切到统一控制图与通用 L1 电路求解器。原实验、依赖和旧记录保留，不切换默认入口。".into(),
        format!("原模板标称周期 {nominal} s。旧 PI 按载波实际运行，保留 {period} s 为控制和记录周期，最大积分步长 100 ns。"),
        format!("保留 vout → {id} → duty 接线。显式测量 {output} 对 0 的电压，新增参考常量 {target} V 和误差求和块。"),
        format!("保留实例覆盖及先积分 PI，Kp={}，Ki={}，偏置={}，初始积分为 0，占空比限幅 0.05 至 0.95。",old.kp,old.ki,old.bias),
        "同步 PWM 初始占空比为 0.5，新命令下周期装载。不增加 ADC 量化或 ISR 延迟。".into(),
        if probe { "旧控制模板的 p_duty 探针改用统一记录中的 duty 输出通道。".into() } else { "占空比记录到统一的 duty 输出通道。".into() },
        "保留停止时间、负载变化、元件初态及模型卡。控制任务在终点前触发，终点仅记录状态。通道、事件及求解器数值可能变化，旧记录仍用旧版重放。".into(),
    ])
}

fn prepare(ops: &ProjectOps, request: &Value) -> Result<CopyPlan> {
    let root = ops.root_path.as_deref().context("请先打开组合工程。")?;
    ensure!(
        request["sourcePath"].as_str().map(Path::new) == Some(root),
        "副本操作不属于当前根工程。"
    );
    let entry = ops.entry_path.as_deref().context("缺少原始入口。")?;
    let parent = root.parent().context("原工程没有目录。")?;
    ensure!(entry.parent() == Some(parent), "入口和实验根须在同一目录。");
    let entry_name = leaf(Path::new(entry.file_name().context("入口文件名无效。")?))?;
    let root_name = leaf(Path::new(root.file_name().context("根文件名无效。")?))?;
    let raw = read(root)?;
    let mut doc = parse_json(&raw)?;
    ensure!(
        Some(&doc) == ops.saved_root_document.as_ref(),
        "原工程已更改，请重新打开。"
    );
    let legacy = doc["experiment"]["workload"]["kind"] == "buck-g1"
        && doc["experiment"]["workload"]["mode"] == "pi";
    let unified = doc["experiment"]["workload"]["kind"] == "circuit-l1"
        && doc["experiment"]["workload"]["mode"] == "unified";
    ensure!(legacy || unified, "仅支持单 PI Buck 升级或统一实验另存。");
    let mut files = BTreeMap::new();
    if entry != root {
        let bytes = read(entry)?;
        let alias = parse_json(&bytes)?;
        ensure!(
            ops.redirected_from_entry
                && ops.entry_digest == Some(template_digest(&alias))
                && alias["experimentRoot"]["relativePath"] == root_name
                && !requires_native_trust(&alias, None),
            "入口已变化或不是指向当前根的别名。"
        );
        files.insert(entry_name.clone(), bytes);
    }
    ensure!(
        doc["instances"].as_array().is_some_and(|v| v.len() == 1)
            && doc["resources"].as_array().is_some_and(|v| v.len() == 1),
        "副本操作要求一个直接控制实例和一张明确的模型卡。"
    );
    let child = leaf(Path::new(
        doc["instances"][0]["relativePath"]
            .as_str()
            .context("控制模板路径缺失。")?,
    ))?;
    let model = leaf(Path::new(
        doc["resources"][0]["relativePath"]
            .as_str()
            .context("模型卡路径缺失。")?,
    ))?;
    let child_raw = read(&parent.join(&child))?;
    let mut ctrl = parse_json(&child_raw)?;
    ensure!(
        ctrl["kind"] == "control"
            && !requires_native_trust(&doc, None)
            && !requires_native_trust(&ctrl, None)
            && ["instances", "resources"].iter().all(|k| ctrl
                .get(k)
                .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))),
        "不复制原生模块或含额外依赖的控制模板。"
    );
    let resolved = ddea_project::resolve_project_tree(&read_project(entry)?)?;
    ensure!(
        resolved.known_digests == ops.known_digests && resolved.root_path == root,
        "入口或依赖已变化，请重新打开后再预览。"
    );
    files.insert(root_name.clone(), raw);
    files.insert(child.clone(), child_raw);
    files.insert(model.clone(), read(&parent.join(&model))?);
    ensure!(
        files.len() == 3 + usize::from(entry != root),
        "工程文件名冲突。"
    );
    let source = files.iter().map(|(k, v)| (k.clone(), sha256(v))).collect();
    let changes = if legacy {
        ensure!(
            request.get("document").is_none(),
            "旧工程只能从磁盘原件升级，请先处理未保存修改。"
        );
        let changes = migrate(&mut doc, &mut ctrl, root)?;
        files.insert(child, serde_json::to_vec_pretty(&ctrl)?);
        changes
    } else {
        if let Some(next) = request.get("document") {
            ensure!(
                next["projectId"] == doc["projectId"]
                    && next["kind"] == "circuit"
                    && next["experiment"]["workload"] == doc["experiment"]["workload"]
                    && next["resources"] == doc["resources"]
                    && next["instances"].as_array().is_some_and(|a| a.len() == 1)
                    && next["instances"][0]["relativePath"] == child
                    && !requires_native_trust(next, None),
                "当前修订改变了工程身份或依赖，不能按原组合另存。"
            );
            doc = next.clone();
        }
        vec!["另存当前统一实验及实例覆盖值，复制原入口、控制模板与模型卡。前一份工程和已有运行记录均保留。".into()]
    };
    files.insert(root_name, serde_json::to_vec_pretty(&doc)?);
    Ok(CopyPlan {
        parent: parent.to_owned(),
        entry: entry_name,
        files,
        source,
        changes,
    })
}

pub(super) fn request(ops: &ProjectOps, msg: &Value, busy: bool) -> Result<Value> {
    ensure!(!busy, "请先完成或取消当前任务。");
    let plan = prepare(ops, msg)?;
    let target: BTreeMap<_, _> = plan
        .files
        .iter()
        .map(|(k, v)| (k.clone(), sha256(v)))
        .collect();
    let token = sha256(&serde_json::to_vec(&json!([
        plan.entry,
        plan.source,
        target
    ]))?);
    let mut reply = json!({"token":token,"entryPath":ops.entry_path,"rootPath":ops.root_path,
        "changes":plan.changes,"files":target.keys().collect::<Vec<_>>()});
    if let Some(commit) = msg.get("commit") {
        ensure!(
            commit == &token,
            "工程、依赖或待保存修订与预览不一致，请重新预览。"
        );
        let temp = tempfile::Builder::new()
            .prefix("DDEA-unified-")
            .tempdir_in(&plan.parent)?;
        for (name, bytes) in &plan.files {
            let mut file = File::create_new(temp.path().join(name))?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        let project = read_project(temp.path().join(&plan.entry))?;
        ddea_app::compile_circuit(&project)
            .map_err(|e| anyhow::anyhow!("副本预检失败。{}", e.message))?;
        for (name, digest) in plan.source {
            ensure!(
                sha256(&read(&plan.parent.join(name))?) == digest,
                "复制过程中原件发生变化，已中止。"
            );
        }
        reply["path"] = json!(temp.keep().join(&plan.entry));
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    const FILES: [&str; 5] = [
        "buck_circuit_entry.ddec",
        "buck_control_entry.ddea",
        "buck_coupled.ddec",
        "buck_pi.ddea",
        "buck-model.json",
    ];

    fn fixture() -> Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/app/fixtures/a3/v06_buck_coupled");
        for name in FILES {
            fs::copy(src.join(name), dir.path().join(name))?;
        }
        Ok(dir)
    }

    #[test]
    fn closed_copy_for_both_entries_and_edited_revision() -> Result<()> {
        for name in &FILES[..2] {
            let tmp = fixture()?;
            let original = FILES.map(|file| read(&tmp.path().join(file)).unwrap());
            let mut ops = ProjectOps::default();
            ops.open_history_for_test(&tmp.path().join(name));
            let mut msg = json!({"sourcePath":ops.root_path});
            let preview = request(&ops, &msg, false)?;
            assert_eq!(fs::read_dir(tmp.path())?.count(), FILES.len());
            assert!(preview["changes"].as_array().unwrap().len() >= 5);
            msg["commit"] = preview["token"].clone();
            let copy = request(&ops, &msg, false)?;
            let entry = Path::new(copy["path"].as_str().unwrap());
            assert_eq!(entry.file_name().unwrap(), *name);
            ops.open_history_for_test(entry);
            let mut doc = ops.root_document.clone().unwrap();
            assert_eq!(doc["experiment"]["workload"]["mode"], "unified");
            doc["instances"][0]["overrides"]["kp"] = json!(0.012);
            let mut second = json!({"sourcePath":ops.root_path,"document":doc});
            second["commit"] = request(&ops, &second, false)?["token"].clone();
            let revision = request(&ops, &second, false)?;
            assert_ne!(copy["path"], revision["path"]);
            ops.open_history_for_test(Path::new(revision["path"].as_str().unwrap()));
            assert_eq!(
                ops.root_document.unwrap()["instances"][0]["overrides"]["kp"],
                0.012
            );
            assert_eq!(
                original,
                FILES.map(|file| read(&tmp.path().join(file)).unwrap())
            );
        }
        Ok(())
    }

    #[test]
    fn actual_period_and_stale_model_and_pid() -> Result<()> {
        let tmp = fixture()?;
        let mut ops = ProjectOps::default();
        let root = tmp.path().join(FILES[2]);
        let mut doc = parse_json(&read(&root)?)?;
        doc["experiment"]["switchFrequency"] = json!(50_000);
        fs::write(&root, serde_json::to_vec(&doc)?)?;
        ops.open_history_for_test(&root);
        let mut msg = json!({"sourcePath":ops.root_path});
        assert!(request(&ops, &msg, true).is_err());
        let preview = request(&ops, &msg, false)?;
        assert!(preview["changes"].to_string().contains("0.00002"));
        msg["commit"] = preview["token"].clone();
        let model = tmp.path().join(FILES[4]);
        let original = read(&model)?;
        fs::write(&model, [original.as_slice(), b" "].concat())?;
        assert!(request(&ops, &msg, false).is_err());
        fs::write(&model, original)?;
        let ctrl = tmp.path().join(FILES[3]);
        let mut doc = parse_json(&read(&ctrl)?)?;
        doc["components"][0]["type"] = json!("PID");
        fs::write(&ctrl, serde_json::to_vec(&doc)?)?;
        ops.open_history_for_test(&root);
        assert!(
            request(&ops, &msg, false)
                .unwrap_err()
                .to_string()
                .contains("PID")
        );
        assert_eq!(fs::read_dir(tmp.path())?.count(), FILES.len());
        Ok(())
    }
}
