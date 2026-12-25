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
    for key in ["timeS", "vdsV", "idsA", "vgsV", "iLA", "voutV"] {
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
    switching::measure(wave, &windows)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        plan["replay"]["startState"]["iL"] = json!(2.5);
        assert!(analyze(&mut raw.clone(), &plan).is_err());
        plan["replay"]["preRunSeconds"] = json!(0.01);
        assert!(analyze(&mut raw.clone(), &plan).is_err());
    }
}
