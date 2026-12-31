//! Compile the modified nodal equations E x' + G x = rhs(t).
use crate::{
    Matrix,
    solver::{SparseRows, finite},
};
use anyhow::{Result, anyhow, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub time: f64,
    pub x: Vec<f64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    R,
    L,
    /// Signed mutual inductance (H). `p` and `n` are two L element IDs,
    /// not nodes. Positive M means the two L `p` terminals are dotted alike.
    Mutual,
    C,
    Voltage,
    Current,
    VCVS,
    VCCS,
    CCVS,
    CCCS,
}
#[derive(Clone)]
pub struct Element {
    pub kind: Kind,
    pub id: String,
    pub p: String,
    pub n: String,
    pub value: f64,
    pub control_p: String,
    pub control_n: String,
    pub control_branch: String,
    /// 独立源或可变电阻的连续时间输入。显式采样信号通过事件更新。
    pub signal: Option<Arc<dyn Fn(f64) -> f64 + Send + Sync>>,
    pub signal_id: Option<String>,
}
impl Element {
    pub fn new(kind: Kind, id: &str, p: &str, n: &str, value: f64) -> Self {
        Self {
            kind,
            id: id.into(),
            p: p.into(),
            n: n.into(),
            value,
            control_p: String::new(),
            control_n: String::new(),
            control_branch: String::new(),
            signal: None,
            signal_id: None,
        }
    }
    pub fn voltage_control(mut self, p: &str, n: &str) -> Self {
        self.control_p = p.into();
        self.control_n = n.into();
        self
    }
    pub fn current_control(mut self, id: &str) -> Self {
        self.control_branch = id.into();
        self
    }
    pub fn with_signal(mut self, signal: impl Fn(f64) -> f64 + Send + Sync + 'static) -> Self {
        self.signal = Some(Arc::new(signal));
        self
    }
    pub(crate) fn value_at(&self, time: f64) -> Result<f64> {
        let value = self.signal.as_ref().map_or(self.value, |f| f(time));
        let input = self.signal_id.as_deref().unwrap_or(&self.id);
        ensure!(
            value.is_finite(),
            "时刻 {time} s，支路 {} 的输入 {input} 超出数值范围。",
            self.id
        );
        ensure!(
            self.kind != Kind::R || value > 0. && value.recip().is_finite(),
            "时刻 {time} s，可变电阻 {} 的输入 {input} 给出无效阻值 {value} Ω。",
            self.id
        );
        Ok(value)
    }
    fn validate(&self) -> Result<()> {
        use Kind::*;
        let id = &self.id;
        ensure!(!id.is_empty(), "<empty ID>: element ID required");
        ensure!(
            !self.p.is_empty() && !self.n.is_empty(),
            "{id}: missing output terminal"
        );
        ensure!(self.value.is_finite(), "{id}: non-finite value");
        ensure!(
            !matches!(self.kind, R | L | C) || self.value > 0.,
            "{id}: passive value must be positive"
        );
        ensure!(
            self.kind != R || self.value.recip().is_finite(),
            "{id}: conductance overflow"
        );
        ensure!(
            self.signal.is_none() || matches!(self.kind, Voltage | Current | R),
            "{id} 只有独立电源和电阻可以接入连续数值源。"
        );
        let voltage = matches!(self.kind, VCVS | VCCS);
        ensure!(
            voltage != self.control_p.is_empty() && voltage != self.control_n.is_empty(),
            "{id}: missing or unexpected voltage control"
        );
        ensure!(
            matches!(self.kind, CCVS | CCCS) != self.control_branch.is_empty(),
            "{id}: missing or unexpected control branch"
        );
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Quantity {
    Voltage,
    Current,
}
#[derive(Clone, Debug)]
pub struct Row {
    pub quantity: Quantity,
    pub name: String,
    pub elements: Vec<String>,
}
#[derive(Clone)]
struct Source {
    index: usize,
    slots: Vec<(usize, f64)>,
}
#[derive(Clone)]
pub struct CircuitPlan(Arc<Compiled>);
struct Compiled {
    e: Matrix,
    g: Matrix,
    rows: Vec<Row>,
    elements: Vec<Element>,
    sources: Vec<Source>,
    resistors: Vec<Source>,
    nodes: BTreeMap<String, usize>,
    branches: BTreeMap<String, usize>,
    constraints: Constraints,
    static_rows: Option<Box<StaticRows>>,
}
/// 仅用于固定系数计划，生命周期与本次拓扑编译结果相同。
pub(crate) struct StaticRows {
    pub e: SparseRows,
    pub g: SparseRows,
    pub q: SparseRows,
}
impl StaticRows {
    fn new(e: &Matrix, g: &Matrix, q: &Matrix) -> Option<Box<Self>> {
        Some(Box::new(Self {
            e: SparseRows::new(e)?,
            g: SparseRows::new(g)?,
            q: SparseRows::new(q)?,
        }))
    }
}
pub(crate) struct Constraints {
    pub q: Matrix,
    pub storage: Matrix,
    pub ids: Vec<String>,
    pub units: Vec<Quantity>,
}

fn port(nodes: &BTreeMap<String, usize>, p: &str, n: &str) -> Vec<(usize, f64)> {
    // Coalesce tied terminals before stamping even for huge values.
    if p == n {
        return vec![];
    }
    [(p, 1.), (n, -1.)]
        .into_iter()
        .filter_map(|(s, v)| nodes.get(s).map(|&i| (i, v)))
        .collect()
}
fn add(entry: &mut f64, value: f64, id: &str) -> Result<()> {
    *entry += value;
    ensure!(entry.is_finite(), "{id}: non-finite assembled entry");
    Ok(())
}
impl CircuitPlan {
    pub fn new(elements: Vec<Element>) -> Result<Self> {
        use Kind::*;
        let mut nodes = BTreeMap::new();
        let mut branches = BTreeMap::new();
        let mut rows = vec![];
        let mut ids = BTreeSet::new();
        for el in &elements {
            el.validate()?;
            ensure!(ids.insert(&el.id), "{}: duplicate element ID", el.id);
            if el.kind == Mutual {
                continue;
            }
            for name in [&el.p, &el.n, &el.control_p, &el.control_n] {
                if name.is_empty() || name == "0" || nodes.contains_key(name) {
                    continue;
                }
                nodes.insert(name.clone(), rows.len());
                rows.push(Row {
                    quantity: Quantity::Voltage,
                    name: name.clone(),
                    elements: vec![],
                });
            }
        }
        for el in &elements {
            if matches!(el.kind, L | Voltage | VCVS | CCVS) {
                branches.insert(el.id.clone(), rows.len());
                rows.push(Row {
                    quantity: Quantity::Current,
                    name: el.id.clone(),
                    elements: vec![el.id.clone()],
                });
            }
        }
        let size = rows.len();
        let mut e = Matrix::zeros(size, size);
        let mut g = e.clone();
        let mut sources = vec![];
        let mut resistors = vec![];
        let mut mutual = vec![];
        for (index, el) in elements.iter().enumerate() {
            let out = match el.kind {
                Mutual => vec![],
                _ => port(&nodes, &el.p, &el.n),
            };
            let id = &el.id;
            let branch = branches.get(id).copied();
            for &(r, s) in &out {
                rows[r].elements.push(id.clone());
                if let Some(b) = branch {
                    add(&mut g[(r, b)], s, id)?;
                    add(&mut g[(b, r)], if el.kind == L { -s } else { s }, id)?;
                }
            }
            let outer = |m: &mut Matrix, input: &[(usize, f64)], scale: f64| -> Result<()> {
                for &(r, sr) in &out {
                    for &(c, sc) in input {
                        add(&mut m[(r, c)], scale * sr * sc, id)?;
                    }
                }
                Ok(())
            };
            match el.kind {
                R if el.signal.is_some() => resistors.push(Source { index, slots: out }),
                R => outer(&mut g, &out, el.value.recip())?,
                C => outer(&mut e, &out, el.value)?,
                L => {
                    let b = branches[id];
                    e[(b, b)] = el.value;
                }
                Mutual => mutual.push(el),
                Voltage => sources.push(Source {
                    index,
                    slots: vec![(branches[id], 1.)],
                }),
                Current => sources.push(Source {
                    index,
                    slots: out.into_iter().map(|(r, s)| (r, -s)).collect(),
                }),
                VCVS | VCCS | CCVS | CCCS => {
                    let control = if matches!(el.kind, VCVS | VCCS) {
                        port(&nodes, &el.control_p, &el.control_n)
                    } else {
                        let c = *branches.get(&el.control_branch).ok_or_else(|| {
                            anyhow!("{id}: unknown control branch: {}", el.control_branch)
                        })?;
                        vec![(c, 1.)]
                    };
                    if let Some(b) = branch {
                        for (c, s) in control {
                            add(&mut g[(b, c)], -el.value * s, id)?;
                        }
                    } else {
                        outer(&mut g, &control, el.value)?;
                    }
                }
            }
        }
        crate::magnetics::stamp_mutual(&mutual, &branches, &mut rows, &mut e)?;
        let constraints = Constraints::new(&elements, size, &nodes, &branches);
        let static_rows = if resistors.is_empty() {
            StaticRows::new(&e, &g, &constraints.q)
        } else {
            None
        };
        Ok(Self(Arc::new(Compiled {
            e,
            g,
            rows,
            elements,
            sources,
            resistors,
            nodes,
            branches,
            constraints,
            static_rows,
        })))
    }
    pub fn e(&self) -> &Matrix {
        &self.0.e
    }
    pub fn g(&self) -> &Matrix {
        &self.0.g
    }
    /// 常系数电路借用原矩阵。时变电阻在每个积分阶段按当时的电导独立盖章。
    pub fn g_at(&self, time: f64) -> Result<std::borrow::Cow<'_, Matrix>> {
        let mut matrix = std::borrow::Cow::Borrowed(self.g());
        for stamp in &self.0.resistors {
            let element = &self.0.elements[stamp.index];
            let conductance = element.value_at(time)?.recip();
            let g = matrix.to_mut();
            for &(r, sr) in &stamp.slots {
                for &(c, sc) in &stamp.slots {
                    add(&mut g[(r, c)], conductance * sr * sc, &element.id)?;
                }
            }
        }
        Ok(matrix)
    }
    pub fn elements(&self) -> &[Element] {
        &self.0.elements
    }
    pub fn rows(&self) -> &[Row] {
        &self.0.rows
    }
    pub(crate) fn constraints(&self) -> &Constraints {
        &self.0.constraints
    }
    pub(crate) fn static_rows(&self) -> Option<&StaticRows> {
        self.0.static_rows.as_deref()
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub(crate) fn check_state(&self, x: &State) -> Result<()> {
        ensure!(
            self.rows().len() == x.x.len() && finite(&x.x) && x.time.is_finite(),
            "invalid state size, values or time"
        );
        Ok(())
    }
    /// Ground has no row; return None rather than an invalid subscript.
    pub fn node(&self, name: &str) -> Result<Option<usize>> {
        if name == "0" {
            return Ok(None);
        }
        self.0
            .nodes
            .get(name)
            .copied()
            .map(Some)
            .ok_or_else(|| anyhow!("unknown node: {name}"))
    }
    pub fn branch(&self, id: &str) -> Result<usize> {
        self.0
            .branches
            .get(id)
            .copied()
            .ok_or_else(|| anyhow!("unknown branch: {id}"))
    }
    pub fn rhs(&self, time: f64) -> Result<Vec<f64>> {
        ensure!(time.is_finite(), "non-finite source time");
        let mut b = vec![0.; self.rows().len()];
        for source in &self.0.sources {
            let el = &self.0.elements[source.index];
            let value = el.value_at(time)?;
            for &(r, s) in &source.slots {
                add(&mut b[r], s * value, &el.id)?;
            }
        }
        Ok(b)
    }
}
impl Constraints {
    fn new(
        elements: &[Element],
        n: usize,
        nodes: &BTreeMap<String, usize>,
        branches: &BTreeMap<String, usize>,
    ) -> Self {
        let count = elements
            .iter()
            .filter(|e| matches!(e.kind, Kind::C | Kind::L))
            .count();
        let mut storage = Matrix::zeros(count, n);
        let mut ids = vec![];
        let mut units = vec![];
        // Sum KCL over each non-ground capacitor island. This removes E
        // without discarding a small capacitance by a numerical rank cutoff.
        let mut group: Vec<_> = (0..n).collect();
        for el in elements {
            let r = ids.len();
            match el.kind {
                Kind::C => {
                    for (j, v) in port(nodes, &el.p, &el.n) {
                        storage[(r, j)] = v;
                    }
                    let g = |s: &str| nodes.get(s).map_or(n, |&i| group[i]);
                    let (a, b) = (g(&el.p), g(&el.n));
                    for v in &mut group {
                        if *v == a.min(b) {
                            *v = a.max(b);
                        }
                    }
                    units.push(Quantity::Voltage);
                }
                Kind::L => {
                    let j = branches[&el.id];
                    storage[(r, j)] = 1.;
                    group[j] = n;
                    units.push(Quantity::Current);
                }
                _ => continue,
            }
            ids.push(el.id.clone());
        }
        let mut out = BTreeMap::new();
        for &g in &group {
            if g != n {
                let k = out.len();
                out.entry(g).or_insert(k);
            }
        }
        let mut q = Matrix::zeros(out.len(), n);
        for (i, g) in group.iter().enumerate() {
            if *g != n {
                q[(out[g], i)] = 1.;
            }
        }
        Self {
            q,
            storage,
            ids,
            units,
        }
    }
}
