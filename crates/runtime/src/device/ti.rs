//! 仅适配 TI SLPM286 中已审查的 Final 1.00，不是通用 PSpice 解释器。
//! 原件由使用者本机提供。仅在独立于卡片的固有摘要校验后才进行语法转换。
use super::model::Die;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::fmt::Write;

pub(super) const PART: &str = "CSD18543Q3A";
pub const DIGEST: &str = "fa4ef72177bc7691b956ef047985e6fc0a490ae1e12d41295c787e6e51dba170";

pub(super) fn convert(text: &str, version: &str) -> Result<Die> {
    ensure!(
        version == "1.00" && format!("{:x}", Sha256::digest(text.as_bytes())) == DIGEST,
        "仅支持 TI SLPM286 的 CSD18543Q3A 原厂模型 1.00，文件或版本不匹配"
    );
    let mut netlist = String::new();
    // 原厂主电路只实例化 Cgd、Cds 两张表，Cgs 是主电路中的固定支路。
    // 原模型用 1 fF 对地微分外部漏极电压。改为在注入电流的芯片侧取样
    // dVds/dt，避免高侧共模及跨封装电感的非因果反馈。仅限制查表自变量。
    for name in ["cgd", "cds"] {
        let (_, block) = text
            .split_once(&format!(".subckt\t{name}\t"))
            .context("缺少电容表")?;
        let (block, _) = block.split_once(".ends").context("电容表不完整")?;
        writeln!(
            netlist,
            ".subckt {name} 1 2 3 4\nCdiff 3 7 1e-15\nVdiff 7 4 0"
        )?;
        write!(netlist, "Bcap 1 2 I={{-i(Vdiff)*pwl(min(abs(v(3,4)),60)")?;
        let mut count = 0;
        for row in block.lines().filter(|s| s.starts_with('+')) {
            let mut tokens = row.split_ascii_whitespace().skip(2);
            let voltage: f64 = tokens.next().context("缺少偏压")?.parse()?;
            let value: f64 = tokens.next().context("缺少电容")?.parse()?;
            ensure!(
                voltage == f64::from(count) * 0.5 && (1e-15..1e-7).contains(&value),
                "电容表越界"
            );
            write!(netlist, ",{voltage},{:e}", value * 1e15)?;
            count += 1;
        }
        ensure!(count == 121, "缺少电容表采样点");
        writeln!(netlist, ")}}\n.ends {name}")?;
    }
    // 展开这一个已锁定版本的五个局部常量，保留器件尺寸、体二极管、封装
    // 寄生和温度系数。PSpice BSIM3 对应 ngspice 的 LEVEL=8。ngspice 46
    // 不识别体二极管的 TBV2，适配限定为模型标称 25 ℃，其二阶项为零。
    let body = text
        .split_once(".SUBCKT csd18543q3a")
        .context("缺少主电路")?
        .1;
    let width = 2.834528883_f64 / 1.9;
    writeln!(netlist, ".subckt {PART} 1 2 3")?;
    for line in body.lines().skip(1).map(str::trim) {
        if line.starts_with('*') || line.starts_with(".PARAM") || line.is_empty() {
            continue;
        }
        let mut line = line.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        line = line
            .replace("{pwidth}", &format!("{width:e}"))
            .replace("{perim}", &format!("{:e}", 2.1 * width))
            .replace("{pwidth/5.788667}", &format!("area={:e}", width / 5.788667))
            .replace("{ptrc1}", "5.0e-3")
            .replace("{ptrc2}", "1.2e-5")
            .replace("LEVEL = 7", "LEVEL = 8")
            .replace(" TBV2=-5e-7", "")
            .replace("xcgd 5 10 1 3 cgd", "xcgd 5 10 10 8 cgd")
            .replace("xcds 8 10 1 3 cds", "xcds 8 10 10 8 cds")
            .replace("RTEMP RES", "RTEMP R");
        writeln!(netlist, "{line}")?;
    }
    Ok(Die {
        netlist,
        vto: 2.0,
        kp: 0.0,
        vendor: true,
    })
}

// 短窗的 UIC 跳过工作点求解。内节点应与管脚近似等势，防止将寄生电容
// 从默认零偏置强行充到母线电压；其后仍须预运行并核验 L1 初态。
pub(super) fn bias(net: &mut String, name: &str, d: f64, g: f64, s: f64) -> Result<()> {
    write!(net, ".ic")?;
    for (value, nodes) in [
        (d, &["4", "7", "10"][..]),
        (g, &["5", "11"]),
        (s, &["6", "8", "9", "12", "xcgd.7", "xcds.7"]),
    ] {
        for node in nodes {
            write!(net, " v({name}.{node})={value:e}")?;
        }
    }
    writeln!(net)?;
    Ok(())
}

#[test]
fn reject_unauthenticated_source() {
    let dir = tempfile::tempdir().unwrap();
    let mut card: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../tests/platform/p4/csd18543q3a.json"
    ))
    .unwrap();
    assert!(super::prepare(&card, dir.path(), None).is_err());
    let tampered = ".subckt CSD18543Q3A 1 2 3\n.control\n";
    std::fs::write(dir.path().join("CSD18543Q3A.LIB"), tampered).unwrap();
    card["model"]["sha256"] = serde_json::json!(format!("{:x}", Sha256::digest(tampered)));
    let err = super::prepare(&card, dir.path(), None).unwrap_err();
    assert!(format!("{err:#}").contains("SLPM286"));
}
