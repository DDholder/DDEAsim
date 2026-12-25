//! 集总热网络和稀疏求解。使用温度增量消除公共温度，并在原方程重算净热流。
use super::*;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Node {
    pub capacity_jpk: f64,
    pub power_w: f64,
    pub initial_c: f64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Link {
    pub nodes: [usize; 2],
    pub conductance_wpk: f64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Boundary {
    pub name: String,
    pub node: usize,
    pub temperature_c: f64,
    /// 空值表示对节点施加强定温。定温节点的热反力独立入账。
    pub conductance_wpk: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Network {
    pub nodes: Vec<Node>,
    pub links: Vec<Link>,
    pub boundaries: Vec<Boundary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThermalState {
    pub temperature_c: Vec<f64>,
    pub input_w: f64,
    pub stored_w: f64,
    pub boundary_w: BTreeMap<String, f64>,
    pub residual_w: f64,
    pub iterations: usize,
}

/// 使用成品孔内径和单侧镀铜厚度。与直流电阻的孔壁截面定义相同。
pub fn via_conductance(length_m: f64, diameter_m: f64, plating_m: f64, k_wpmk: f64) -> Result<f64> {
    let g = k_wpmk * std::f64::consts::PI * plating_m * (diameter_m + plating_m) / length_m;
    if [length_m, diameter_m, plating_m, k_wpmk, g]
        .into_iter()
        .all(positive)
    {
        Ok(g)
    } else {
        Err(err("via", "孔径、长度、镀铜厚度及热导率须为有限正值"))
    }
}

impl Network {
    pub fn steady(&self, cancel: &AtomicBool) -> Result<ThermalState> {
        let matrix = Matrix::new(self, None, cancel)?;
        matrix.solve(self, &self.initial(), &self.powers(), None, cancel)
    }
    pub fn step(&self, previous_c: &[f64], dt_s: f64, cancel: &AtomicBool) -> Result<ThermalState> {
        let matrix = Matrix::new(self, Some(dt_s), cancel)?;
        matrix.solve(self, previous_c, &self.powers(), None, cancel)
    }
    pub fn initial(&self) -> Vec<f64> {
        self.nodes.iter().map(|n| n.initial_c).collect()
    }
    pub fn powers(&self) -> Vec<f64> {
        self.nodes.iter().map(|n| n.power_w).collect()
    }
    pub(super) fn link(&mut self, a: usize, b: usize, g: f64) {
        self.links.push(Link {
            nodes: [a, b],
            conductance_wpk: g,
        });
    }
    pub(super) fn boundary(&mut self, name: &str, node: usize, t: f64, g: Option<f64>) {
        self.boundaries.push(Boundary {
            name: name.into(),
            node,
            temperature_c: t,
            conductance_wpk: g,
        });
    }
    pub(super) fn node(&mut self, capacity_jpk: f64, initial_c: f64) -> usize {
        let index = self.nodes.len();
        self.nodes.push(Node {
            capacity_jpk,
            power_w: 0.,
            initial_c,
        });
        index
    }
}

/// 对称正定系统。各步只替换源项和环境温度时复用 IC(0) 分解。
pub(super) struct Matrix {
    cap_rate: Vec<f64>,
    fixed: Vec<Option<usize>>,
    lower: Vec<Vec<Entry>>,
    inv: Vec<f64>,
    external: Vec<f64>,
    domain: Vec<usize>,
}
#[derive(Clone, Copy)]
struct Entry {
    col: usize,
    g: f64,
    l: f64,
}

fn root(parent: &mut [usize], mut a: usize) -> usize {
    while parent[a] != a {
        parent[a] = parent[parent[a]];
        a = parent[a];
    }
    a
}
fn dot(x: &[f64], y: &[f64]) -> f64 {
    x.iter().zip(y).map(|(a, b)| a * b).sum()
}
fn norm(x: &[f64]) -> f64 {
    dot(x, x).sqrt()
}

impl Matrix {
    pub(super) fn new(net: &Network, dt: Option<f64>, cancel: &AtomicBool) -> Result<Self> {
        poll(cancel)?;
        let n = net.nodes.len();
        if n == 0 || n > 500_000 || net.links.len() > 4_000_000 || net.boundaries.len() > 2_000_000
        {
            return Err(err("network", "热网络为空或超出资源预算"));
        }
        if dt.is_some_and(|s| !positive(s)) {
            return Err(err("dtS", "时间步长必须为有限正数"));
        }
        let mut cap_rate = vec![0.; n];
        for (i, v) in net.nodes.iter().enumerate() {
            if !positive(v.capacity_jpk) && (dt.is_some() || v.capacity_jpk != 0.) {
                return Err(err(
                    format!("nodes[{i}].capacityJpk"),
                    "热容无效，瞬态热容须为有限正值",
                ));
            }
            if !legal_temp(v.initial_c) || !nonnegative(v.power_w) {
                return Err(err(format!("nodes[{i}]"), "节点初温或功率无效"));
            }
            if let Some(s) = dt {
                cap_rate[i] = v.capacity_jpk / s;
            }
        }
        let mut fixed = vec![None; n];
        let mut external = cap_rate.clone();
        let mut faces = BTreeSet::new();
        for (j, b) in net.boundaries.iter().enumerate() {
            if b.node >= n
                || b.name.trim().is_empty()
                || !legal_temp(b.temperature_c)
                || b.conductance_wpk.is_some_and(|g| !positive(g))
            {
                return Err(err(format!("boundaries[{j}]"), "边界节点、温度或热导无效"));
            }
            if !faces.insert((b.node, &b.name))
                || (b.conductance_wpk.is_none() && fixed[b.node].replace(j).is_some())
            {
                return Err(err(
                    format!("boundaries[{j}]"),
                    "同面重复边界或定温条件冲突",
                ));
            }
            if let Some(g) = b.conductance_wpk {
                external[b.node] += g
            }
        }
        let mut domain: Vec<_> = (0..n).collect();
        let mut lower = vec![Vec::new(); n];
        let mut diag = external.clone();
        for (i, e) in net.links.iter().enumerate() {
            if i % 4096 == 0 {
                poll(cancel)?
            }
            let [a, b] = e.nodes;
            let g = e.conductance_wpk;
            if a >= n || b >= n || a == b || !positive(g) {
                return Err(err(format!("links[{i}]"), "热路存在无效节点或非正热导"));
            }
            let x = root(&mut domain, a);
            let y = root(&mut domain, b);
            domain[x] = y;
            diag[a] += g;
            diag[b] += g;
            if fixed[a].is_none() && fixed[b].is_none() {
                lower[a.max(b)].push(Entry {
                    col: a.min(b),
                    g,
                    l: 0.,
                });
            } else {
                if fixed[a].is_some() {
                    external[b] += g
                }
                if fixed[b].is_some() {
                    external[a] += g
                }
            }
        }
        let mut grounded = vec![false; n];
        for i in 0..n {
            let r = root(&mut domain, i);
            domain[i] = r;
            grounded[r] |= external[i] > 0. || fixed[i].is_some();
            if fixed[i].is_some() {
                diag[i] = 1.;
                external[i] = 1.;
            }
        }
        if let Some(i) = domain.iter().position(|&r| !grounded[r]) {
            return Err(err(
                format!("nodes[{i}]"),
                "绝热孤立热域没有稳态散热通道或定温参考",
            ));
        }
        let mut inv = vec![0.; n];
        let mut tmp = vec![0.; n];
        for i in 0..n {
            if i % 2048 == 0 {
                poll(cancel)?
            }
            let (before, after) = lower.split_at_mut(i);
            let row = &mut after[0];
            row.sort_unstable_by_key(|e| e.col);
            row.dedup_by(|a, b| {
                if a.col == b.col {
                    b.g += a.g;
                    true
                } else {
                    false
                }
            });
            let mut d = diag[i];
            for e in row.iter_mut() {
                let s: f64 = before[e.col].iter().map(|k| k.l * tmp[k.col]).sum();
                e.l = (-e.g - s) * inv[e.col];
                tmp[e.col] = e.l;
                d -= e.l * e.l;
            }
            for e in row {
                tmp[e.col] = 0.;
            }
            if !positive(d) {
                return Err(err(
                    format!("nodes[{i}]"),
                    "热矩阵非正定，请核对热路、散热参考和单位",
                ));
            }
            inv[i] = d.sqrt().recip();
        }
        Ok(Self {
            fixed,
            cap_rate,
            external,
            lower,
            inv,
            domain,
        })
    }

    fn apply(&self, x: &[f64], y: &mut [f64]) {
        for (i, row) in self.lower.iter().enumerate() {
            let mut v = self.external[i] * x[i];
            for e in row {
                let flow = e.g * (x[i] - x[e.col]);
                y[e.col] -= flow;
                v += flow;
            }
            y[i] = v;
        }
    }
    fn inverse(&self, r: &[f64], z: &mut [f64]) {
        for (i, row) in self.lower.iter().enumerate() {
            let s: f64 = row.iter().map(|e| e.l * z[e.col]).sum();
            z[i] = (r[i] - s) * self.inv[i];
        }
        for (i, row) in self.lower.iter().enumerate().rev() {
            z[i] *= self.inv[i];
            for e in row {
                z[e.col] -= e.l * z[i]
            }
        }
    }

    fn cg(&self, b: &[f64], cancel: &AtomicBool) -> Result<(Vec<f64>, usize)> {
        let n = b.len();
        let mut x = vec![0.; n];
        let mut r = b.to_vec();
        let mut p = vec![0.; n];
        let mut z = vec![0.; n];
        let mut ap = vec![0.; n];
        let threshold = norm(b) * 1e-10 + 1e-14;
        if norm(b) <= threshold {
            return Ok((x, 0));
        }
        let mut last = 0.;
        for iter in 1..=20_000 {
            poll(cancel)?;
            self.inverse(&r, &mut z);
            let rz = dot(&r, &z);
            let beta = if last == 0. { 0. } else { rz / last };
            for (q, a) in p.iter_mut().zip(&z) {
                *q = *a + beta * *q
            }
            self.apply(&p, &mut ap);
            let alpha = rz / dot(&p, &ap);
            if !positive(alpha) || !positive(rz) {
                return Err(err("matrix", "热矩阵迭代失去正定性或溢出"));
            }
            last = rz;
            for i in 0..n {
                x[i] += alpha * p[i];
                r[i] -= alpha * ap[i];
            }
            if norm(&r) <= threshold {
                self.apply(&x, &mut r);
                for i in 0..n {
                    r[i] = b[i] - r[i];
                }
                if norm(&r) <= threshold {
                    return Ok((x, iter));
                }
                last = 0.;
            }
        }
        Err(err("matrix", "热矩阵迭代超过上限，请核对单位和退化热路"))
    }

    pub(super) fn solve(
        &self,
        net: &Network,
        old: &[f64],
        power: &[f64],
        ambient: Option<f64>,
        cancel: &AtomicBool,
    ) -> Result<ThermalState> {
        poll(cancel)?;
        let n = net.nodes.len();
        if old.len() != n
            || power.len() != n
            || !old.iter().copied().all(legal_temp)
            || !power.iter().copied().all(nonnegative)
            || ambient.is_some_and(|t| !legal_temp(t))
        {
            return Err(err("state", "热状态、功率或边界值与热网络不匹配"));
        }
        let boundary_t = |b: &Boundary| {
            if b.name.starts_with("环境/") {
                ambient.unwrap_or(b.temperature_c)
            } else {
                b.temperature_c
            }
        };
        let mut initial = old.to_vec();
        for (i, idx) in self.fixed.iter().enumerate() {
            if let Some(j) = idx {
                initial[i] = net.boundaries[*j].temperature_c
            }
        }
        let mut rhs = power.to_vec();
        for b in &net.boundaries {
            if let Some(g) = b.conductance_wpk {
                rhs[b.node] += g * (boundary_t(b) - initial[b.node])
            }
        }
        for e in &net.links {
            let [i, j] = e.nodes;
            let q = e.conductance_wpk * (initial[j] - initial[i]);
            rhs[i] += q;
            rhs[j] -= q;
        }
        for (i, item) in self.fixed.iter().enumerate() {
            if item.is_some() {
                rhs[i] = 0.
            }
        }
        let (mut t, iterations) = self.cg(&rhs, cancel)?;
        let mut residual = power.to_vec();
        let mut stored_w = 0.;
        for i in 0..n {
            let q = self.cap_rate[i] * (t[i] + (initial[i] - old[i]));
            stored_w += q;
            residual[i] -= q;
            t[i] += initial[i];
        }
        if !t.iter().copied().all(legal_temp) {
            return Err(err("temperatureC", "温度超出物理范围"));
        }

        for e in &net.links {
            let [i, j] = e.nodes;
            let q = e.conductance_wpk * (t[i] - t[j]);
            residual[i] -= q;
            residual[j] += q;
        }
        let mut boundary_w = BTreeMap::new();
        let mut scales = vec![0.; n];
        for b in &net.boundaries {
            if let Some(g) = b.conductance_wpk {
                let q = g * (t[b.node] - boundary_t(b));
                *boundary_w.entry(b.name.clone()).or_insert(0.) += q;
                residual[b.node] -= q;
                scales[self.domain[b.node]] += (-q).max(0.);
            }
        }
        let mut sums = vec![0.; n];
        for i in 0..n {
            let r = self.domain[i];
            scales[r] += power[i];
            if let Some(j) = self.fixed[i] {
                *boundary_w
                    .entry(net.boundaries[j].name.clone())
                    .or_insert(0.) += residual[i];
                scales[r] += (-residual[i]).max(0.);
            } else {
                sums[r] += residual[i]
            }
        }
        for (i, s) in sums.iter().enumerate() {
            if !s.is_finite() || s.abs() > 1e-6 + 0.001 * scales[i] {
                return Err(err(
                    format!("domain[{i}]"),
                    "热域能量不守恒，请检查热源投影和网格",
                ));
            }
        }
        let input_w = power.iter().sum::<f64>();
        let residual_w = input_w - stored_w - boundary_w.values().sum::<f64>();
        if !residual_w.is_finite() {
            return Err(err("residualW", "热量收支溢出"));
        }
        Ok(ThermalState {
            temperature_c: t,
            input_w,
            stored_w,
            boundary_w,
            residual_w,
            iterations,
        })
    }
}
