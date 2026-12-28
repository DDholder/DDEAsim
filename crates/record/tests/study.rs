use anyhow::Result;
use ddea_record::study::{Writer, read, validate};
use serde_json::{Value, json};
use std::fs;

fn case() -> Value {
    json!({"format":"ddea.study/1","caseId":"时序检查","kind":"llc","config":{},"seed":0})
}
fn row(i: u64) -> Value {
    json!({"s":i+1,"load_tick":100*i,"cycle_end_tick":100*(i+1),"period_ticks":100,
        "edges":[{},{},{},{}],"measurement":{"gain":1.}})
}

#[test]
fn uc25_bounds_and_prefix() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut input = case();
    input["source"] = "外部执行入口".into();
    assert!(validate(&input).is_err());
    let mut writer = Writer::create(dir.path(), &case(), "a")?;
    writer.push(&row(0))?;
    assert!(writer.push(&row(2)).is_err());
    let m = writer.finish(dir.path(), &Ok(json!({})), true)?;
    assert_eq!(m["status"], "cancelled");
    assert_eq!(m["S"], 1);
    assert_eq!(m["D"], 1);
    assert!(!m["recordComplete"].as_bool().unwrap());
    assert!(read(dir.path(), &mut |_| Ok(())).is_err());
    Ok(())
}

#[test]
fn uc25_reopen_rejects_modified_snapshot_frames_and_summary() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut writer = Writer::create(dir.path(), &case(), "a")?;
    for i in 0..65 {
        writer.push(&row(i))?;
    }
    assert!(writer.push(&row(65)).is_err());
    let mut m = writer.finish(dir.path(), &Ok(json!({"gain":1.})), false)?;
    let mut seen = 0;
    assert_eq!(
        read(dir.path(), &mut |frame| {
            assert_eq!(frame, &row(seen));
            seen += 1;
            Ok(())
        })?,
        m
    );
    assert_eq!(seen, 65);
    for name in ["snapshot.json", "frames.jsonl"] {
        let path = dir.path().join(name);
        let bytes = fs::read(&path)?;
        fs::write(&path, &bytes[..bytes.len() - 1])?;
        assert!(read(dir.path(), &mut |_| Ok(())).is_err());
        fs::write(&path, bytes)?;
    }
    m["summary"]["gain"] = 2.into();
    fs::write(dir.path().join("manifest.json"), serde_json::to_vec(&m)?)?;
    assert!(read(dir.path(), &mut |_| Ok(())).is_err());
    Ok(())
}

#[test]
fn uc26_clock_gap_is_terminal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut input = case();
    input["kind"] = "pfc".into();
    let mut writer = Writer::create(dir.path(), &input, "b")?;
    let pfc = |tick: u64| {
        json!({"sample":{"tick":tick},"control":{"current_tick":tick},
        "gates":{"segments":[{}]},"end":{}})
    };
    writer.push(&pfc(24000))?;
    let result = writer.push(&pfc(24002)).map(|_| json!({}));
    assert!(result.is_err());
    let m = writer.finish(dir.path(), &result, false)?;
    assert_eq!(m["status"], "failed");
    assert_eq!(m["D"], 1);
    assert!(!m["recordComplete"].as_bool().unwrap());
    Ok(())
}
