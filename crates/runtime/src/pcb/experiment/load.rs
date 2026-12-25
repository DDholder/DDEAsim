//! T06 用非验收行辨识分段的静态比例调节与整机损耗。固定留出编号，不在预测后改动。
use super::report::metric;
use super::*;
use std::fmt::Write;

const CSV: &str = include_str!("../../../../../tests/pcb/Buck负载实测.csv");
const HELD: [usize; 3] = [12, 21, 23];
const KP: f64 = 0.010;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoadStudy {
    pub schema_version: u32,
    pub csv_digest: String,
}
impl LoadStudy {
    pub fn eka() -> Self {
        Self {
            schema_version: 1,
            csv_digest: digest(CSV.as_bytes()),
        }
    }
    pub(super) fn validate(&self, board: &Board) -> Result<()> {
        buck::validate_board(board)?;
        if self.schema_version != 1 || self.csv_digest != digest(CSV.as_bytes()) {
            return Err(problem("load", "整机负载表摘要或版本不匹配"));
        }
        Ok(())
    }
}
#[derive(Clone)]
struct Row {
    row: usize,
    vin: f64,
    amps: f64,
    vout: f64,
    current: f64,
}
impl Row {
    fn held(&self) -> bool {
        HELD.contains(&self.row)
    }
    fn light(&self) -> bool {
        self.current < 0.9
    }
    fn loss(&self) -> f64 {
        self.vin * self.amps - self.current * self.vout
    }
}
fn table() -> Result<Vec<Row>> {
    let bad = || problem("load", "冻结负载表行号、功率或列值异常");
    let mut rows = vec![];
    for (i, line) in CSV.lines().skip(1).enumerate() {
        let fields = line
            .split(',')
            .map(|v| v.trim_matches('"').parse::<f64>().map_err(|_| bad()))
            .collect::<Result<Vec<_>>>()?;
        if fields.len() != 10
            || fields[0] != (i + 3) as f64
            || fields.iter().any(|v| !v.is_finite() || *v < 0.)
        {
            return Err(bad());
        }
        let row = Row {
            row: i + 3,
            vin: fields[1],
            amps: fields[2],
            vout: fields[3],
            current: fields[4],
        };
        if (row.loss() - fields[9]).abs() > 1e-6 || row.vin <= 0. || row.vout <= 0. {
            return Err(bad());
        }
        rows.push(row);
    }
    if rows.len() != 21 {
        return Err(bad());
    }
    Ok(rows)
}
#[derive(Serialize, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
struct Coefficients {
    duty: f64,
    droop_ohm: f64,
    loss_w: [f64; 3],
}
// v = Vin (D0 + Kp (12 - v)) - Rd I。均流时两个相同电阻的铜损项为每相电阻的一半。
// 独立拟合功率边界，保留辅助、线性、平方项。Rd 含闭环与测量效应，不能用来估算铜损。
fn fit(rows: &[Row], light: bool) -> Result<Coefficients> {
    let mut v = [[0.; 3]; 2];
    let mut p = [[0.; 4]; 3];
    for r in rows.iter().filter(|r| !r.held() && r.light() == light) {
        let i = r.current;
        let x = [r.vin, -i];
        let y = r.vout * (1. + r.vin * KP) - r.vin * KP * 12.;
        let w = [1., i, i * i];
        for a in 0..2 {
            for b in 0..2 {
                v[a][b] += x[a] * x[b];
            }
            v[a][2] += x[a] * y;
        }
        for a in 0..3 {
            for b in 0..3 {
                p[a][b] += w[a] * w[b];
            }
            p[a][3] += w[a] * r.loss();
        }
    }
    fn solve<const N: usize, const M: usize>(mut a: [[f64; M]; N]) -> Result<[f64; N]> {
        for k in 0..N {
            let d = a[k][k];
            if d <= 1e-12 {
                return Err(problem("fit", "辨识工况数量不足或退化"));
            }
            for val in &mut a[k] {
                *val /= d;
            }
            let pivot = a[k];
            for (i, row) in a.iter_mut().enumerate() {
                if i == k {
                    continue;
                }
                let mult = row[k];
                for (cell, factor) in row.iter_mut().zip(pivot) {
                    *cell -= mult * factor;
                }
            }
        }
        Ok(std::array::from_fn(|i| a[i][N]))
    }
    let [duty, droop_ohm] = solve(v)?;
    Ok(Coefficients {
        duty,
        droop_ohm,
        loss_w: solve(p)?,
    })
}
pub(super) fn run(board: &Board, s: &LoadStudy) -> Result<Outcome> {
    s.validate(board)?;
    let table = table()?;
    let light = fit(&table, true)?;
    let main = fit(&table, false)?;
    let mut details = String::from(
        "工作表行号,分组,输入_V,负载_A,输出实测_V,输出预测_V,输入实测_A,输入预测_A,预测输入功率_W,实测效率_百分比,预测效率_百分比,输出偏差_百分比,效率偏差_百分点\n",
    );
    let mut rows = vec![];
    let mut max_v = 0_f64;
    let mut max_eta = 0_f64;
    let mut no_load = 0.;
    for r in table {
        let model = if r.light() { &light } else { &main };
        let i = r.current;
        let v = (r.vin * (model.duty + 12. * KP) - model.droop_ohm * i) / (1. + KP * r.vin);
        let [base, linear, square] = model.loss_w;
        let loss = base + i * linear + 2. * (i / 2.).powi(2) * (2. * square);
        if v <= 0. || loss < 0. || !(0.0..=1.0).contains(&(model.duty + KP * (12. - v))) {
            return Err(problem("load", "工作点超出静态模型适用范围"));
        }
        let pin = v * i + loss;
        let amps = pin / r.vin;
        let measured = (i > 0.).then(|| 100. * i * r.vout / (r.vin * r.amps));
        let eta = (i > 0.).then_some(100. * i * v / pin);
        let dv = 100. * (v / r.vout - 1.);
        let de = eta.zip(measured).map(|(a, b)| a - b);
        if r.held() {
            max_v = max_v.max(dv.abs());
            max_eta = max_eta.max(de.unwrap_or_default().abs());
        }
        if i == 0. {
            no_load = pin;
        }
        let cell = |value: Option<f64>| value.map(|v| v.to_string()).unwrap_or_default();
        writeln!(
            details,
            "{},{},{},{i},{},{v},{},{amps},{pin},{},{},{dv},{}",
            r.row,
            if r.held() { "留出" } else { "辨识" },
            r.vin,
            r.vout,
            r.amps,
            cell(measured),
            cell(eta),
            cell(de)
        )
        .unwrap();
        rows.push(json!({"row":r.row,"heldOut":r.held(),"vinV":r.vin,"currentA":i,"measuredV":r.vout,"predictedV":v,"measuredInputA":r.amps,"predictedInputA":amps,"measuredEfficiencyPct":measured,"predictedEfficiencyPct":eta,"voltageErrorPct":dv,"efficiencyErrorPp":de,"inputW":pin,"measuredInputW":r.vin*r.amps,"lossW":loss}));
    }
    let metrics = vec![
        metric("maxVoltageErrorPct", "留出点最大电压相对误差", "%", max_v),
        metric(
            "maxEfficiencyErrorPp",
            "留出点最大效率偏差",
            "百分点",
            max_eta,
        ),
        metric("noLoadW", "空载预测输入功率", "W", no_load),
    ];
    Ok(Outcome{converged:max_v<=2.&&max_eta<=2.,diagnostics:vec![problem("load","18 点辨识的分段静态等效模型，假定双相均流。仅第 12、21、23 行留出，实板修订、控制参数与辅助供电尚未对齐，不能据此签收硬件精度或铜损").warning()],metrics,output:json!({"light":light,"main":main,"breakpointA":0.9,"gain":KP,"heldOut":HELD,"rows":rows}),files:BTreeMap::from([("load.csv".into(),details)])})
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn held_out_measurements_do_not_affect_fit() {
        let mut rows = table().unwrap();
        let old = fit(&rows, false).unwrap();
        for r in rows.iter_mut().filter(|r| r.held()) {
            r.vout = 0.;
            r.amps = 1000.;
        }
        assert_eq!(old, fit(&rows, false).unwrap());
        let b = crate::pcb::load(&crate::pcb::demo::case_path("t04-gnd-a").unwrap()).unwrap();
        let result = run(b.board(), &LoadStudy::eka()).unwrap();
        assert!(result.converged);
        assert!(result.output["rows"][0]["predictedEfficiencyPct"].is_null());
        assert_eq!(result.output["rows"][18]["currentA"], 8.);
        assert_eq!(result.output["rows"][18]["heldOut"], true);
    }
}
