//! 只依据冻结工程重新编制控制计划，此层不依赖编译器或数值内核。
use anyhow::Result;
use ddea_project::{Diagnostics, control_inspection, control_plan, validate_snapshot};
use serde_json::{Value, json};

mod trace;
pub(crate) use trace::JointTrace;
pub use trace::{Trace, block_size, prepare_worker, worker};

pub const START: &str = "ddea.control-start/1";

/// 仅检查内置控制模板的字段边界。接口和连线仍须按实际组合进行预检。
pub fn validate_builtin_template(document: &Value) -> Result<()> {
    let mut model = document.clone();
    if let Some(fields) = model.as_object_mut() {
        fields.remove("view");
    }
    crate::trust::control::document(&model, true)
}

pub fn start_request(snapshot: &Value, root: &std::path::Path, plan: &Value) -> Value {
    let mut request = json!({"format":START,"projectRoot":root,"snapshot":snapshot,
        "snapshotDigest":snapshot["digest"],"planDigest":plan["digest"]});
    if let Some(digest) = plan.get("electricalDigest") {
        request["electricalDigest"] = digest.clone();
    }
    request
}

fn invalid(pointer: &str, message: &str) -> anyhow::Error {
    Diagnostics::one("control.plan_mismatch", pointer, message).into()
}

pub fn verify_plan(snapshot: &Value, digest: &Value) -> Result<Value> {
    validate_snapshot(snapshot)?;
    let plan = control_plan(snapshot)?;
    if !digest.is_string() || digest != &plan["digest"] {
        return Err(invalid("/planDigest", "控制计划摘要与冻结输入不一致。"));
    }
    Ok(plan)
}

/// 离线检查不读取 projectRoot。资源授权和文件复核须由启动者另行完成。
pub fn verify_start(payload: &Value) -> Result<Value> {
    if payload["format"] != START
        || payload
            .as_object()
            .is_none_or(|m| m.len() != 5 + usize::from(m.contains_key("electricalDigest")))
        || !payload["projectRoot"]
            .as_str()
            .is_some_and(|root| ddea_project::local_root(std::path::Path::new(root)))
    {
        return Err(invalid("/format", "控制启动包的版本、路径或字段无效。"));
    }
    let snapshot = &payload["snapshot"];
    if !control_inspection::is_unified(&snapshot["model"]) {
        return Err(invalid(
            "/snapshot/model/experiment/workload/kind",
            "仅接受显式统一控制实验。",
        ));
    }
    let plan = verify_plan(snapshot, &payload["planDigest"])?;
    if payload["snapshotDigest"] != snapshot["digest"] {
        return Err(invalid("/snapshotDigest", "冻结输入与预检时不一致。"));
    }
    if payload.get("electricalDigest") != plan.get("electricalDigest") {
        return Err(invalid("/electricalDigest", "联合执行的电气绑定已改变。"));
    }
    Ok(plan)
}
