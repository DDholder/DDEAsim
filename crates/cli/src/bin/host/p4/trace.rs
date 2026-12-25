use anyhow::{Context, Result, ensure};
use ddea_runtime::switching;
use serde_json::{Value, json};

fn number(v: &Value) -> Result<f64> {
    v.as_f64().context("Expected a finite sample or time")
}

// Keep raw.json on the solver clock. Interpolate the observation boundary only
// when bracketed by real samples. UIC does not generally emit a point at t=0.
fn trim(wave: &mut Value, window: &Value) -> Result<Value> {
    let start = number(&window["preRunSeconds"])?;
    ensure!(start > 0., "Missing pre-run for unmapped package states");
    let times = wave["timeS"].as_array().context("Missing time axis")?;
    let n = times.len();
    let k = times.partition_point(|t| t.as_f64().is_some_and(|t| t < start));
    ensure!(k < n, "Pre-run exceeds trace");
    let interpolate = number(&times[k])? > start;
    let fraction = if interpolate {
        ensure!(k > 0, "Pre-run boundary precedes first sample");
        let t = number(&times[k - 1])?;
        (start - t) / (number(&times[k])? - t)
    } else {
        0.
    };
    let sw = wave.get("vswV").map(|_| "vswV");
    for key in ["timeS", "vdsV", "idsA", "vgsV", "iLA", "voutV"]
        .into_iter()
        .chain(sw)
    {
        let col = wave[key]
            .as_array_mut()
            .filter(|c| c.len() == n)
            .with_context(|| format!("Missing or truncated column: {key}"))?;
        if interpolate {
            let left = number(&col[k - 1])?;
            col[k - 1] = if key == "timeS" {
                json!(start)
            } else {
                json!(left + fraction * (number(&col[k])? - left))
            };
        }
        col.drain(..k - usize::from(interpolate));
    }
    let di = (number(&wave["iLA"][0])? - number(&window["startState"]["iL"])?).abs();
    let dv = (number(&wave["voutV"][0])? - number(&window["startState"]["vout"])?).abs();
    ensure!(
        di <= number(&window["tolerances"]["iLA"])?
            && dv <= number(&window["tolerances"]["voutV"])?,
        "Pre-run state outside tolerance: {di} A, {dv} V"
    );
    Ok(json!({"method":"pre-run","preRunVerified":true,"currentErrorA":di,"voltageErrorV":dv}))
}

pub(super) fn analyze(wave: &mut Value, plan: &Value) -> Result<Value> {
    let stop = number(&plan["stopS"])?;
    let end = wave["timeS"]
        .as_array()
        .and_then(|a| a.last())
        .context("Empty waveform")?;
    ensure!(
        (number(end)? - stop).abs() <= stop * 1e-9,
        "Incomplete transient"
    );
    let sw = plan["diff"]["probes"].get("Vsw");
    ensure!(
        sw.is_none_or(|probe| probe == "SW-0") && sw.is_some() == wave.get("vswV").is_some(),
        "Vsw 探针声明与 SW 对地采样不符"
    );
    let mut windows = plan["windows"].clone();
    if let Some(window) = plan.get("replay") {
        wave["initialization"] = trim(wave, window)?;
        let origin = number(&window["originSeconds"])?;
        for t in wave["timeS"].as_array_mut().unwrap() {
            *t = json!(number(t)? + origin);
        }
        for w in windows
            .as_array_mut()
            .context("Missing integration windows")?
        {
            for key in ["startS", "endS"] {
                w[key] = json!(number(&w[key])? + origin);
            }
        }
    }
    wave["openLoop"] = json!(plan.get("replay").is_some());
    wave["timeBase"] = json!(if wave["openLoop"] == true {
        "L1"
    } else {
        "transient"
    });
    wave["units"] = json!({"timeS":"s","vdsV":"V","idsA":"A","vgsV":"V"});
    if wave.get("iLA").is_some() {
        wave["units"]["iLA"] = json!("A");
        wave["units"]["voutV"] = json!("V");
    }
    if sw.is_some() {
        let n = wave["timeS"].as_array().unwrap().len();
        ensure!(
            wave["vswV"]
                .as_array()
                .is_some_and(|values| values.len() == n && values.iter().all(Value::is_number)),
            "Vsw 采样点数或数值无效"
        );
        wave["units"]["vswV"] = json!("V");
    }
    switching::measure(wave, &windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sw_requires_declared_ground_probe_and_aligned_samples() {
        let mut wave = json!({"timeS":[0,1],"vdsV":[4,2],"idsA":[0,3],"vgsV":[0,8],"vswV":[-1,6]});
        let mut plan = json!({"stopS":1,"windows":[]});
        assert!(analyze(&mut wave.clone(), &plan).is_err());
        plan["diff"]["probes"]["Vsw"] = json!("D-S");
        assert!(analyze(&mut wave.clone(), &plan).is_err());
        plan["diff"]["probes"]["Vsw"] = json!("SW-0");
        let metrics = analyze(&mut wave, &plan).unwrap();
        assert_eq!(metrics["vdsPeakV"], 4.0);
        assert_eq!(wave["units"]["vswV"], "V");
        assert_eq!(wave["vswV"], json!([-1, 6]));
        wave.as_object_mut().unwrap().remove("vswV");
        assert!(analyze(&mut wave.clone(), &plan).is_err());
        for invalid in [json!([1]), json!([1, null])] {
            wave["vswV"] = invalid;
            assert!(analyze(&mut wave.clone(), &plan).is_err());
        }
    }

    #[test]
    fn check_storage_at_interpolated_boundary_before_publishing() {
        let raw = json!({"timeS":[0.1,0.5,1.5,2.0],"vdsV":[99,5,3,1],"idsA":[1,1,2,2],
            "vgsV":[0,0,3,3],"iLA":[1,2,4,6],"voutV":[5,6,8,9]});
        let mut plan = json!({"stopS":2.0,"windows":[],"replay":{"preRunSeconds":1.0,"originSeconds":3.0,
            "startState":{"iL":3,"vout":7},"tolerances":{"iLA":0.1,"voutV":0.1}}});
        let mut wave = raw.clone();
        let metrics = analyze(&mut wave, &plan).unwrap();
        assert_eq!(wave["timeS"], json!([4.0, 4.5, 5.0]));
        assert_eq!(metrics["vdsPeakV"], 4.0);
        assert_eq!(wave["initialization"]["preRunVerified"], true);
        assert!(wave["units"].get("vswV").is_none());
        let mut with_sw = raw.clone();
        with_sw["vswV"] = json!([11, -2, 8, 6]);
        let mut sw_plan = plan.clone();
        sw_plan["diff"]["probes"]["Vsw"] = json!("SW-0");
        assert_eq!(analyze(&mut with_sw, &sw_plan).unwrap(), metrics);
        assert_eq!(with_sw["timeS"], wave["timeS"]);
        assert_eq!(with_sw["vswV"], json!([3.0, 8, 6]));
        assert_eq!(with_sw["units"]["vswV"], "V");
        plan["replay"]["startState"]["iL"] = json!(2.5);
        assert!(analyze(&mut raw.clone(), &plan).is_err());
        plan["replay"]["preRunSeconds"] = json!(0.01);
        assert!(analyze(&mut raw.clone(), &plan).is_err());
    }
}
