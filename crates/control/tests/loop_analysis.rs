use ddea_control::loop_analysis::analyze;
use serde_json::{Value, json};

fn graph() -> Value {
    serde_json::from_str(include_str!("../../../tests/control/unified/loop.json")).unwrap()
}
fn close(x: &Value, y: f64) {
    assert!((x.as_f64().unwrap() - y).abs() < 1e-9, "{x} ≠ {y}");
}

#[test]
fn uc12_controller_matches_selected_realization_and_no_duplicate_hold() {
    let mut q = graph();
    let x = analyze(&q);
    assert_eq!(x["ok"], true, "{x}");
    let plant = &x["responses"]["plant"]["continuous"]["points"][2];
    close(&plant["gainDb"], -20. * 2_f64.log10());
    close(&plant["phaseDeg"], -90.);
    assert_eq!(x["discrete"]["points"][5]["valid"], false);
    q["timing"] = json!({"hold":{"kind":"equivalent","seconds":1e-5}});
    assert_eq!(analyze(&q)["diagnostics"][0]["code"], "tuning.timing");
    q["timing"] = json!({"computation":{"kind":"equivalent","seconds":2e-6},"pwmUpdate":{"kind":"inL1","seconds":2e-5}});
    let delayed = analyze(&q);
    close(
        &delayed["discrete"]["points"][2]["phaseDeg"],
        x["discrete"]["points"][2]["phaseDeg"].as_f64().unwrap() - 0.002_f64.to_degrees(),
    );
    assert_ne!(delayed["parameterVersion"], x["parameterVersion"]);
    q["method"] = json!({"kind":"tustin","prewarpRadS":1000.});
    assert_eq!(analyze(&q)["diagnostics"][0]["code"], "tuning.method");
    q["blocks"][2]["params"]["method"] = q["method"].clone();
    let warped = analyze(&q);
    assert_eq!(warped["ok"], true, "{warped}");
    assert_ne!(warped["discrete"], delayed["discrete"]);
    assert_eq!(warped["continuous"], delayed["continuous"]);
}

#[test]
fn uc13_path_reordering_phase_and_port_rewiring() {
    let mut q = graph();
    let x = analyze(&q);
    assert_eq!(x["pathIds"], json!(["controller", "error", "plant"]));
    q["blocks"].as_array_mut().unwrap().reverse();
    q["edges"].as_array_mut().unwrap().reverse();
    assert_eq!(x, analyze(&q));
    q["phaseS"] = json!(5e-6);
    let y = analyze(&q);
    assert_ne!(x["parameterVersion"], y["parameterVersion"]);
    // 整条同步回路平移不产生额外相对延迟。
    assert_eq!(x["discrete"], y["discrete"]);
    q["blocks"][2]["params"]["weights"]["in2"] = json!(-2);
    assert_eq!(analyze(&q)["diagnostics"][0]["code"], "tuning.port");
    q["edges"][2]["gain"] = json!(-2);
    let z = analyze(&q);
    close(
        &z["continuous"]["points"][2]["gainDb"],
        x["continuous"]["points"][2]["gainDb"].as_f64().unwrap() + 20. * 2_f64.log10(),
    );
    assert_eq!(x["responses"]["plant"], z["responses"]["plant"]);
    assert_ne!(y["parameterVersion"], z["parameterVersion"]);
    q["edges"].as_array_mut().unwrap().remove(0);
    assert_eq!(analyze(&q)["diagnostics"][0]["code"], "tuning.open_loop");
}

#[test]
fn uc13_two_loops_solve_remaining_feedback_instead_of_picking_first() {
    // 外环增益 2，内环增益 3，静态对象 1。分别断开负反馈支路。
    let q = json!({"format":"ddea.control-loop/1","ts":1e-5,"method":{"kind":"zoh"},
    "clockId":"sample","omegaRadS":[1000.],
    "blocks":[
      {"id":"outer","kind":"Sum","params":{"weights":{"in2":-1}}},
      {"id":"g","kind":"Gain","params":{"gain":2}},
      {"id":"inner","kind":"Sum","params":{"weights":{"in2":-1}}},
      {"id":"h","kind":"Gain","params":{"gain":3}},
      {"id":"p","kind":"TransferFn","params":{"num":[1],"den":[1]}}
    ],
    "edges":[
      {"from":"outer","to":"g","fromPort":"out","toPort":"in","gain":1},
      {"from":"g","to":"inner","fromPort":"out","toPort":"in1","gain":1},
      {"from":"inner","to":"h","fromPort":"out","toPort":"in","gain":1},
      {"from":"h","to":"p","fromPort":"out","toPort":"in","gain":1},
      {"from":"p","to":"inner","fromPort":"out","toPort":"in2","gain":-1},
      {"from":"p","to":"outer","fromPort":"out","toPort":"in2","gain":-1}
    ]});
    for (cut, controller, ratio) in [("outer", "g", 6_f64 / 4.), ("inner", "h", 3_f64 / 7.)] {
        let mut r = q.clone();
        r["loopSelection"] =
            json!({"injectionId":cut,"returnId":"p","plantId":"p","controllerId":controller});
        let out = analyze(&r);
        assert_eq!(out["ok"], true, "{out}");
        for domain in ["continuous", "discrete"] {
            let gain = |name: &str| out["responses"][name][domain]["points"][0]["gainDb"].clone();
            close(&gain("plant"), 0.);
            close(&gain("returnRatio"), 20. * ratio.log10());
            close(&gain("closedLoop"), 20. * (ratio / (1. + ratio)).log10());
        }
    }
}

#[test]
fn uc13_no_fallback_on_invalid_selection_or_nonlinear_branch() {
    for code in [
        "tuning.cut",
        "tuning.plant",
        "tuning.ambiguous",
        "tuning.nonlinear",
        "control.clock",
        "control.prewarp",
    ] {
        let mut q = graph();
        match code {
            "tuning.cut" => q["loopSelection"]["returnId"] = json!("controller"),
            "tuning.plant" => q["loopSelection"]["plantId"] = json!("gone"),
            "tuning.ambiguous" => q["blocks"][0]["id"] = json!("plant"),
            "tuning.nonlinear" => q["blocks"][1]["kind"] = json!("Limit"),
            "control.clock" => q["blocks"][1]["params"]["clockId"] = json!("slow"),
            _ => q["method"] = json!({"kind":"tustin","prewarpRadS":1e6}),
        }
        let out = analyze(&q);
        assert_eq!(out["diagnostics"][0]["code"], code, "{out}");
        assert_eq!(out["ok"], false);
        assert_eq!(out["requestId"], "graph-1");
        assert!(
            out["responses"].is_null()
                && out["continuous"].is_null()
                && out["parameterVersion"].is_null()
        );
    }
}
