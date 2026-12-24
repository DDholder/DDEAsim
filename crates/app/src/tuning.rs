//! L0 plant/controller models, ZOH/Tustin discretization, Bode & margins,
//! multi-rate trigger counts, control canvas compilation, and linear/ISR
//! algebraic loop solver (A3f, V07).
use crate::Diagnostic;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    f64::consts::{PI, TAU},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PlantModelSpec {
    FirstOrder {
        gain: f64,
        tau: f64,
    },
    BuckAverage {
        vin: f64,
        l: f64,
        c: f64,
        #[serde(rename = "rLoad")]
        r_load: f64,
        #[serde(rename = "switchingHz")]
        switching_hz: f64,
        duty: f64,
    },
    TransferFn {
        numerator: Vec<f64>,
        denominator: Vec<f64>,
    },
    Pi {
        kp: f64,
        ki: f64,
    },
    Pid {
        kp: f64,
        ki: f64,
        kd: f64,
        #[serde(rename = "filterRadS")]
        filter_rad_s: f64,
    },
    StateSpace {
        a: Vec<Vec<f64>>,
        b: Vec<f64>,
        c: Vec<f64>,
        d: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DiscretizationMethod {
    Zoh,
    Tustin {
        #[serde(default, rename = "prewarpRadS")]
        prewarp_rad_s: Option<f64>,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TimingTerm {
    #[default]
    None,
    Equivalent {
        seconds: f64,
    },
    InL1 {
        seconds: f64,
    },
}

impl TimingTerm {
    fn seconds(self) -> Option<f64> {
        match self {
            Self::None => None,
            Self::Equivalent { seconds } | Self::InL1 { seconds } => Some(seconds),
        }
    }
    fn applied(self) -> f64 {
        match self {
            Self::Equivalent { seconds } => seconds,
            _ => 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TimingConfig {
    pub hold: TimingTerm,
    pub computation: TimingTerm,
    pub pwm_update: TimingTerm,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateSpec {
    pub id: String,
    pub period_s: f64,
    #[serde(default)]
    pub phase_s: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultirateRequest {
    pub window_s: f64,
    pub rates: Vec<RateSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlgebraicEquationSpec {
    pub id: String,
    #[serde(default = "default_affine_kind")]
    pub kind: String,
    #[serde(default)]
    pub bias: f64,
    #[serde(default)]
    pub terms: BTreeMap<String, f64>,
    #[serde(default)]
    pub direct_inputs: Vec<String>,
}

fn default_affine_kind() -> String {
    "affine".into()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TuningAnalyzeRequest {
    pub plant: Option<PlantModelSpec>,
    pub controller: Option<PlantModelSpec>,
    pub ts: Option<f64>,
    pub method: Option<DiscretizationMethod>,
    pub omega_rad_s: Vec<f64>,
    pub timing: TimingConfig,
    pub multirate: Option<MultirateRequest>,
    pub algebraic_loop: Vec<AlgebraicEquationSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuckOperatingPoint {
    pub ccm: bool,
    pub duty: f64,
    pub vin: f64,
    pub r_load: f64,
    pub l: f64,
    pub c: f64,
    pub switching_hz: f64,
    pub voltage_v: f64,
    pub current_a: f64,
    pub valley_current_a: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodePoint {
    pub omega_rad_s: f64,
    pub gain_db: f64,
    pub phase_deg: f64,
    pub valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StabilityMargins {
    pub gain_crossover_rad_s: Option<f64>,
    pub phase_margin_deg: Option<f64>,
    pub phase_crossover_rad_s: Option<f64>,
    pub gain_margin_db: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodeCurveResult {
    pub points: Vec<BodePoint>,
    pub ts: Option<f64>,
    pub method: Option<DiscretizationMethod>,
    pub nyquist_rad_s: Option<f64>,
    pub margins: StabilityMargins,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComplexPole {
    pub re: f64,
    pub im: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StabilityMarginsSummary {
    pub continuous: Option<StabilityMargins>,
    pub discrete: Option<StabilityMargins>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateTriggerResult {
    pub id: String,
    pub period_s: f64,
    pub frequency_hz: f64,
    pub trigger_count: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultirateResult {
    pub window_s: f64,
    pub rates: Vec<RateTriggerResult>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlgebraicLoopResult {
    pub solved: bool,
    pub has_cycle: bool,
    pub cycle_paths: Vec<String>,
    pub values: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuningAnalyzeResult {
    pub ok: bool,
    pub buck_operating_point: Option<BuckOperatingPoint>,
    pub continuous: Option<BodeCurveResult>,
    pub discrete: Option<BodeCurveResult>,
    pub discrete_poles: Vec<ComplexPole>,
    pub margins: StabilityMarginsSummary,
    pub multirate: Option<MultirateResult>,
    pub algebraic_loop: Option<AlgebraicLoopResult>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StateSpace {
    pub a: Vec<Vec<f64>>,
    pub b: Vec<f64>,
    pub c: Vec<f64>,
    pub d: f64,
}

impl StateSpace {
    fn validate(&self) -> std::result::Result<(), Diagnostic> {
        let n = self.a.len();
        if self.b.len() != n || self.c.len() != n || self.a.iter().any(|r| r.len() != n) {
            return Err(Diagnostic::new(
                "tuning.invalid_transfer",
                "State space requires square A and matching B, C",
            ));
        }
        if !self.d.is_finite()
            || self
                .a
                .iter()
                .flatten()
                .chain(&self.b)
                .chain(&self.c)
                .any(|v| !v.is_finite())
        {
            return Err(Diagnostic::new(
                "tuning.non_finite",
                "State-space coefficients must be finite",
            ));
        }
        Ok(())
    }

    pub fn from_transfer(
        numerator: &[f64],
        denominator: &[f64],
    ) -> std::result::Result<Self, Diagnostic> {
        if numerator.iter().chain(denominator).any(|v| !v.is_finite()) {
            return Err(Diagnostic::new(
                "tuning.non_finite",
                "Transfer function coefficients must be finite",
            ));
        }
        if numerator.is_empty() || denominator.is_empty() || denominator[0] == 0.0 {
            return Err(Diagnostic::new(
                "tuning.invalid_transfer",
                "Transfer requires nonempty polynomials and a nonzero leading denominator",
            ));
        }
        let start = numerator
            .iter()
            .position(|&v| v != 0.0)
            .unwrap_or(numerator.len());
        let numerator = &numerator[start..];
        if numerator.len() > denominator.len() {
            return Err(Diagnostic::new(
                "tuning.invalid_transfer",
                "Improper transfer function requires input derivatives",
            ));
        }
        let n = denominator.len() - 1;
        let normalize = |v: f64| -> std::result::Result<f64, Diagnostic> {
            let scaled = v / denominator[0];
            if !scaled.is_finite() || (v != 0.0 && scaled == 0.0) {
                return Err(Diagnostic::new(
                    "tuning.non_finite",
                    "Transfer normalization outside numerical range",
                ));
            }
            Ok(scaled)
        };
        let mut padded = vec![0.0; n + 1];
        padded[denominator.len() - numerator.len()..].copy_from_slice(numerator);
        let d = normalize(padded[0])?;
        let mut a = vec![vec![0.0; n]; n];
        let mut b = vec![0.0; n];
        let mut c = Vec::with_capacity(n);
        if n > 0 {
            b[0] = 1.0;
            for j in 0..n {
                a[0][j] = -normalize(denominator[j + 1])?;
                c.push(normalize(padded[j + 1])? + d * a[0][j]);
            }
            for (i, row) in a.iter_mut().enumerate().skip(1) {
                row[i - 1] = 1.0;
            }
        }
        let model = Self { a, b, c, d };
        model.validate()?;
        Ok(model)
    }

    fn series(&self, next: &Self) -> std::result::Result<Self, Diagnostic> {
        // Series connection: u -> self -> next -> y.
        // x_dot = [A1 0; B2*C1 A2] x + [B1; B2*D1] u
        // y = [D2*C1 C2] x + (D2*D1) u
        let n1 = self.a.len();
        let n2 = next.a.len();
        let n = n1 + n2;
        let mut a = vec![vec![0.0; n]; n];
        for (dst, src) in a.iter_mut().zip(&self.a) {
            dst[..n1].copy_from_slice(src);
        }
        for (i, dst) in a.iter_mut().skip(n1).enumerate() {
            for (d, &cj) in dst[..n1].iter_mut().zip(&self.c) {
                *d = next.b[i] * cj;
            }
            dst[n1..].copy_from_slice(&next.a[i]);
        }
        let mut b = Vec::with_capacity(n);
        b.extend_from_slice(&self.b);
        for &bi in &next.b {
            b.push(bi * self.d);
        }
        let mut c = Vec::with_capacity(n);
        for &ci in &self.c {
            c.push(next.d * ci);
        }
        c.extend_from_slice(&next.c);
        let d = next.d * self.d;
        let s = Self { a, b, c, d };
        s.validate()?;
        Ok(s)
    }
}

fn solve_dense_with_det(
    mut a: Vec<Vec<f64>>,
    mut rhs: Vec<Vec<f64>>,
) -> std::result::Result<(Vec<Vec<f64>>, f64), String> {
    let n = a.len();
    let m = rhs.first().map_or(0, Vec::len);
    if rhs.len() != n || a.iter().any(|r| r.len() != n) || rhs.iter().any(|r| r.len() != m) {
        return Err("invalid dense system dimensions".into());
    }
    if a.iter().chain(&rhs).flatten().any(|x| !x.is_finite()) {
        return Err("non-finite dense system input".into());
    }
    if n == 0 {
        return Ok((rhs, 1.0));
    }

    // Compute raw determinant magnitude first (without equilibration distorting |det|)
    // for small dense algebraic loop singularity checks.
    let mut det_mat = a.clone();
    let mut det = 1.0_f64;
    for k in 0..n {
        let mut piv = k;
        for i in k + 1..n {
            if det_mat[i][k].abs() > det_mat[piv][k].abs() {
                piv = i;
            }
        }
        if det_mat[piv][k].abs() == 0.0 {
            det = 0.0;
            break;
        }
        if piv != k {
            det_mat.swap(k, piv);
            det = -det;
        }
        let diag = det_mat[k][k];
        det *= diag;
        let (top, rest) = det_mat.split_at_mut(k + 1);
        let pivot_tail = &top[k][k + 1..];
        for row in rest {
            let f = row[k] / diag;
            for (cell, &p) in row[k + 1..].iter_mut().zip(pivot_tail) {
                *cell -= f * p;
            }
        }
    }

    // Equilibrated Gaussian elimination for accurate solve.
    let mut scales = vec![0.0_f64; n];
    for (row, b) in a.iter_mut().zip(&mut rhs) {
        let scale = row.iter().map(|v| v.abs()).fold(0.0, f64::max);
        if scale == 0.0 {
            return Err("singular linear system (zero row)".into());
        }
        for (v, s) in row.iter_mut().zip(&mut scales) {
            *v /= scale;
            *s = s.max(v.abs());
        }
        for v in b {
            *v /= scale;
        }
    }
    if scales.contains(&0.0) {
        return Err("singular linear system (zero column)".into());
    }
    for row in &mut a {
        for (v, s) in row.iter_mut().zip(&scales) {
            *v /= s;
        }
    }
    for k in 0..n {
        let mut pivot = k;
        for i in k + 1..n {
            if a[i][k].abs() > a[pivot][k].abs() {
                pivot = i;
            }
        }
        if a[pivot][k].abs() <= f64::EPSILON * n as f64 {
            return Err(format!("singular linear system at pivot {k}"));
        }
        a.swap(k, pivot);
        rhs.swap(k, pivot);
        let (top, rest) = a.split_at_mut(k + 1);
        let (solved, tail) = rhs.split_at_mut(k + 1);
        for (row, b) in rest.iter_mut().zip(tail) {
            let factor = row[k] / top[k][k];
            for (v, p) in row[k + 1..].iter_mut().zip(&top[k][k + 1..]) {
                *v = (-factor).mul_add(*p, *v);
            }
            for (v, p) in b.iter_mut().zip(&solved[k]) {
                *v = (-factor).mul_add(*p, *v);
            }
        }
    }
    for k in (0..n).rev() {
        let (head, solved) = rhs.split_at_mut(k + 1);
        for (gain, x) in a[k][k + 1..].iter().zip(solved) {
            for (v, p) in head[k].iter_mut().zip(x) {
                *v = (-*gain).mul_add(*p, *v);
            }
        }
        for v in &mut head[k] {
            *v /= a[k][k];
        }
    }
    for (row, scale) in rhs.iter_mut().zip(scales) {
        for v in row {
            *v /= scale;
            if !v.is_finite() {
                return Err("non-finite linear solution".into());
            }
        }
    }
    Ok((rhs, det))
}

fn build_state_space(
    spec: &PlantModelSpec,
) -> std::result::Result<(StateSpace, Option<BuckOperatingPoint>), Diagnostic> {
    match spec {
        PlantModelSpec::FirstOrder { gain, tau } => {
            if !gain.is_finite() || !tau.is_finite() {
                return Err(Diagnostic::new(
                    "tuning.non_finite",
                    "First-order plant parameters must be finite",
                ));
            }
            if *tau <= 0.0 {
                return Err(Diagnostic::new(
                    "tuning.invalid_tau",
                    "Time constant tau must be > 0",
                ));
            }
            Ok((StateSpace::from_transfer(&[*gain], &[*tau, 1.0])?, None))
        }
        PlantModelSpec::BuckAverage {
            vin,
            l,
            c,
            r_load,
            switching_hz,
            duty,
        } => {
            if [vin, l, c, r_load, switching_hz, duty]
                .iter()
                .any(|v| !v.is_finite())
            {
                return Err(Diagnostic::new(
                    "tuning.non_finite",
                    "Buck average parameters must be finite",
                ));
            }
            if *vin <= 0.0 || *l <= 0.0 || *c <= 0.0 || *r_load <= 0.0 || *switching_hz <= 0.0 {
                return Err(Diagnostic::new(
                    "tuning.invalid_transfer",
                    "Buck parameters Vin, L, C, R, switchingHz must be > 0",
                ));
            }
            if !(*duty > 0.0 && *duty < 1.0) {
                return Err(Diagnostic::new(
                    "tuning.invalid_transfer",
                    "Buck duty must be strictly in (0, 1)",
                ));
            }
            let voltage_v = duty * vin;
            let current_a = voltage_v / r_load;
            let ripple = duty * vin * (1.0 - duty) / l / switching_hz;
            let valley_current_a = current_a - 0.5 * ripple;
            let ccm = valley_current_a > 4.0 * f64::EPSILON * current_a.abs();
            let op = BuckOperatingPoint {
                ccm,
                duty: *duty,
                vin: *vin,
                r_load: *r_load,
                l: *l,
                c: *c,
                switching_hz: *switching_hz,
                voltage_v,
                current_a,
                valley_current_a,
            };
            let ss = StateSpace {
                a: vec![vec![0.0, -1.0 / l], vec![1.0 / c, -1.0 / (c * r_load)]],
                b: vec![vin / l, 0.0],
                c: vec![0.0, 1.0],
                d: 0.0,
            };
            ss.validate()?;
            Ok((ss, Some(op)))
        }
        PlantModelSpec::TransferFn {
            numerator,
            denominator,
        } => Ok((StateSpace::from_transfer(numerator, denominator)?, None)),
        PlantModelSpec::Pi { kp, ki } => {
            if !kp.is_finite() || !ki.is_finite() {
                return Err(Diagnostic::new(
                    "tuning.non_finite",
                    "PI gains must be finite",
                ));
            }
            let ss = StateSpace {
                a: vec![vec![0.0]],
                b: vec![*ki],
                c: vec![1.0],
                d: *kp,
            };
            ss.validate()?;
            Ok((ss, None))
        }
        PlantModelSpec::Pid {
            kp,
            ki,
            kd,
            filter_rad_s,
        } => {
            if [kp, ki, kd, filter_rad_s].iter().any(|v| !v.is_finite()) {
                return Err(Diagnostic::new(
                    "tuning.non_finite",
                    "PID parameters must be finite",
                ));
            }
            if *filter_rad_s <= 0.0 {
                return Err(Diagnostic::new(
                    "tuning.invalid_tau",
                    "PID derivative filter pole frequency must be > 0",
                ));
            }
            let w = *filter_rad_s;
            let ss = StateSpace {
                a: vec![vec![0.0, 0.0], vec![0.0, -w]],
                b: vec![*ki, w],
                c: vec![1.0, -kd * w],
                d: kp + kd * w,
            };
            ss.validate()?;
            Ok((ss, None))
        }
        PlantModelSpec::StateSpace { a, b, c, d } => {
            let ss = StateSpace {
                a: a.clone(),
                b: b.clone(),
                c: c.clone(),
                d: *d,
            };
            ss.validate()?;
            Ok((ss, None))
        }
    }
}

fn identity(n: usize) -> Vec<Vec<f64>> {
    let mut rows = vec![vec![0.0; n]; n];
    for (i, row) in rows.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    rows
}

fn product(a: &[Vec<f64>], b: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let cols = b.first().map_or(0, Vec::len);
    let mut rows = vec![vec![0.0; cols]; a.len()];
    for (out, row) in rows.iter_mut().zip(a) {
        for (v, rhs) in row.iter().zip(b) {
            for (sum, w) in out.iter_mut().zip(rhs) {
                *sum = v.mul_add(*w, *sum);
            }
        }
    }
    rows
}

fn augmented_exp(mut m: Vec<Vec<f64>>) -> std::result::Result<Vec<Vec<f64>>, Diagnostic> {
    let n = m.len() - 1;
    let mut norm2 = 0.0_f64;
    for row in product(&m, &m).iter().take(n) {
        let sum = row[..n].iter().map(|x| x.abs()).sum::<f64>();
        if !sum.is_finite() {
            return Err(Diagnostic::new(
                "tuning.non_finite",
                "ZOH matrix exponential exceeds numeric range",
            ));
        }
        norm2 = norm2.max(sum);
    }
    let mut squares = 0;
    while norm2 > 1.0 {
        norm2 *= 0.25;
        squares += 1;
    }
    let scale = 0.5_f64.powi(squares);
    for v in m.iter_mut().flatten() {
        *v *= scale;
    }
    let mut result = identity(m.len());
    for k in (1..=20).rev() {
        result = product(&m, &result);
        for (i, row) in result.iter_mut().enumerate() {
            for v in &mut *row {
                *v /= f64::from(k);
            }
            row[i] += 1.0;
        }
    }
    for _ in 0..squares {
        result = product(&result, &result);
    }
    Ok(result)
}

pub fn discretize_state_space(
    model: &StateSpace,
    ts: f64,
    method: DiscretizationMethod,
) -> std::result::Result<StateSpace, Diagnostic> {
    model.validate()?;
    if !ts.is_finite() {
        return Err(Diagnostic::new(
            "tuning.non_finite",
            "Sampling period Ts must be finite",
        ));
    }
    if ts <= 0.0 {
        return Err(Diagnostic::new(
            "tuning.invalid_ts",
            "Sampling period Ts must be > 0",
        ));
    }
    match method {
        DiscretizationMethod::Zoh => {
            let n = model.a.len();
            let mut aug = vec![vec![0.0; n + 1]; n + 1];
            for (i, row) in model.a.iter().enumerate() {
                for (v, a) in aug[i].iter_mut().zip(row) {
                    *v = ts * a;
                }
                aug[i][n] = ts * model.b[i];
            }
            let mut a = augmented_exp(aug)?;
            a.truncate(n);
            let b = a.iter_mut().map(|r| r.remove(n)).collect();
            let s = StateSpace {
                a,
                b,
                c: model.c.clone(),
                d: model.d,
            };
            s.validate()?;
            Ok(s)
        }
        DiscretizationMethod::Tustin { prewarp_rad_s } => {
            let mut h = 0.5 * ts;
            if let Some(w) = prewarp_rad_s {
                if !w.is_finite() {
                    return Err(Diagnostic::new(
                        "tuning.non_finite",
                        "Prewarp frequency must be finite",
                    ));
                }
                if w <= 0.0 || w >= PI / ts {
                    return Err(Diagnostic::new(
                        "tuning.invalid_prewarp",
                        "Prewarp frequency must satisfy 0 < wp < pi/Ts (rad/s)",
                    ));
                }
                let x = w * h;
                h *= x.tan() / x;
            }
            if !h.is_finite() || h == 0.0 {
                return Err(Diagnostic::new(
                    "tuning.invalid_ts",
                    "Unrepresentable Tustin half-step",
                ));
            }
            let n = model.a.len();
            let mut lhs = identity(n);
            let mut rhs = identity(n);
            for i in 0..n {
                for (v, a) in lhs[i].iter_mut().zip(&model.a[i]) {
                    *v -= h * a;
                }
                rhs[i].push(h * model.b[i]);
            }
            let (mut a, _) = solve_dense_with_det(lhs, rhs).map_err(|e| {
                Diagnostic::new("tuning.invalid_transfer", format!("Tustin I-hA: {e}"))
            })?;
            let mut b = Vec::with_capacity(n);
            let mut c = vec![0.0; n];
            let mut d = model.d;
            for (i, row) in a.iter_mut().enumerate() {
                let half_b = row.remove(n);
                d += model.c[i] * half_b;
                b.push(2.0 * half_b);
                for (cj, p) in c.iter_mut().zip(&mut *row) {
                    *cj += model.c[i] * *p;
                    *p *= 2.0;
                }
                row[i] -= 1.0;
            }
            let s = StateSpace { a, b, c, d };
            s.validate()?;
            Ok(s)
        }
    }
}

/// Compute eigenvalues of a square matrix A (exact for n<=2, Francis implicit
/// double-shift Hessenberg QR for n>=3).
pub fn matrix_eigenvalues(a: &[Vec<f64>]) -> Vec<ComplexPole> {
    let n = a.len();
    match n {
        0 => Vec::new(),
        1 => vec![ComplexPole {
            re: a[0][0],
            im: 0.0,
        }],
        2 => {
            let tr = a[0][0] + a[1][1];
            let det = a[0][0] * a[1][1] - a[0][1] * a[1][0];
            let disc = tr * tr - 4.0 * det;
            if disc >= 0.0 {
                let s = disc.sqrt();
                vec![
                    ComplexPole {
                        re: 0.5 * (tr + s),
                        im: 0.0,
                    },
                    ComplexPole {
                        re: 0.5 * (tr - s),
                        im: 0.0,
                    },
                ]
            } else {
                let s = (-disc).sqrt();
                vec![
                    ComplexPole {
                        re: 0.5 * tr,
                        im: 0.5 * s,
                    },
                    ComplexPole {
                        re: 0.5 * tr,
                        im: -0.5 * s,
                    },
                ]
            }
        }
        _ => {
            // Reduce to upper Hessenberg via Householder similarity transformations.
            let mut h = a.to_vec();
            for k in 0..n.saturating_sub(2) {
                let norm_sq: f64 = h[k + 1..].iter().map(|row| row[k] * row[k]).sum();
                let norm = norm_sq.sqrt();
                if norm == 0.0 {
                    continue;
                }
                let alpha = if h[k + 1][k] >= 0.0 { -norm } else { norm };
                let mut v: Vec<f64> = h[k + 1..].iter().map(|row| row[k]).collect();
                v[0] -= alpha;
                let v_norm_sq: f64 = v.iter().map(|x| x * x).sum();
                if v_norm_sq == 0.0 {
                    continue;
                }
                for j in k..n {
                    let dot: f64 = v
                        .iter()
                        .zip(&h[k + 1..])
                        .map(|(&vi, row)| vi * row[j])
                        .sum();
                    let factor = 2.0 * dot / v_norm_sq;
                    for (&vi, row) in v.iter().zip(&mut h[k + 1..]) {
                        row[j] -= factor * vi;
                    }
                }
                for row in &mut h {
                    let dot: f64 = row[k + 1..]
                        .iter()
                        .zip(&v)
                        .map(|(&hij, &vj)| hij * vj)
                        .sum();
                    let factor = 2.0 * dot / v_norm_sq;
                    for (hij, &vj) in row[k + 1..].iter_mut().zip(&v) {
                        *hij -= factor * vj;
                    }
                }
                for row in h.iter_mut().skip(k + 2) {
                    row[k] = 0.0;
                }
            }

            // EISPACK-style Francis implicit double-shift QR iteration.
            let norm: f64 = h.iter().flatten().map(|x| x.abs()).sum();
            let eps = f64::EPSILON;
            let mut poles = Vec::with_capacity(n);
            let mut nn = isize::try_from(n).unwrap() - 1;
            let mut iter = 0usize;
            let mut t = 0.0_f64;

            while nn >= 0 {
                let nnu = nn as usize;
                let mut l = nnu;
                while l > 0 {
                    let s = h[l - 1][l - 1].abs() + h[l][l].abs();
                    let thresh = if s == 0.0 { norm } else { s };
                    if h[l][l - 1].abs() <= eps * thresh {
                        h[l][l - 1] = 0.0;
                        break;
                    }
                    l -= 1;
                }

                if l == nnu {
                    poles.push(ComplexPole {
                        re: h[nnu][nnu] + t,
                        im: 0.0,
                    });
                    nn -= 1;
                    iter = 0;
                    continue;
                }

                let mut x = h[nnu][nnu];
                if l == nnu - 1 {
                    let mut y = h[nnu - 1][nnu - 1];
                    let w = h[nnu][nnu - 1] * h[nnu - 1][nnu];
                    let p = 0.5 * (y - x);
                    let q = p * p + w;
                    let z = q.abs().sqrt();
                    x += t;
                    y += t;
                    let _ = y;
                    if q >= 0.0 {
                        let zz = if p >= 0.0 { p + z } else { p - z };
                        let r1 = x + zz;
                        let r2 = if zz != 0.0 { x - w / zz } else { r1 };
                        poles.push(ComplexPole { re: r1, im: 0.0 });
                        poles.push(ComplexPole { re: r2, im: 0.0 });
                    } else {
                        poles.push(ComplexPole { re: x + p, im: z });
                        poles.push(ComplexPole { re: x + p, im: -z });
                    }
                    nn -= 2;
                    iter = 0;
                    continue;
                }

                if iter >= 120 * n {
                    // Fallback: emit remaining diagonal/2x2 blocks without hanging.
                    while nn >= 0 {
                        let idx = nn as usize;
                        poles.push(ComplexPole {
                            re: h[idx][idx] + t,
                            im: 0.0,
                        });
                        nn -= 1;
                    }
                    break;
                }

                let mut y = h[nnu - 1][nnu - 1];
                let mut w = h[nnu][nnu - 1] * h[nnu - 1][nnu];

                if iter > 0 && iter.is_multiple_of(10) {
                    t += x;
                    for row in h.iter_mut().take(nnu + 1).enumerate() {
                        row.1[row.0] -= x;
                    }
                    let s = h[nnu][nnu - 1].abs() + h[nnu - 1][nnu - 2].abs();
                    x = 0.75 * s;
                    y = 0.75 * s;
                    w = -0.4375 * s * s;
                }

                iter += 1;

                // Look for two consecutive small subdiagonal elements.
                let mut m = nnu - 2;
                let (mut p, mut q, mut r);
                loop {
                    let z = h[m][m];
                    let r_val = x - z;
                    let s_val = y - z;
                    p = (r_val * s_val - w) / h[m + 1][m] + h[m][m + 1];
                    q = h[m + 1][m + 1] - z - r_val - s_val;
                    r = h[m + 2][m + 1];
                    let scale = p.abs() + q.abs() + r.abs();
                    if scale != 0.0 {
                        p /= scale;
                        q /= scale;
                        r /= scale;
                    }
                    if m == l {
                        break;
                    }
                    let lhs = h[m][m - 1].abs() * (q.abs() + r.abs());
                    let rhs =
                        eps * p.abs() * (h[m - 1][m - 1].abs() + z.abs() + h[m + 1][m + 1].abs());
                    if lhs <= rhs {
                        break;
                    }
                    m -= 1;
                }

                for i in m + 2..=nnu {
                    h[i][i - 2] = 0.0;
                    if i != m + 2 {
                        h[i][i - 3] = 0.0;
                    }
                }

                // Double QR bulge chase on rows/cols m..=nnu.
                for k in m..nnu {
                    let not_last = k != nnu - 1;
                    let mut x_scale = 1.0;
                    if k != m {
                        p = h[k][k - 1];
                        q = h[k + 1][k - 1];
                        r = if not_last { h[k + 2][k - 1] } else { 0.0 };
                        x_scale = p.abs() + q.abs() + r.abs();
                        if x_scale == 0.0 {
                            continue;
                        }
                        p /= x_scale;
                        q /= x_scale;
                        r /= x_scale;
                    }
                    let mut s = (p * p + q * q + r * r).sqrt();
                    if p < 0.0 {
                        s = -s;
                    }
                    if s != 0.0 {
                        if k != m {
                            h[k][k - 1] = -s * x_scale;
                        } else if l != m {
                            h[k][k - 1] = -h[k][k - 1];
                        }
                        p += s;
                        let x_h = p / s;
                        let y_h = q / s;
                        let z_h = r / s;
                        q /= p;
                        r /= p;

                        // Row modification.
                        let (r0, rest) = h[k..].split_at_mut(1);
                        let (r1, rest2) = rest.split_at_mut(1);
                        let row0 = &mut r0[0][k..n];
                        let row1 = &mut r1[0][k..n];
                        if not_last {
                            let row2 = &mut rest2[0][k..n];
                            for ((v0, v1), v2) in
                                row0.iter_mut().zip(row1.iter_mut()).zip(row2.iter_mut())
                            {
                                let val = *v0 + q * *v1 + r * *v2;
                                *v2 -= val * z_h;
                                *v1 -= val * y_h;
                                *v0 -= val * x_h;
                            }
                        } else {
                            for (v0, v1) in row0.iter_mut().zip(row1.iter_mut()) {
                                let val = *v0 + q * *v1;
                                *v1 -= val * y_h;
                                *v0 -= val * x_h;
                            }
                        }

                        // Column modification.
                        let i_end = nnu.min(k + 3);
                        for row in h.iter_mut().take(i_end + 1) {
                            let mut val = x_h * row[k] + y_h * row[k + 1];
                            if not_last {
                                val += z_h * row[k + 2];
                                row[k + 2] -= val * r;
                            }
                            row[k + 1] -= val * q;
                            row[k] -= val;
                        }
                    }
                }
            }
            poles
        }
    }
}

fn eval_response(model: &StateSpace, re: f64, im: f64) -> std::result::Result<(f64, f64), String> {
    let n = model.b.len();
    if n == 0 {
        return Ok((model.d, 0.0));
    }
    let mut lhs = vec![vec![0.0; 2 * n]; 2 * n];
    let mut rhs = vec![vec![0.0]; 2 * n];
    for (i, row) in model.a.iter().enumerate() {
        for (j, &a) in row.iter().enumerate() {
            let entry = if i == j { re - a } else { -a };
            lhs[i][j] = entry;
            lhs[i + n][j + n] = entry;
        }
        lhs[i][i + n] = -im;
        lhs[i + n][i] = im;
        rhs[i][0] = model.b[i];
    }
    let (x, _) = solve_dense_with_det(lhs, rhs)?;
    let (mut real, mut imag) = (model.d, 0.0);
    for (i, c) in model.c.iter().enumerate() {
        real += c * x[i][0];
        imag += c * x[i + n][0];
    }
    Ok((real, imag))
}

fn compute_margins(points: &[BodePoint]) -> StabilityMargins {
    let mut margins = StabilityMargins::default();
    let valid: Vec<&BodePoint> = points
        .iter()
        .filter(|p| p.valid && p.omega_rad_s > 0.0)
        .collect();
    for w in valid.windows(2) {
        let (a, b) = (w[0], w[1]);
        if margins.gain_crossover_rad_s.is_none()
            && ((a.gain_db >= 0.0 && b.gain_db <= 0.0) || (a.gain_db <= 0.0 && b.gain_db >= 0.0))
            && a.gain_db != b.gain_db
        {
            let frac = (0.0 - a.gain_db) / (b.gain_db - a.gain_db);
            let log_w = a.omega_rad_s.ln() + frac * (b.omega_rad_s.ln() - a.omega_rad_s.ln());
            let phase = a.phase_deg + frac * (b.phase_deg - a.phase_deg);
            margins.gain_crossover_rad_s = Some(log_w.exp());
            margins.phase_margin_deg = Some(180.0 + phase);
        }
        if margins.phase_crossover_rad_s.is_none()
            && ((a.phase_deg >= -180.0 && b.phase_deg <= -180.0)
                || (a.phase_deg <= -180.0 && b.phase_deg >= -180.0))
            && a.phase_deg != b.phase_deg
        {
            let frac = (-180.0 - a.phase_deg) / (b.phase_deg - a.phase_deg);
            let log_w = a.omega_rad_s.ln() + frac * (b.omega_rad_s.ln() - a.omega_rad_s.ln());
            let gain = a.gain_db + frac * (b.gain_db - a.gain_db);
            margins.phase_crossover_rad_s = Some(log_w.exp());
            margins.gain_margin_db = Some(-gain);
        }
    }
    margins
}

fn sweep_bode(
    model: &StateSpace,
    sampling: Option<(f64, DiscretizationMethod)>,
    grid: &[f64],
    timing: TimingConfig,
) -> std::result::Result<BodeCurveResult, Diagnostic> {
    let (ts, method) = sampling.unzip();
    let hold = timing.hold.seconds();
    if hold.is_some_and(|t| !t.is_finite() || t <= 0.0) {
        return Err(Diagnostic::new(
            "tuning.invalid_ts",
            "Bode hold period must be finite and positive",
        ));
    }
    if method == Some(DiscretizationMethod::Zoh)
        && matches!(timing.hold, TimingTerm::Equivalent { .. })
    {
        return Err(Diagnostic::new(
            "tuning.invalid_timing",
            "ZOH discretization already accounts for the input hold",
        ));
    }
    for (name, term) in [
        ("computation", timing.computation),
        ("PWM update", timing.pwm_update),
    ] {
        if term.seconds().is_some_and(|t| !t.is_finite() || t < 0.0) {
            return Err(Diagnostic::new(
                "tuning.invalid_timing",
                format!("Bode {name} delay must be finite and nonnegative"),
            ));
        }
    }
    let nyquist = ts.into_iter().chain(hold).reduce(f64::max).map(|t| PI / t);
    let mut points = Vec::with_capacity(grid.len());
    let mut last_phase: Option<f64> = None;

    for &omega in grid {
        if !omega.is_finite() {
            return Err(Diagnostic::new(
                "tuning.non_finite",
                "Frequency grid must contain only finite numbers",
            ));
        }
        if omega < 0.0 {
            return Err(Diagnostic::new(
                "tuning.invalid_frequency",
                "Frequency grid must be nonnegative",
            ));
        }
        if let Some(limit) = nyquist
            && omega >= limit
        {
            points.push(BodePoint {
                omega_rad_s: omega,
                gain_db: 0.0,
                phase_deg: 0.0,
                valid: false,
                reason: Some("above_nyquist".into()),
            });
            continue;
        }
        let (im, re) = ts.map_or((omega, 0.0), |t| (omega * t).sin_cos());
        let Ok((real, imag)) = eval_response(model, re, im) else {
            points.push(BodePoint {
                omega_rad_s: omega,
                gain_db: 0.0,
                phase_deg: 0.0,
                valid: false,
                reason: Some("pole_or_singular".into()),
            });
            continue;
        };
        let mag = real.hypot(imag);
        if !mag.is_finite() || mag == 0.0 {
            points.push(BodePoint {
                omega_rad_s: omega,
                gain_db: 0.0,
                phase_deg: 0.0,
                valid: false,
                reason: Some("zero_magnitude".into()),
            });
            continue;
        }
        let mut phase = imag.atan2(real);
        if let Some(last) = last_phase {
            phase += TAU * ((last - phase) / TAU).round();
        }
        last_phase = Some(phase);

        let half = omega * timing.hold.applied() / 2.0;
        let sinc = if half == 0.0 { 1.0 } else { half.sin() / half };
        let gain_db = 20.0 * (mag.log10() + sinc.log10());
        let phase_deg = (phase
            - half
            - omega * timing.computation.applied()
            - omega * timing.pwm_update.applied())
        .to_degrees();
        if !gain_db.is_finite() || !phase_deg.is_finite() {
            points.push(BodePoint {
                omega_rad_s: omega,
                gain_db: 0.0,
                phase_deg: 0.0,
                valid: false,
                reason: Some("non_finite_correction".into()),
            });
            continue;
        }
        points.push(BodePoint {
            omega_rad_s: omega,
            gain_db,
            phase_deg,
            valid: true,
            reason: None,
        });
    }

    let margins = compute_margins(&points);
    Ok(BodeCurveResult {
        points,
        ts,
        method,
        nyquist_rad_s: nyquist,
        margins,
    })
}

fn default_omega_grid() -> Vec<f64> {
    let n = 121;
    (0..n)
        .map(|i| 10.0_f64.powf(6.0 * (i as f64) / ((n - 1) as f64)))
        .collect()
}

pub fn analyze_multirate(
    req: &MultirateRequest,
) -> std::result::Result<MultirateResult, Diagnostic> {
    if !req.window_s.is_finite() {
        return Err(Diagnostic::new(
            "tuning.non_finite",
            "Multirate windowS must be finite",
        ));
    }
    if req.window_s <= 0.0 {
        return Err(Diagnostic::new(
            "tuning.invalid_ts",
            "Multirate windowS must be > 0",
        ));
    }
    let mut rates = Vec::with_capacity(req.rates.len());
    for r in &req.rates {
        if !r.period_s.is_finite() || !r.phase_s.is_finite() {
            return Err(Diagnostic::new(
                "tuning.non_finite",
                format!("Rate '{}' period/phase must be finite", r.id),
            ));
        }
        if r.period_s <= 0.0 {
            return Err(Diagnostic::new(
                "tuning.invalid_ts",
                format!("Rate '{}' period must be > 0", r.id),
            ));
        }
        if r.phase_s < 0.0 {
            return Err(Diagnostic::new(
                "tuning.invalid_ts",
                format!("Rate '{}' phase must be >= 0", r.id),
            ));
        }
        let trigger_count = if r.phase_s >= req.window_s {
            0
        } else {
            let ratio = (req.window_s - r.phase_s) / r.period_s;
            let rounded = ratio.round();
            let exact = if (ratio - rounded).abs() <= 1e-12 * ratio.max(1.0) {
                rounded
            } else {
                ratio.ceil()
            };
            exact.max(0.0) as u64
        };
        rates.push(RateTriggerResult {
            id: r.id.clone(),
            period_s: r.period_s,
            frequency_hz: 1.0 / r.period_s,
            trigger_count,
        });
    }
    Ok(MultirateResult {
        window_s: req.window_s,
        rates,
    })
}

pub fn solve_algebraic_loop(
    equations: &[AlgebraicEquationSpec],
) -> std::result::Result<AlgebraicLoopResult, Diagnostic> {
    if equations.is_empty() {
        return Ok(AlgebraicLoopResult {
            solved: true,
            ..Default::default()
        });
    }

    let n = equations.len();
    let mut ids = BTreeMap::new();
    for (i, eq) in equations.iter().enumerate() {
        if eq.id.trim().is_empty() {
            return Err(Diagnostic::new(
                "control.algebraic_invalid",
                "Algebraic node ID cannot be empty",
            ));
        }
        if ids.insert(eq.id.as_str(), i).is_some() {
            return Err(Diagnostic::new(
                "control.algebraic_invalid",
                format!("Duplicate algebraic node '{}'", eq.id),
            ));
        }
    }

    let mut deps_of: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    let mut consumers: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut inputs: Vec<Vec<usize>> = vec![Vec::new(); n];

    for (i, eq) in equations.iter().enumerate() {
        if !eq.bias.is_finite() {
            return Err(Diagnostic::new(
                "tuning.non_finite",
                format!("Non-finite bias on '{}'", eq.id),
            ));
        }
        match eq.kind.as_str() {
            "affine" => {
                for (dep, &gain) in &eq.terms {
                    if !gain.is_finite() {
                        return Err(Diagnostic::new(
                            "tuning.non_finite",
                            format!("Non-finite gain from '{dep}' to '{}'", eq.id),
                        ));
                    }
                    if gain == 0.0 {
                        continue;
                    }
                    let &j = ids.get(dep.as_str()).ok_or_else(|| {
                        Diagnostic::new(
                            "control.algebraic_invalid",
                            format!("Unknown dependency '{dep}' on '{}'", eq.id),
                        )
                    })?;
                    deps_of[i].push((j, gain));
                    consumers[j].push(i);
                    inputs[i].push(j);
                }
            }
            "nonlinear" | "isr" => {
                for dep in &eq.direct_inputs {
                    let &j = ids.get(dep.as_str()).ok_or_else(|| {
                        Diagnostic::new(
                            "control.algebraic_invalid",
                            format!("Unknown dependency '{dep}' on '{}'", eq.id),
                        )
                    })?;
                    consumers[j].push(i);
                    inputs[i].push(j);
                }
            }
            other => {
                return Err(Diagnostic::new(
                    "control.algebraic_invalid",
                    format!("Unsupported algebraic node kind '{other}'"),
                ));
            }
        }
    }

    // Iterative Kosaraju SCC.
    let mut seen = vec![false; n];
    let mut order = Vec::with_capacity(n);
    let mut dfs_stack = Vec::new();
    for &root in ids.values() {
        if seen[root] {
            continue;
        }
        seen[root] = true;
        dfs_stack.push((root, 0usize));
        while let Some((v, idx)) = dfs_stack.last_mut() {
            if *idx < consumers[*v].len() {
                let w = consumers[*v][*idx];
                *idx += 1;
                if !seen[w] {
                    seen[w] = true;
                    dfs_stack.push((w, 0));
                }
            } else {
                order.push(*v);
                dfs_stack.pop();
            }
        }
    }

    let mut group_of = vec![n; n];
    let mut parent = vec![0usize; n];
    let mut groups: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
    for &root in order.iter().rev() {
        if group_of[root] != n {
            continue;
        }
        let g = groups.len();
        group_of[root] = g;
        let mut stack = vec![root];
        let mut members = vec![root];
        while let Some(v) = stack.pop() {
            for &w in &inputs[v] {
                if group_of[w] == n {
                    group_of[w] = g;
                    parent[w] = v;
                    stack.push(w);
                    members.push(w);
                }
            }
        }
        members.sort_by(|&a, &b| equations[a].id.cmp(&equations[b].id));
        let mut cycle = Vec::new();
        if let Some(&start) = consumers[root].iter().find(|&&w| group_of[w] == g) {
            cycle.push(root);
            let mut w = start;
            while w != root {
                cycle.push(w);
                w = parent[w];
            }
            cycle.push(root);
        }
        groups.push((members, cycle));
    }

    let format_cycle = |cycle: &[usize]| -> String {
        cycle
            .iter()
            .map(|&idx| equations[idx].id.as_str())
            .collect::<Vec<_>>()
            .join(" -> ")
    };

    let find_cycle_through = |members: &[usize], target: usize| -> String {
        let member_set: BTreeSet<usize> = members.iter().copied().collect();
        let mut succ = BTreeMap::new();
        let mut q = VecDeque::from([target]);
        while let Some(cur) = q.pop_front() {
            for &dep in &inputs[cur] {
                if !member_set.contains(&dep) {
                    continue;
                }
                if dep == target {
                    let mut path = vec![target, cur];
                    let mut p = cur;
                    while p != target {
                        p = succ[&p];
                        path.push(p);
                    }
                    return format_cycle(&path);
                }
                if let std::collections::btree_map::Entry::Vacant(e) = succ.entry(dep) {
                    e.insert(cur);
                    q.push_back(dep);
                }
            }
        }
        format_cycle(&[target, target])
    };

    // Topological order of condensed SCCs.
    let g_count = groups.len();
    let mut pending = vec![0usize; g_count];
    for i in 0..n {
        for &j in &inputs[i] {
            if group_of[j] != group_of[i] {
                pending[group_of[i]] += 1;
            }
        }
    }
    let mut ready = BTreeSet::new();
    for (g, (members, _)) in groups.iter().enumerate() {
        if pending[g] == 0 {
            ready.insert((equations[members[0]].id.as_str(), g));
        }
    }

    let mut topo_groups = Vec::with_capacity(g_count);
    while let Some((_, g)) = ready.pop_first() {
        topo_groups.push(g);
        for &i in &groups[g].0 {
            for &j in &consumers[i] {
                let ng = group_of[j];
                if ng != g {
                    pending[ng] -= 1;
                    if pending[ng] == 0 {
                        ready.insert((equations[groups[ng].0[0]].id.as_str(), ng));
                    }
                }
            }
        }
    }

    // Check forbidden loops first.
    let mut cycle_paths = Vec::new();
    for &g in &topo_groups {
        let (members, cycle) = &groups[g];
        if cycle.is_empty() {
            continue;
        }
        let path = format_cycle(cycle);
        cycle_paths.push(path);
        for &idx in members {
            match equations[idx].kind.as_str() {
                "isr" => {
                    let specific = if cycle.contains(&idx) {
                        format_cycle(cycle)
                    } else {
                        find_cycle_through(members, idx)
                    };
                    return Err(Diagnostic::new(
                        "control.algebraic_isr",
                        format!("Algebraic feedback loop crosses ISR block: {specific}"),
                    ));
                }
                "nonlinear" => {
                    let specific = if cycle.contains(&idx) {
                        format_cycle(cycle)
                    } else {
                        find_cycle_through(members, idx)
                    };
                    return Err(Diagnostic::new(
                        "control.algebraic_nonlinear",
                        format!("Algebraic feedback loop crosses nonlinear block: {specific}"),
                    ));
                }
                _ => {}
            }
        }
    }

    let mut values: BTreeMap<String, f64> = BTreeMap::new();
    for &g in &topo_groups {
        let (members, cycle) = &groups[g];
        let cyclic = !cycle.is_empty();
        let m = members.len();
        let mut a = if cyclic {
            vec![vec![0.0; m]; m]
        } else {
            Vec::new()
        };
        let mut rhs = Vec::with_capacity(m);
        for (row, &i) in members.iter().enumerate() {
            let eq = &equations[i];
            if eq.kind != "affine" {
                return Err(Diagnostic::new(
                    "control.algebraic_invalid",
                    format!("Non-affine node '{}' requires external value", eq.id),
                ));
            }
            if cyclic {
                a[row][row] = 1.0;
            }
            let mut r = eq.bias;
            for &(dep_idx, gain) in &deps_of[i] {
                if let Some(&val) = values.get(&equations[dep_idx].id) {
                    r = gain.mul_add(val, r);
                } else {
                    let col = members.binary_search(&dep_idx).expect("local SCC member");
                    a[row][col] -= gain;
                }
            }
            if !r.is_finite() {
                return Err(Diagnostic::new(
                    "tuning.non_finite",
                    format!("Non-finite RHS at '{}'", eq.id),
                ));
            }
            if cyclic {
                rhs.push(vec![r]);
            } else {
                values.insert(eq.id.clone(), r);
            }
        }
        if cyclic {
            let path = format_cycle(cycle);
            let (sol, det) = solve_dense_with_det(a, rhs).map_err(|e| {
                Diagnostic::new(
                    "control.algebraic_singular",
                    format!("Singular algebraic loop ({e}): {path}"),
                )
            })?;
            if det.abs() < 1e-12 {
                return Err(Diagnostic::new(
                    "control.algebraic_singular",
                    format!(
                        "Singular algebraic loop (|det(I-F)| = {:.3e} < 1e-12): {path}",
                        det.abs()
                    ),
                ));
            }
            for (&i, row) in members.iter().zip(sol) {
                values.insert(equations[i].id.clone(), row[0]);
            }
        }
    }

    Ok(AlgebraicLoopResult {
        solved: true,
        has_cycle: !cycle_paths.is_empty(),
        cycle_paths,
        values,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasBlockSpec {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub direct_inputs: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasEdgeSpec {
    pub from: String,
    pub to: String,
    #[serde(default = "default_one")]
    pub gain: f64,
}

fn default_one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ControlCanvasSubgraph {
    pub blocks: Vec<CanvasBlockSpec>,
    pub edges: Vec<CanvasEdgeSpec>,
    pub ts: Option<f64>,
    pub method: Option<DiscretizationMethod>,
    pub omega_rad_s: Vec<f64>,
    pub timing: TimingConfig,
    pub multirate: Option<MultirateRequest>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledControlCanvas {
    pub request: TuningAnalyzeRequest,
    pub direct_inputs: BTreeMap<String, Vec<String>>,
}

fn transfer_feedthrough_gain(block: &CanvasBlockSpec) -> Option<f64> {
    let num: Vec<f64> = block.params["numerator"]
        .as_array()?
        .iter()
        .filter_map(|v| v.as_f64())
        .collect();
    let den: Vec<f64> = block.params["denominator"]
        .as_array()?
        .iter()
        .filter_map(|v| v.as_f64())
        .collect();
    let n_start = num.iter().position(|&v| v != 0.0)?;
    let num = &num[n_start..];
    if den.is_empty() || den[0] == 0.0 || num.len() != den.len() {
        return None;
    }
    let d = num[0] / den[0];
    if d.is_finite() && d != 0.0 {
        Some(d)
    } else {
        None
    }
}

fn block_has_direct_feedthrough(block: &CanvasBlockSpec) -> bool {
    if let Some(di) = &block.direct_inputs {
        return !di.is_empty();
    }
    match block.kind.as_str() {
        "UnitDelay" | "Hold" | "BuckAveragePlant" => false,
        "Gain" | "Sum" | "Nonlinear" | "Isr" => true,
        "PI" => block.params["kp"].as_f64().unwrap_or(1.0) != 0.0,
        "PID" => {
            let kp = block.params["kp"].as_f64().unwrap_or(1.0);
            let kd = block.params["kd"].as_f64().unwrap_or(0.0);
            let w = block.params["filterRadS"].as_f64().unwrap_or(1000.0);
            (kp + kd * w) != 0.0
        }
        "TransferFn" => transfer_feedthrough_gain(block).is_some(),
        "StateSpace" => block.params["d"].as_f64().unwrap_or(0.0) != 0.0,
        _ => false,
    }
}

/// Compile a control canvas subgraph into a `TuningAnalyzeRequest` plus derived
/// `directInputs` map (where explicit `UnitDelay` breaks instantaneous cycles).
pub fn compile_control_canvas(
    subgraph: &ControlCanvasSubgraph,
) -> std::result::Result<CompiledControlCanvas, Diagnostic> {
    let mut incoming: BTreeMap<&str, Vec<(&str, f64)>> = BTreeMap::new();
    for edge in &subgraph.edges {
        if !edge.gain.is_finite() {
            return Err(Diagnostic::new(
                "tuning.non_finite",
                format!("Non-finite edge gain from '{}' to '{}'", edge.from, edge.to),
            ));
        }
        incoming
            .entry(edge.to.as_str())
            .or_default()
            .push((edge.from.as_str(), edge.gain));
    }

    let mut direct_inputs = BTreeMap::new();
    let mut algebraic_loop = Vec::new();
    let mut plant: Option<PlantModelSpec> = None;
    let mut controller: Option<PlantModelSpec> = None;

    for block in &subgraph.blocks {
        let inc = incoming.get(block.id.as_str()).cloned().unwrap_or_default();
        let has_feedthrough = block_has_direct_feedthrough(block);
        let di: Vec<String> = if has_feedthrough {
            if let Some(explicit) = &block.direct_inputs {
                explicit.clone()
            } else {
                inc.iter().map(|(src, _)| (*src).to_owned()).collect()
            }
        } else {
            Vec::new()
        };
        direct_inputs.insert(block.id.clone(), di.clone());

        let bias = block.params["bias"].as_f64().unwrap_or(0.0);
        match block.kind.as_str() {
            "Isr" => algebraic_loop.push(AlgebraicEquationSpec {
                id: block.id.clone(),
                kind: "isr".into(),
                bias,
                terms: BTreeMap::new(),
                direct_inputs: di,
            }),
            "Nonlinear" => algebraic_loop.push(AlgebraicEquationSpec {
                id: block.id.clone(),
                kind: "nonlinear".into(),
                bias,
                terms: BTreeMap::new(),
                direct_inputs: di,
            }),
            _ => {
                let mut terms = BTreeMap::new();
                if has_feedthrough {
                    let block_gain = match block.kind.as_str() {
                        "Gain" => block.params["gain"].as_f64().unwrap_or(1.0),
                        "PI" => block.params["kp"].as_f64().unwrap_or(1.0),
                        "PID" => {
                            let kp = block.params["kp"].as_f64().unwrap_or(1.0);
                            let kd = block.params["kd"].as_f64().unwrap_or(0.0);
                            let w = block.params["filterRadS"].as_f64().unwrap_or(1000.0);
                            kp + kd * w
                        }
                        "TransferFn" => transfer_feedthrough_gain(block).unwrap_or(0.0),
                        "StateSpace" => block.params["d"].as_f64().unwrap_or(0.0),
                        _ => 1.0,
                    };
                    for (src, edge_gain) in inc {
                        if di.iter().any(|s| s == src) {
                            *terms.entry(src.to_owned()).or_insert(0.0) += block_gain * edge_gain;
                        }
                    }
                }
                algebraic_loop.push(AlgebraicEquationSpec {
                    id: block.id.clone(),
                    kind: "affine".into(),
                    bias,
                    terms,
                    direct_inputs: Vec::new(),
                });
            }
        }

        match block.kind.as_str() {
            "BuckAveragePlant" => {
                plant = Some(PlantModelSpec::BuckAverage {
                    vin: block.params["vin"].as_f64().unwrap_or(24.0),
                    l: block.params["l"].as_f64().unwrap_or(100e-6),
                    c: block.params["c"].as_f64().unwrap_or(220e-6),
                    r_load: block.params["rLoad"].as_f64().unwrap_or(12.0),
                    switching_hz: block.params["switchingHz"].as_f64().unwrap_or(100_000.0),
                    duty: block.params["duty"].as_f64().unwrap_or(0.5),
                });
            }
            "TransferFn" => {
                let num: Vec<f64> = block.params["numerator"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_f64()).collect())
                    .unwrap_or_default();
                let den: Vec<f64> = block.params["denominator"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_f64()).collect())
                    .unwrap_or_default();
                let spec = PlantModelSpec::TransferFn {
                    numerator: num,
                    denominator: den,
                };
                if plant.is_none() {
                    plant = Some(spec);
                }
            }
            "PI" => {
                controller = Some(PlantModelSpec::Pi {
                    kp: block.params["kp"].as_f64().unwrap_or(0.01),
                    ki: block.params["ki"].as_f64().unwrap_or(10.0),
                });
            }
            "PID" => {
                controller = Some(PlantModelSpec::Pid {
                    kp: block.params["kp"].as_f64().unwrap_or(0.01),
                    ki: block.params["ki"].as_f64().unwrap_or(10.0),
                    kd: block.params["kd"].as_f64().unwrap_or(0.0),
                    filter_rad_s: block.params["filterRadS"].as_f64().unwrap_or(1000.0),
                });
            }
            _ => {}
        }
    }

    Ok(CompiledControlCanvas {
        request: TuningAnalyzeRequest {
            plant,
            controller,
            ts: subgraph.ts,
            method: subgraph.method,
            omega_rad_s: subgraph.omega_rad_s.clone(),
            timing: subgraph.timing,
            multirate: subgraph.multirate.clone(),
            algebraic_loop,
        },
        direct_inputs,
    })
}

/// Execute complete L0 continuous/discrete/Bode/margins/multirate/algebraic-loop analysis.
pub fn analyze_tuning(req: &TuningAnalyzeRequest) -> TuningAnalyzeResult {
    let mut result = TuningAnalyzeResult::default();
    let grid = if req.omega_rad_s.is_empty() {
        default_omega_grid()
    } else {
        req.omega_rad_s.clone()
    };

    if !req.algebraic_loop.is_empty() {
        match solve_algebraic_loop(&req.algebraic_loop) {
            Ok(loop_res) => result.algebraic_loop = Some(loop_res),
            Err(diag) => {
                result.algebraic_loop = Some(AlgebraicLoopResult {
                    solved: false,
                    has_cycle: true,
                    cycle_paths: vec![diag.message.clone()],
                    values: BTreeMap::new(),
                });
                result.diagnostics.push(diag);
            }
        }
    }

    if let Some(mr) = &req.multirate {
        match analyze_multirate(mr) {
            Ok(mr_res) => result.multirate = Some(mr_res),
            Err(diag) => result.diagnostics.push(diag),
        }
    }

    let combined_ss = match (&req.plant, &req.controller) {
        (Some(p), Some(c)) => match (build_state_space(p), build_state_space(c)) {
            (Ok((ps, op)), Ok((cs, _))) => {
                result.buck_operating_point = op;
                match cs.series(&ps) {
                    Ok(comb) => Some(comb),
                    Err(d) => {
                        result.diagnostics.push(d);
                        None
                    }
                }
            }
            (Err(d), _) | (_, Err(d)) => {
                result.diagnostics.push(d);
                None
            }
        },
        (Some(p), None) => match build_state_space(p) {
            Ok((ps, op)) => {
                result.buck_operating_point = op;
                Some(ps)
            }
            Err(d) => {
                result.diagnostics.push(d);
                None
            }
        },
        (None, Some(c)) => match build_state_space(c) {
            Ok((cs, _)) => Some(cs),
            Err(d) => {
                result.diagnostics.push(d);
                None
            }
        },
        (None, None) => None,
    };

    if let Some(ss) = combined_ss {
        match sweep_bode(&ss, None, &grid, req.timing) {
            Ok(curve) => {
                result.margins.continuous = Some(curve.margins.clone());
                result.continuous = Some(curve);
            }
            Err(d) => result.diagnostics.push(d),
        }

        if let Some(ts) = req.ts {
            let method = req.method.unwrap_or(DiscretizationMethod::Zoh);
            match discretize_state_space(&ss, ts, method) {
                Ok(disc_ss) => {
                    result.discrete_poles = matrix_eigenvalues(&disc_ss.a);
                    match sweep_bode(&disc_ss, Some((ts, method)), &grid, req.timing) {
                        Ok(curve) => {
                            result.margins.discrete = Some(curve.margins.clone());
                            result.discrete = Some(curve);
                        }
                        Err(d) => result.diagnostics.push(d),
                    }
                }
                Err(d) => result.diagnostics.push(d),
            }
        }
    }

    result.ok = result.diagnostics.is_empty();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn v07_first_order_bode_zoh_pole_and_prewarped_tustin() {
        let ts = 0.001;
        let req = TuningAnalyzeRequest {
            plant: Some(PlantModelSpec::FirstOrder {
                gain: 1.0,
                tau: 0.001,
            }),
            ts: Some(ts),
            method: Some(DiscretizationMethod::Zoh),
            omega_rad_s: vec![1.0, 1000.0, 4000.0],
            ..Default::default()
        };
        let res = analyze_tuning(&req);
        assert!(res.ok, "{:?}", res.diagnostics);

        let cont = res.continuous.unwrap();
        let p_1000 = cont
            .points
            .iter()
            .find(|p| p.omega_rad_s == 1000.0)
            .unwrap();
        assert!(p_1000.valid);
        assert!((p_1000.gain_db + 3.0103).abs() < 0.01);
        assert!((p_1000.phase_deg + 45.0).abs() < 0.1);

        let expected_pole = (-ts / 0.001_f64).exp();
        assert_eq!(res.discrete_poles.len(), 1);
        assert!((res.discrete_poles[0].re - expected_pole).abs() < 1e-12);
        assert_eq!(res.discrete_poles[0].im, 0.0);

        let disc = res.discrete.unwrap();
        assert!(disc.points[1].valid);
        assert!(!disc.points[2].valid);
        assert_eq!(disc.points[2].reason.as_deref(), Some("above_nyquist"));

        // Pre-warped Tustin matches continuous exactly at wp = 1000 rad/s.
        let req_tustin = TuningAnalyzeRequest {
            method: Some(DiscretizationMethod::Tustin {
                prewarp_rad_s: Some(1000.0),
            }),
            ..req
        };
        let res_t = analyze_tuning(&req_tustin);
        assert!(res_t.ok);
        let tp = &res_t.discrete.unwrap().points[1];
        assert!((tp.gain_db - p_1000.gain_db).abs() < 1e-9);
        assert!((tp.phase_deg - p_1000.phase_deg).abs() < 1e-9);
    }

    #[test]
    fn multirate_100khz_and_5khz_on_1ms() {
        let res = analyze_multirate(&MultirateRequest {
            window_s: 0.001,
            rates: vec![
                RateSpec {
                    id: "inner".into(),
                    period_s: 1e-5,
                    phase_s: 0.0,
                },
                RateSpec {
                    id: "outer".into(),
                    period_s: 2e-4,
                    phase_s: 0.0,
                },
            ],
        })
        .unwrap();
        assert_eq!(res.rates[0].trigger_count, 100);
        assert_eq!(res.rates[1].trigger_count, 5);
    }

    #[test]
    fn algebraic_loop_linear_singular_and_isr() {
        // y1 = 1 + 0.5*y2, y2 = 0.2*y1 -> [10/9, 2/9]
        let solved = solve_algebraic_loop(&[
            AlgebraicEquationSpec {
                id: "y1".into(),
                kind: "affine".into(),
                bias: 1.0,
                terms: BTreeMap::from([("y2".into(), 0.5)]),
                direct_inputs: vec![],
            },
            AlgebraicEquationSpec {
                id: "y2".into(),
                kind: "affine".into(),
                bias: 0.0,
                terms: BTreeMap::from([("y1".into(), 0.2)]),
                direct_inputs: vec![],
            },
        ])
        .unwrap();
        assert!((solved.values["y1"] - 10.0 / 9.0).abs() < 1e-12);
        assert!((solved.values["y2"] - 2.0 / 9.0).abs() < 1e-12);

        // Singular loop
        let err_sing = solve_algebraic_loop(&[
            AlgebraicEquationSpec {
                id: "a".into(),
                kind: "affine".into(),
                bias: 1.0,
                terms: BTreeMap::from([("b".into(), 0.5)]),
                direct_inputs: vec![],
            },
            AlgebraicEquationSpec {
                id: "b".into(),
                kind: "affine".into(),
                bias: 0.0,
                terms: BTreeMap::from([("a".into(), 2.0)]),
                direct_inputs: vec![],
            },
        ])
        .unwrap_err();
        assert_eq!(err_sing.code, "control.algebraic_singular");
        assert!(err_sing.message.contains("->"));

        // ISR loop
        let err_isr = solve_algebraic_loop(&[
            AlgebraicEquationSpec {
                id: "isr_blk".into(),
                kind: "isr".into(),
                bias: 0.0,
                terms: BTreeMap::new(),
                direct_inputs: vec!["g1".into()],
            },
            AlgebraicEquationSpec {
                id: "g1".into(),
                kind: "affine".into(),
                bias: 0.0,
                terms: BTreeMap::from([("isr_blk".into(), 1.0)]),
                direct_inputs: vec![],
            },
        ])
        .unwrap_err();
        assert_eq!(err_isr.code, "control.algebraic_isr");
        assert!(err_isr.message.contains("isr_blk"));
        assert!(err_isr.message.contains("g1"));
    }

    #[test]
    fn unit_delay_breaks_canvas_loop_and_degenerate_inputs_diagnose_cleanly() {
        let compiled = compile_control_canvas(&ControlCanvasSubgraph {
            blocks: vec![
                CanvasBlockSpec {
                    id: "sum".into(),
                    kind: "Sum".into(),
                    params: json!({"bias": 1.0}),
                    direct_inputs: None,
                },
                CanvasBlockSpec {
                    id: "delay".into(),
                    kind: "UnitDelay".into(),
                    params: json!({}),
                    direct_inputs: None,
                },
            ],
            edges: vec![
                CanvasEdgeSpec {
                    from: "delay".into(),
                    to: "sum".into(),
                    gain: 1.0,
                },
                CanvasEdgeSpec {
                    from: "sum".into(),
                    to: "delay".into(),
                    gain: 1.0,
                },
            ],
            ..Default::default()
        })
        .unwrap();
        assert!(compiled.direct_inputs["delay"].is_empty());
        let res = analyze_tuning(&compiled.request);
        assert!(res.ok);

        for (req, code) in [
            (
                TuningAnalyzeRequest {
                    plant: Some(PlantModelSpec::FirstOrder {
                        gain: 1.0,
                        tau: 0.0,
                    }),
                    ..Default::default()
                },
                "tuning.invalid_tau",
            ),
            (
                TuningAnalyzeRequest {
                    plant: Some(PlantModelSpec::FirstOrder {
                        gain: 1.0,
                        tau: 0.001,
                    }),
                    ts: Some(-0.001),
                    ..Default::default()
                },
                "tuning.invalid_ts",
            ),
            (
                TuningAnalyzeRequest {
                    plant: Some(PlantModelSpec::TransferFn {
                        numerator: vec![1.0],
                        denominator: vec![0.0, 1.0],
                    }),
                    ..Default::default()
                },
                "tuning.invalid_transfer",
            ),
            (
                TuningAnalyzeRequest {
                    plant: Some(PlantModelSpec::FirstOrder {
                        gain: f64::NAN,
                        tau: 0.001,
                    }),
                    ..Default::default()
                },
                "tuning.non_finite",
            ),
            (
                TuningAnalyzeRequest {
                    plant: Some(PlantModelSpec::FirstOrder {
                        gain: 1.0,
                        tau: 0.001,
                    }),
                    ts: Some(0.001),
                    method: Some(DiscretizationMethod::Tustin {
                        prewarp_rad_s: Some(4000.0),
                    }),
                    ..Default::default()
                },
                "tuning.invalid_prewarp",
            ),
        ] {
            let r = analyze_tuning(&req);
            assert!(!r.ok);
            assert_eq!(r.diagnostics[0].code, code, "{:?}", r.diagnostics);
        }
    }

    #[test]
    fn camel_case_serde_and_fourth_order_francis_qr() {
        let req_json = json!({
            "plant": {
                "kind": "buckAverage",
                "vin": 24.0,
                "l": 100e-6,
                "c": 220e-6,
                "rLoad": 12.0,
                "switchingHz": 100000.0,
                "duty": 0.5
            },
            "controller": {
                "kind": "pid",
                "kp": 0.02,
                "ki": 10.0,
                "kd": 0.0001,
                "filterRadS": 2000.0
            },
            "ts": 1e-5,
            "method": { "kind": "tustin", "prewarpRadS": 1000.0 }
        });
        let req: TuningAnalyzeRequest = serde_json::from_value(req_json).unwrap();
        let res = analyze_tuning(&req);
        assert!(res.ok, "{:?}", res.diagnostics);

        let ss = StateSpace::from_transfer(&[1.0], &[1.0, 4.0, 14.0, 20.0, 25.0]).unwrap();
        let poles = matrix_eigenvalues(&ss.a);
        assert_eq!(poles.len(), 4);
        for p in &poles {
            assert!(
                (p.re + 1.0).abs() < 1e-4 && (p.im.abs() - 2.0).abs() < 1e-4,
                "{poles:?}"
            );
        }
    }
}
