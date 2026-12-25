//! PCB 多物理作业。交互层只传会话运行编号，不接受页面构造的文件名。
use super::*;
use ddea_runtime::pcb::experiment::{self, Experiment, ExperimentRecord};

#[derive(Default)]
pub(super) struct Experiments {
    runs: BTreeMap<String, (PathBuf, String)>,
    cached: Option<(String, Value)>,
}

fn compact(output: &Value) -> Value {
    let mut summary = json!({});
    if let Some(data) = output.as_object() {
        for (name, value) in data {
            match name.as_str(){
                "cells"=>summary["cellCount"]=json!(value.as_array().map_or(0,Vec::len)),
                "mappings"=>summary["mappings"]=Value::Array(value.as_array().into_iter().flatten()
                    .map(|m|json!({"source":m["source"],"inputW":m["inputW"],"projectedW":m["projectedW"]})).collect()),
                "transient" if value.is_object()=>{
                    let mut transient=json!({});
                    for (k,v) in value.as_object().unwrap(){
                        match k.as_str(){
                            "checkpoint"=>{},
                            "frames"=>transient[k]=Value::Array(v.as_array().into_iter().flatten().map(|f|json!({"timeS":f["timeS"]})).collect()),
                            _=>transient[k]=v.clone(),
                        }
                    }
                    summary[name]=transient;
                }
                "capacitanceCells"|"touchstone"|"spice"|"extraction"|"source"|"spectrum"=>{},
                "cases"=>summary[name]=Value::Array(value.as_array().into_iter().flatten().map(|case|{
                    let mut row=json!({});
                    if let Some(items)=case.as_object(){
                        for (key,item) in items {
                            match key.as_str(){
                                "waveform"=>row["sampleCount"]=json!(item.as_array().map_or(0,Vec::len)),
                                "spice"=>{},
                                _=>row[key]=item.clone(),
                            }
                        }
                    }
                    row
                }).collect()),
                _=>summary[name]=value.clone(),
            }
        }
    }
    summary
}
impl Experiments {
    fn register(
        &mut self,
        dir: &Path,
        r: &ExperimentRecord,
        experiment: &Experiment,
    ) -> Result<Value> {
        if self
            .runs
            .get(&r.run_id)
            .is_some_and(|(_, hash)| hash != &r.input_digest)
        {
            return Err(error(
                "pcb.record.conflict",
                "该分析运行 ID 已绑定另一份输入",
            ));
        }
        let data = experiment::read_output(dir, &r.run_id, &r.input_digest)?;
        let output = compact(&data);
        self.runs
            .insert(r.run_id.clone(), (dir.to_owned(), r.input_digest.clone()));
        self.cached = Some((r.run_id.clone(), data));
        Ok(json!({"dir":dir,"runId":r.run_id,"record":r,"experiment":experiment,"output":output}))
    }
    fn part(&mut self, p: &Value) -> Result<Value> {
        let id = p["runId"].as_str().ok_or_else(invalid)?;
        if self.cached.as_ref().is_none_or(|(key, _)| key != id) {
            let (dir, hash) = self
                .runs
                .get(id)
                .ok_or_else(|| error("pcb.record.missing", "请先打开该多物理运行记录"))?;
            let data = experiment::read_output(dir, id, hash)?;
            self.cached = Some((id.to_owned(), data));
        }
        let data = &self.cached.as_ref().ok_or_else(invalid)?.1;
        let key = p["key"].as_str().ok_or_else(invalid)?;
        let frame = if matches!(key, "temperatures" | "waveform") {
            index(p, "frame")?
        } else {
            0
        };
        Ok(experiment::read_part(
            data,
            key,
            frame,
            index(p, "offset")?,
            index(p, "limit")?,
        )?)
    }
}

impl Session {
    pub(super) fn experiment_request(
        &mut self,
        p: &Value,
        chosen: Option<&Path>,
        runs: &Path,
        cancel: &AtomicBool,
        notify: &JobNotify,
    ) -> Result<Value> {
        let action = p["action"].as_str().ok_or_else(invalid)?;
        if action == "experimentPart" {
            return self.experiments.part(p);
        }
        if action == "experimentHistory" {
            let dir = chosen.ok_or_else(|| Box::new(Diagnostic::cancelled()))?;
            let record = experiment::verify(dir)?;
            let doc = Document::open(&dir.join("study.json"))?;
            if doc.board.sha256 != record.board_sha256 {
                return Err(error("pcb.record.changed", "历史版图与实验记录不符"));
            }
            let exp = Experiment::from_file(&dir.join("experiment.json"))?;
            let mut summary = self.experiments.register(dir, &record, &exp)?;
            summary
                .as_object_mut()
                .ok_or_else(invalid)?
                .extend(self.bind(doc).as_object().ok_or_else(invalid)?.clone());
            return Ok(summary);
        }
        let doc = self
            .document
            .as_ref()
            .ok_or_else(|| error("pcb.no_board", "请先打开 EKA 演示或一份 PCB 配置"))?;
        let study: Study = serde_json::from_value(p["study"].clone())
            .map_err(|_| error("pcb.study.schema", "分析配置缺失或无效"))?;
        let frozen = pcb::freeze(study.clone(), &doc.checked_bytes(&study)?)?;
        let exp = match (p.get("preset"), p.get("experiment")) {
            (Some(key), None) => experiment::preset(&frozen, key.as_str().ok_or_else(invalid)?)?,
            (None, Some(value)) => serde_json::from_value::<Experiment>(value.clone())
                .map_err(|_| error("pcb.experiment.invalid", "分析设置字段、单位或类型无效"))?,
            _ => return Err(invalid()),
        };
        if action == "experimentPlan" {
            return Ok(json!({"preview":exp.preview(&frozen,cancel)?,"experiment":exp}));
        }
        let parent = match p.get("copperRunId") {
            None | Some(Value::Null) => None,
            Some(id) => {
                let (dir, hash) = self.lookup(id)?;
                if hash != frozen.digest() {
                    return Err(error(
                        "pcb.record.changed",
                        "所选铜损的端口、激励、材料或网格与当前配置不一致",
                    ));
                }
                let r = self.verified(id)?;
                if !r.converged {
                    return Err(error(
                        "pcb.experiment.invalid",
                        "请先完成三档收敛的直流计算",
                    ));
                }
                Some(dir.clone())
            }
        };
        self.cache = None;
        self.experiments.cached = None;
        if !ddea_project::local_root(runs) || fs::create_dir_all(runs).is_err() {
            return Err(error("pcb.output", "无法创建本地 PCB 运行目录"));
        }
        let dir = runs.join(uuid::Uuid::new_v4().to_string());
        let record = experiment::run(&frozen, &exp, parent.as_deref(), &dir, cancel, |progress| {
            if !matches!(progress.stage, "completed" | "failed" | "cancelled") {
                notify.push(JobEvent::PcbProgress(
                    json!({"action":action,"requestId":p["requestId"],"progress":progress}),
                ));
            }
        })?;
        self.experiments.register(&dir, &record, &exp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thermal_desktop_history_matches_cli_record_and_chunks() {
        let work = tempfile::tempdir().unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let notify = JobNotify::new(tx, None, Arc::new(AtomicBool::new(false)));
        let cancel = AtomicBool::new(false);
        let mut session = Session::default();
        let mut call =
            |p: Value, path: Option<&Path>| session.handle(&p, path, work.path(), &cancel, &notify);
        let demo = call(json!({"action":"demo"}), None).unwrap();
        let plan = call(
            json!({"action":"experimentPlan","preset":"thermal","study":demo["study"]}),
            None,
        )
        .unwrap();
        let result = call(
            json!({"action":"experimentRun","experiment":plan["experiment"],"study":demo["study"]}),
            None,
        )
        .unwrap();
        let dir = Path::new(result["dir"].as_str().unwrap());
        let record = experiment::verify(dir).unwrap();
        assert_eq!(json!(record), result["record"]);
        let id = &result["runId"];
        let page = call(
            json!({"action":"experimentPart","runId":id,"key":"cells","offset":0,"limit":10}),
            None,
        )
        .unwrap();
        assert_eq!(page["total"], result["output"]["cellCount"]);
        assert_eq!(page["items"].as_array().unwrap().len(), 10);
        assert!(result["output"].get("cells").is_none());
        assert!(call(json!({"action":"experimentPart","runId":"other","key":"cells","offset":0,"limit":10}),None).is_err());
        let history = call(json!({"action":"experimentHistory"}), Some(dir)).unwrap();
        assert_eq!(history["output"], result["output"]);
        assert_eq!(
            history["study"]["boardSha256"],
            demo["study"]["boardSha256"]
        );
    }
}
