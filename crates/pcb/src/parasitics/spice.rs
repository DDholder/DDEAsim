use super::*;
use std::fmt::Write;

impl Network {
    /// 显式端序 p0 n0 p1 n1 ... ref。端口电流流入 p。集中电容接于流入端，
    /// 与扫频一致。SPICE 计算传输矩阵时须把所有 n 端与 ref 相连。
    pub fn to_spice(&self) -> Result<String> {
        self.spice_with_initial(None)
    }

    pub(super) fn spice_with_initial(&self, initial: Option<(&[f64], &[f64])>) -> Result<String> {
        self.validate()?;
        if initial.is_some_and(|(u, i)| {
            u.len() != self.port_names.len()
                || i.len() != self.port_names.len()
                || u.iter().chain(i.iter()).any(|q| !q.is_finite())
        }) {
            return Err(problem("initial", "初始端口电压或电流缺失"));
        }
        let mut netlist = String::from(".subckt DDEA_PCB");
        for i in 0..self.port_names.len() {
            write!(netlist, " p{i} n{i}").unwrap();
        }
        netlist.push_str(" ref\n");
        let l = self.external_l();
        for (i, row) in self.resistance_ohm.iter().enumerate() {
            if row.iter().enumerate().any(|(j, x)| i != j && *x != 0.) {
                return Err(problem(
                    "resistanceOhm",
                    "存在耦合电阻，当前子电路仅支持独立导体电阻",
                ));
            }
            writeln!(netlist, "Rdc{i} p{i} a{i} {:.16e}", row[i]).unwrap();
            let mut node = format!("a{i}");
            let ic = initial.map_or_else(String::new, |(_, currents)| {
                format!(" IC={:.16e}", currents[i])
            });
            for (k, t) in self.skin.iter().enumerate().filter(|(_, t)| t.port == i) {
                let next = format!("f{k}");
                writeln!(netlist, "Rskin{k} {node} {next} {:.16e}", t.delta_ohm).unwrap();
                writeln!(
                    netlist,
                    "Lskin{k} {node} {next} {:.16e}{ic}",
                    t.delta_ohm / t.pole_rad_s
                )
                .unwrap();
                node = next;
            }
            writeln!(netlist, "Lext{i} {node} n{i} {:.16e}{ic}", l[i][i]).unwrap();
            for j in 0..i {
                if l[i][j] != 0. {
                    writeln!(
                        netlist,
                        "K{i}_{j} Lext{i} Lext{j} {:.16e}",
                        l[i][j] / (l[i][i] * l[j][j]).sqrt()
                    )
                    .unwrap();
                }
            }
        }
        let modes = self.dielectric();
        let fraction = 1. - modes.iter().map(|t| t.1).sum::<f64>();
        for (i, row) in self.capacitance_f.iter().enumerate() {
            for (j, &value) in row.iter().enumerate().take(i + 1) {
                let (c, end) = if i == j {
                    (row.iter().sum::<f64>(), "ref".to_owned())
                } else {
                    (-value, format!("p{j}"))
                };
                if c <= 0. || (i == j && c <= 1e-14 * row[i]) {
                    continue;
                }
                let ic = initial.map_or_else(String::new, |(voltages, _)| {
                    let voltage = voltages[i] - if i == j { 0. } else { voltages[j] };
                    format!(" IC={voltage:.16e}")
                });
                writeln!(netlist, "Cinf{i}_{j} p{i} {end} {:.16e}{ic}", c * fraction).unwrap();
                for (k, &(pole, w)) in modes.iter().enumerate() {
                    let key = format!("{i}_{j}_{k}");
                    writeln!(
                        netlist,
                        "Rdie{key} p{i} d{key} {:.16e}",
                        1. / (pole * w * c)
                    )
                    .unwrap();
                    writeln!(netlist, "Cdie{key} d{key} {end} {:.16e}{ic}", w * c).unwrap();
                }
            }
        }
        netlist.push_str(".ends DDEA_PCB\n");
        Ok(netlist)
    }
}

use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortBinding {
    pub name: String,
    pub inlet_ids: Vec<String>,
    pub outlet_ids: Vec<String>,
    pub nodes: [String; 2],
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Branch {
    pub id: String,
    pub kind: String,
    pub nodes: [String; 2],
    pub value_si: Option<f64>,
    pub source: String,
    pub ownership: String,
    pub action: String,
    pub covered_ports: Vec<usize>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MergePlan {
    pub model_digest: String,
    pub board_sha256: String,
    pub reference_node: String,
    /// 允许子电路连接的外部电气节点，须来自电路编译器。
    pub circuit_nodes: Vec<String>,
    pub pins: Vec<PortBinding>,
    pub branches: Vec<Branch>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergedNetlist {
    pub model_digest: String,
    pub pins: Vec<PortBinding>,
    pub retained: Vec<Branch>,
    pub replaced: Vec<Branch>,
    pub spice: String,
}

fn identifier(name: &str) -> bool {
    (1..=96).contains(&name.len())
        && name
            .bytes()
            .all(|x| x.is_ascii_alphanumeric() || b"_.".contains(&x))
}
fn ids(contacts: &[Contact]) -> Vec<String> {
    contacts.iter().filter_map(|c| c.port.id.clone()).collect()
}

impl ParasiticResult {
    pub fn check_for_use(&self) -> Result<()> {
        if self.schema_version != 1
            || !self.converged
            || !self.quality.positive_real
            || self.levels.len() != 3
            || self.sweep.len() < 5
            || !(0.0..=1e-6).contains(&self.quality.relative_asymmetry)
            || (self.quality.reduced
                && (self.quality.max_magnitude_error > 0.03
                    || self.quality.max_phase_error_deg > 3.))
            || self.quality.held_out_hz.len() * 5 < self.sweep.len()
        {
            return Err(problem(
                "quality",
                "模型尚未通过三档收敛、无源性或独立留出频点检查",
            ));
        }
        let Some(last) = self.levels.last() else {
            return Err(problem("levels", "缺失最终网格"));
        };
        if last
            .change
            .as_ref()
            .is_none_or(|diff| diff.max_magnitude_change > 0.02 || diff.max_phase_change_deg > 2.)
            || last.max_dc_change.is_none_or(|d| d > 0.01)
            || last.resistance_ohm != self.model.resistance_ohm
            || last.inductance_h != self.model.inductance_h
        {
            return Err(problem(
                "levels",
                "精细网格的结果与网络不一致或未通过数值收敛",
            ));
        }
        self.model.validate()?;
        self.reduced_model.validate()?;
        if self.model.port_names.len() != self.ports.len()
            || self
                .ports
                .iter()
                .zip(&self.model.port_names)
                .any(|(p, n)| p.name != *n || p.inlet.is_empty() || p.outlet.is_empty())
            || self.model.port_names != self.reduced_model.port_names
            || self.model.frequency_hz != self.reduced_model.frequency_hz
            || self.model_digest != frozen(&(&self.model, &self.reduced_model))?
            || self.spice != self.reduced_model.to_spice()?
        {
            return Err(problem(
                "modelDigest",
                "端口、模型摘要、频带或子电路内容已变更",
            ));
        }
        self.audit_sweep()
    }

    fn audit_sweep(&self) -> Result<()> {
        let hz: Vec<_> = self.sweep.iter().map(|p| p.frequency_hz).collect();
        let cancel = AtomicBool::new(false);
        let full = self.model.sweep(&hz, self.reference_ohm, &cancel)?;
        let reduced = self.reduced_model.sweep(&hz, self.reference_ohm, &cancel)?;
        // 跨平台浮点误差按数值容差核对。比较复数本身，不能遗漏相位或互感方向。
        let matches = |a: &ComplexMatrix, b: &ComplexMatrix| {
            a.len() == b.len()
                && a.iter().zip(b).all(|(r, s)| {
                    r.len() == s.len()
                        && r.iter()
                            .zip(s)
                            .all(|(x, y)| (*x - *y).norm() <= 1e-12 + 1e-9 * y.norm())
                })
        };
        let raw = self
            .sweep
            .iter()
            .zip(&full)
            .all(|(p, q)| matches(&p.z_ohm, &q.z_ohm) && matches(&p.s, &q.s));
        let held = quality::hold_out(&full);
        let score = quality::compare(&full, &reduced, |_| true);
        let n = self.model.port_names.len();
        if !raw
            || [hz[0], hz[hz.len() - 1]] != self.model.frequency_hz
            || held
                .iter()
                .map(|&i| hz[i])
                .ne(self.quality.held_out_hz.iter().copied())
            || self.quality.full_order != n + self.model.skin.len()
            || self.quality.reduced_order != n + self.reduced_model.skin.len()
            || self.quality.reduced != (self.quality.full_order > self.quality.reduced_order)
            || (!self.quality.reduced && frozen(&self.model)? != frozen(&self.reduced_model)?)
            || score.max_magnitude_change > 0.03
            || score.max_phase_change_deg > 3.
            || self.touchstone != touchstone(&self.sweep, self.reference_ohm)?
        {
            return Err(problem(
                "sweep",
                "频点、留出集合、复数响应、降阶阶次或 Touchstone 与模型复算不符",
            ));
        }
        Ok(())
    }
}

/// 对既有 P4 回路执行显式所有权交接。保留的封装和器件支路由原始厂商模型提供，
/// 不从网表字符串猜测型号，不在板级子电路中重建。外部连接由调用者提供。
pub fn merge(result: &ParasiticResult, plan: &MergePlan) -> Result<MergedNetlist> {
    result.check_for_use()?;
    if plan.model_digest != result.model_digest
        || plan.board_sha256 != result.board_sha256
        || result.ports.len() != plan.pins.len()
        || plan.pins.is_empty()
    {
        return Err(problem(
            "modelDigest",
            "合并请求未匹配原板、提取模型或端口数",
        ));
    }
    let nodes: BTreeSet<_> = plan
        .circuit_nodes
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let has = |s: &str| identifier(s) && nodes.contains(&s.to_ascii_lowercase());
    if !has(&plan.reference_node)
        || nodes.len() != plan.circuit_nodes.len()
        || plan.circuit_nodes.iter().any(|s| !identifier(s))
    {
        return Err(problem(
            "referenceNode",
            "缺少有效电路参考点、节点重名或节点非法",
        ));
    }
    let pair = |n: &[String; 2]| !n[0].eq_ignore_ascii_case(&n[1]) && has(&n[0]) && has(&n[1]);
    let mut line = String::from("Xpcb");
    let mut node_pairs = BTreeSet::new();
    for ((b, p), name) in plan
        .pins
        .iter()
        .zip(&result.ports)
        .zip(&result.model.port_names)
    {
        let mut normalized = b.nodes.clone().map(|x| x.to_ascii_lowercase());
        normalized.sort();
        if p.name != *name
            || b.name != *name
            || b.inlet_ids != ids(&p.inlet)
            || b.outlet_ids != ids(&p.outlet)
            || !pair(&b.nodes)
            || !node_pairs.insert(normalized)
        {
            return Err(problem(
                &b.name,
                "端序错误、接触 ID 不符、节点悬空或两端被短路",
            ));
        }
        write!(line, " {} {}", b.nodes[0], b.nodes[1]).unwrap();
    }
    writeln!(line, " {} DDEA_PCB", plan.reference_node).unwrap();
    let mut branch_ids = BTreeSet::new();
    let mut replaced = vec![];
    let mut retained = vec![];
    let mut owned = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for b in &plan.branches {
        if !identifier(&b.id)
            || !branch_ids.insert(b.id.to_ascii_lowercase())
            || b.source.trim().is_empty()
            || !matches!(b.kind.as_str(), "R" | "L" | "C" | "model")
            || !pair(&b.nodes)
            || b.value_si.is_some_and(|x| x <= 0. || !x.is_finite())
            || (b.kind != "model" && b.value_si.is_none())
        {
            return Err(problem(&b.id, "支路重名、节点不明、缺少模型来源或参数非法"));
        }
        match (b.ownership.as_str(), b.action.as_str()) {
            ("package" | "device" | "driver" | "external", "keep")
                if b.covered_ports.is_empty() =>
            {
                retained.push(b.clone())
            }
            ("padEdge", "keep") if b.kind == "C" && b.covered_ports.len() == 2 => {
                let [a, z] = [b.covered_ports[0], b.covered_ports[1]];
                if a >= plan.pins.len()
                    || z >= plan.pins.len()
                    || a == z
                    || result.model.capacitance_f[a][z] != 0.
                    || !keys.insert((&b.kind, vec![a.min(z), a.max(z)]))
                {
                    return Err(problem(
                        &b.id,
                        "焊盘边缘电容与已提取电容重叠、端口越界或重复声明",
                    ));
                }
                retained.push(b.clone());
            }
            ("board", "replace") if !b.covered_ports.is_empty() && b.kind != "model" => {
                let mut key = b.covered_ports.clone();
                key.sort_unstable();
                if key.last().is_none_or(|&p| p >= plan.pins.len())
                    || key.windows(2).any(|p| p[0] == p[1])
                    || !keys.insert((&b.kind, key.clone()))
                {
                    return Err(problem(&b.id, "重复替换或指定了未提取的支路"));
                }
                if b.kind == "C" {
                    if key.len() != 2 || result.model.capacitance_f[key[0]][key[1]] >= 0. {
                        return Err(problem(&b.id, "原电容两端未由提取的直接耦合电容覆盖"));
                    }
                } else {
                    for p in key {
                        if !owned.insert((&b.kind, p)) {
                            return Err(problem(&b.id, "铜段的电阻或电感被重复替换"));
                        }
                    }
                }
                replaced.push(b.clone());
            }
            _ => {
                return Err(problem(
                    &b.id,
                    "板级支路未替换，或试图移除未覆盖的封装、器件及驱动支路",
                ));
            }
        }
    }
    if retained.is_empty() || replaced.is_empty() {
        return Err(problem(
            "branches",
            "合并须声明原器件与待替换的板级假设支路",
        ));
    }
    Ok(MergedNetlist {
        model_digest: result.model_digest.clone(),
        pins: plan.pins.clone(),
        retained,
        replaced,
        spice: format!("{}{line}", result.spice),
    })
}

/// 24 V Buck 软件基线的所有权示例。调用方必须以实际器件及驱动模型核对保留项。
pub fn eka_merge_plan(result: &ParasiticResult) -> Result<MergePlan> {
    result.check_for_use()?;
    if result
        .ports
        .iter()
        .map(|p| p.role.as_str())
        .ne(["positive", "switch", "source", "return"])
    {
        return Err(problem(
            "ports",
            "EKA 换流需要按输入、开关、共源和回流顺序提供四段铜面",
        ));
    }
    let expected = [
        ("C103", "1"),
        ("Q101", "55555"),
        ("Q101", "123"),
        ("Q102", "55555"),
        ("Q102", "123"),
        ("R103", "1"),
        ("R103", "2"),
        ("C103", "2"),
    ];
    let mut contacts = BTreeSet::new();
    let mut sheet = None;
    for (pads, (reference, pins)) in result
        .ports
        .iter()
        .flat_map(|p| [&p.inlet, &p.outlet])
        .zip(expected)
    {
        let mut actual = String::new();
        for pad in pads {
            let port = &pad.port;
            let path = pad
                .schematic_path
                .as_deref()
                .and_then(|s| s.rsplit_once('/'))
                .map(|s| s.0)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| problem(reference, "缺少 EKA 层次原理图路径"))?;
            if sheet.replace(path).is_some_and(|prev| prev != path)
                || port.reference != reference
                || port.layer != "F.Cu"
                || port.pin.len() != 1
                || port
                    .id
                    .as_deref()
                    .is_none_or(|id| id.is_empty() || !contacts.insert(id))
            {
                return Err(problem(
                    reference,
                    "EKA 端口缺少唯一焊盘或器件实例、铜面不匹配",
                ));
            }
            actual.push_str(&port.pin);
        }
        let mut actual = actual.into_bytes();
        actual.sort_unstable();
        if actual != pins.as_bytes() {
            return Err(problem(reference, "EKA 第一相端口引脚或并联接触数不匹配"));
        }
    }
    let node = |a: &str, b: &str| [a.to_string(), b.to_string()];
    let ends = [
        node("bus", "dh"),
        node("sh", "dl"),
        node("sl", "sense"),
        node("sense_ret", "0"),
    ];
    let pins = result
        .ports
        .iter()
        .zip(ends)
        .map(|(p, nodes)| PortBinding {
            name: p.name.clone(),
            inlet_ids: ids(&p.inlet),
            outlet_ids: ids(&p.outlet),
            nodes,
        })
        .collect();
    let mut branches = vec![];
    for (id, kind, pair, value, ports) in [
        ("Rloop", "R", node("bus", "dh"), 5e-3, vec![0, 1, 2, 3]),
        ("Lloop", "L", node("bus", "dh"), 20e-9, vec![0, 1, 2, 3]),
        ("Cpad", "C", node("dh", "sh"), 8e-12, vec![0, 1]),
        ("Cpad2", "C", node("dl", "sl"), 8e-12, vec![1, 2]),
    ] {
        let fringe = kind == "C" && result.model.capacitance_f[ports[0]][ports[1]] == 0.;
        let (source, ownership, action) = if fringe {
            (
                "24 V Buck 焊盘边缘电容假设，板级平行重叠模型未覆盖此对导体",
                "padEdge",
                "keep",
            )
        } else {
            ("24 V Buck 外部板级假设", "board", "replace")
        };
        branches.push(Branch {
            id: id.into(),
            kind: kind.into(),
            nodes: pair,
            value_si: Some(value),
            source: source.into(),
            ownership: ownership.into(),
            action: action.into(),
            covered_ports: ports,
        });
    }
    for (id, ownership, pair, source) in [
        (
            "XqH",
            "device",
            node("dh", "sh"),
            "高侧器件及封装模型，含封装 R/L",
        ),
        (
            "XqL",
            "device",
            node("dl", "sl"),
            "低侧器件及封装模型，含封装 R/L",
        ),
        ("XdriveH", "driver", node("gh", "sh"), "高侧驱动和栅极电阻"),
        ("XdriveL", "driver", node("gl", "sl"), "低侧驱动和栅极电阻"),
    ] {
        branches.push(Branch {
            id: id.into(),
            kind: "model".into(),
            nodes: pair,
            value_si: None,
            source: source.into(),
            ownership: ownership.into(),
            action: "keep".into(),
            covered_ports: vec![],
        });
    }
    branches.push(Branch {
        id: "R103".into(),
        kind: "R".into(),
        nodes: node("sense", "sense_ret"),
        value_si: Some(0.01),
        source: "EKA 第一相电流采样".into(),
        ownership: "external".into(),
        action: "keep".into(),
        covered_ports: vec![],
    });
    Ok(MergePlan {
        model_digest: result.model_digest.clone(),
        board_sha256: result.board_sha256.clone(),
        reference_node: "0".into(),
        circuit_nodes: [
            "bus",
            "dh",
            "sh",
            "dl",
            "sl",
            "sense",
            "sense_ret",
            "0",
            "gh",
            "gl",
        ]
        .map(String::from)
        .to_vec(),
        pins,
        branches,
    })
}
