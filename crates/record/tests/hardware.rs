//! 硬件模式的端口、时基及互补寄存器必须在工作进程启动前验证。
use anyhow::Result;
use ddea_project::{Project, circuit_plan, prepare_input, read_project};
use ddea_record::{authorize_builtin, circuit_worker};
use serde_json::{Value, json};
use std::path::PathBuf;

fn open(name: &str) -> Result<Project> {
    read_project(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/control/unified/joint")
            .join(name),
    )
}

#[test]
fn uc20_irregular_replay_freezes_interrupts_and_rejects_bad_times() -> Result<()> {
    let mut p = open("controller.ddea")?;
    p.document["experiment"] = json!({"workload":{"kind":"control-unified"},"inputs":{"reference":{"initial":12},"measurement":{"initial":12}},
      "samplePeriod":1e-5,"endTime":5e-5});
    let verify = |p: &Project| -> Result<Value> {
        let (_, snapshot) = prepare_input(p)?;
        authorize_builtin(&snapshot)?;
        ddea_project::control_plan(&snapshot)
    };
    let normal = verify(&p)?;
    p.document["experiment"]["interruptTicks"] = json!([300000, 25300000, 40300000]);
    let irq = verify(&p)?;
    assert_ne!(irq["digest"], normal["digest"]);
    assert_eq!(irq["interruptTicks"][1], 25300000);
    for invalid in [
        json!([]),
        json!([0, 0]),
        json!([30, 29]),
        json!([1.2]),
        json!([50000000]),
        json!("0"),
    ] {
        p.document["experiment"]["interruptTicks"] = invalid;
        assert!(verify(&p).is_err());
    }
    Ok(())
}
fn lower(p: &Project) -> Result<Value> {
    let (_, s) = prepare_input(p)?;
    authorize_builtin(&s)?;
    let plan = circuit_plan(&s)?;
    assert_eq!(circuit_worker(&s)?["planDigest"], plan["planDigest"]);
    Ok(plan)
}
#[test]
fn uc20_same_controller_with_physical_sample_clock() -> Result<()> {
    let mut p = open("m3.ddec")?;
    let reference = lower(&open("m2.ddec")?)?;
    let timer = lower(&p)?;
    assert_eq!(
        timer["controlPlan"]["digest"],
        reference["controlPlan"]["digest"]
    );
    assert_ne!(timer["planDigest"], reference["planDigest"]);
    let d = &mut p.document["experiment"]["coupling"]["drivers"][0];
    d["adc"]["side"] = json!("right");
    d["isr"]["busy"] = json!("coalesce");
    d["periodWrites"] = json!([{"tick":12,"periodTicks":111,"compareTicks":29}]);
    d["protection"] = json!({"kind":"current","component":"L1","sign":1,"direction":"rising","threshold":2,"release":1,"latched":true});
    let modified = lower(&p)?;
    assert_ne!(modified["planDigest"], timer["planDigest"]);
    assert_eq!(
        modified["controlPlan"]["digest"],
        timer["controlPlan"]["digest"]
    );
    Ok(())
}
#[test]
fn uc22_reject_invalid_hardware_before_execution() -> Result<()> {
    for n in 0..22 {
        let mut p = open("m3.ddec")?;
        let d = &mut p.document["experiment"]["coupling"]["drivers"][0];
        match n {
            0 => d["tickSeconds"] = json!(0),
            1 => d["tickSeconds"] = json!(3e-7),
            2 => d["tickSeconds"] = json!(1e-12),
            3 => d["adc"]["portId"] = json!("reference"),
            4 => d["adc"]["bits"] = json!(33),
            5 => d["adc"]["upper"] = json!(-1),
            6 => d["adc"]["side"] = json!("middle"),
            7 => d["adc"]["windowTicks"] = json!(0.1),
            8 => d["isr"]["busy"] = json!("restart"),
            9 => d["initialDuty"] = json!(0.999),
            10 => d["lowDrive"] = json!("duty"),
            11 => d["lowDrive"] = json!("absent"),
            12 => d["loadPoint"] = json!("peak"),
            13 => {
                d["alignment"] = json!("center");
                d["periodWrites"] = json!([{"tick":1,"periodTicks":97,"compareTicks":22}]);
            }
            14 => d["periodWrites"] = json!([{"tick":1,"periodTicks":99,"compareTicks":99}]),
            15 => {
                d["periodWrites"] = json!([{"tick":2,"periodTicks":99,"compareTicks":50},{"tick":2,"periodTicks":88,"compareTicks":51}])
            }
            16 => {
                d["protection"] = json!({"kind":"current","component":"C1","sign":1,"direction":"rising","threshold":2,"release":1,"latched":false})
            }
            17 => {
                d["protection"] = json!({"kind":"voltage","p":"out","n":"0","direction":"falling","threshold":2,"release":1,"latched":false})
            }
            18 => {
                d["protection"] = json!({"kind":"voltage","p":"out","n":"out","direction":"rising","threshold":2,"release":1,"latched":false})
            }
            19 => d["adc"]["module"] = json!("invalid"),
            20 => d["isr"]["writeDelayTicks"] = json!(-1),
            _ => d["mode"] = json!("ideal"),
        }
        assert!(lower(&p).is_err(), "错误绑定 {n} 未被拒绝");
    }
    Ok(())
}
