//! L0 plant/controller models, ZOH/Tustin discretization, Bode & margins,
//! multi-rate trigger counts, control canvas compilation, and linear/ISR
//! algebraic loop solver (A3f, V07).
use crate::Diagnostic;
pub use ddea_control::continuous::StateSpace;
pub use ddea_control::loop_analysis::analyze as analyze_control_loop;
use ddea_control::{
    bode, buck_tuning,
    continuous::{BuckCcm, BuckPoint},
    discrete, feedthrough, multirate,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, f64::consts::PI};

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

impl From<DiscretizationMethod> for discrete::Method {
    fn from(method: DiscretizationMethod) -> Self {
        match method {
            DiscretizationMethod::Zoh => Self::Zoh,
            DiscretizationMethod::Tustin { prewarp_rad_s } => Self::Tustin { prewarp_rad_s },
        }
    }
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
    fn term(self) -> bode::Term {
        match self {
            Self::None => bode::Term::None,
            Self::Equivalent { seconds } => bode::Term::Equivalent(seconds),
            Self::InL1 { seconds } => bode::Term::InL1(seconds),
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
    /// The complete ddea.buck-tuning/1 input; never merge it with another model.
    pub buck_design: Option<Value>,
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
    #[serde(default)]
    pub ticks_ps: Vec<u64>,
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
    pub buck_analysis: Option<Value>,
    pub l1_pi: Option<buck_tuning::L1Pi>,
    pub buck_operating_point: Option<BuckOperatingPoint>,
    pub continuous: Option<BodeCurveResult>,
    pub discrete: Option<BodeCurveResult>,
    pub discrete_poles: Vec<ComplexPole>,
    pub margins: StabilityMarginsSummary,
    pub multirate: Option<MultirateResult>,
    pub algebraic_loop: Option<AlgebraicLoopResult>,
    pub diagnostics: Vec<Diagnostic>,
}

fn invalid_model(message: String) -> Diagnostic {
    Diagnostic::new("tuning.invalid_transfer", message)
}

fn operating_point(buck: BuckCcm, op: BuckPoint) -> BuckOperatingPoint {
    BuckOperatingPoint {
        ccm: true,
        duty: op.duty,
        vin: buck.vin,
        l: buck.l,
        c: buck.c,
        r_load: buck.r,
        switching_hz: buck.switching_hz,
        voltage_v: op.voltage_v,
        current_a: op.current_a,
        valley_current_a: op.valley_current_a,
    }
}

fn series(first: &StateSpace, next: &StateSpace) -> Result<StateSpace, Diagnostic> {
    // Series connection: u -> first -> next -> y.
    // x_dot = [A1 0; B2*C1 A2] x + [B1; B2*D1] u
    // y = [D2*C1 C2] x + (D2*D1) u
    let n1 = first.a.len();
    let n2 = next.a.len();
    let n = n1 + n2;
    let mut a = vec![vec![0.0; n]; n];
    for (dst, src) in a.iter_mut().zip(&first.a) {
        dst[..n1].copy_from_slice(src);
    }
    for (i, dst) in a.iter_mut().skip(n1).enumerate() {
        for (d, &cj) in dst[..n1].iter_mut().zip(&first.c) {
            *d = next.b[i] * cj;
        }
        dst[n1..].copy_from_slice(&next.a[i]);
    }
    let mut b = Vec::with_capacity(n);
    b.extend_from_slice(&first.b);
    for &bi in &next.b {
        b.push(bi * first.d);
    }
    let mut c = Vec::with_capacity(n);
    for &ci in &first.c {
        c.push(next.d * ci);
    }
    c.extend_from_slice(&next.c);
    let d = next.d * first.d;
    let s = StateSpace { a, b, c, d };
    s.validate().map_err(invalid_model)?;
    Ok(s)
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
            Ok((
                StateSpace::from_transfer(&[*gain], &[*tau, 1.0]).map_err(invalid_model)?,
                None,
            ))
        }
        PlantModelSpec::BuckAverage {
            vin,
            l,
            c,
            r_load,
            switching_hz,
            duty,
        } => {
            let buck = BuckCcm {
                vin: *vin,
                l: *l,
                c: *c,
                r: *r_load,
                switching_hz: *switching_hz,
            };
            let op = buck.operating_point(*duty).map_err(invalid_model)?;
            Ok((
                buck.small_signal(*duty).map_err(invalid_model)?,
                Some(operating_point(buck, op)),
            ))
        }
        PlantModelSpec::TransferFn {
            numerator,
            denominator,
        } => Ok((
            StateSpace::from_transfer(numerator, denominator).map_err(invalid_model)?,
            None,
        )),
        PlantModelSpec::Pi { kp, ki } => Ok((discrete::pi(*kp, *ki).map_err(invalid_model)?, None)),
        PlantModelSpec::Pid {
            kp,
            ki,
            kd,
            filter_rad_s,
        } => Ok((
            discrete::filtered_pid(*kp, *ki, *kd, *filter_rad_s).map_err(invalid_model)?,
            None,
        )),
        PlantModelSpec::StateSpace { a, b, c, d } => {
            let ss = StateSpace {
                a: a.clone(),
                b: b.clone(),
                c: c.clone(),
                d: *d,
            };
            ss.validate().map_err(invalid_model)?;
            Ok((ss, None))
        }
    }
}

pub fn discretize_state_space(
    model: &StateSpace,
    ts: f64,
    method: DiscretizationMethod,
) -> std::result::Result<StateSpace, Diagnostic> {
    model.validate().map_err(invalid_model)?;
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
    if let DiscretizationMethod::Tustin {
        prewarp_rad_s: Some(w),
    } = method
        && !(w > 0.0 && w < PI / ts)
    {
        return Err(Diagnostic::new(
            "tuning.invalid_prewarp",
            "Prewarp must satisfy 0 < omega < pi/Ts",
        ));
    }
    discrete::discretize(model, ts, method.into())
        .map(|m| m.system)
        .map_err(invalid_model)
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
    if grid.iter().any(|w| !w.is_finite() || *w < 0.) || grid.windows(2).any(|w| w[0] >= w[1]) {
        return Err(Diagnostic::new(
            "tuning.invalid_frequency",
            "Expected finite, nonnegative, strictly increasing frequencies",
        ));
    }
    // Retain explicit gaps for out-of-band editor points; C3 receives only the
    // valid half-open band and never extrapolates or evaluates an aliased point.
    let count = grid.partition_point(|&w| nyquist.is_none_or(|limit| w < limit));
    let timing = bode::Timing {
        hold: timing.hold.term(),
        computation: timing.computation.term(),
        pwm_update: timing.pwm_update.term(),
    };
    let mut points = Vec::with_capacity(grid.len());
    if count > 0 {
        let response = match sampling {
            Some((ts, method)) => bode::discrete(
                &discrete::DiscreteModel {
                    system: model.clone(),
                    ts,
                    method: method.into(),
                },
                &grid[..count],
                timing,
            ),
            None => bode::continuous(model, &grid[..count], timing),
        }
        .map_err(|e| Diagnostic::new("tuning.invalid_frequency", e))?;
        points.extend(response.points.into_iter().map(|p| BodePoint {
            omega_rad_s: p.omega_rad_s,
            gain_db: p.gain_db,
            phase_deg: p.phase_deg,
            valid: true,
            reason: None,
        }));
    }
    points.extend(grid[count..].iter().map(|&omega_rad_s| BodePoint {
        omega_rad_s,
        gain_db: 0.,
        phase_deg: 0.,
        valid: false,
        reason: Some("above_nyquist".into()),
    }));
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
    let schedule = multirate::Schedule {
        window_s: req.window_s,
        rates: req
            .rates
            .iter()
            .map(|r| multirate::Rate {
                id: r.id.clone(),
                period_s: r.period_s,
                phase_s: r.phase_s,
            })
            .collect(),
    };
    let rates = schedule
        .preview()
        .map_err(|e| Diagnostic::new("tuning.invalid_ts", e))?;
    Ok(trigger_result(req.window_s, rates))
}

fn trigger_result(window_s: f64, rates: Vec<multirate::Triggers>) -> MultirateResult {
    MultirateResult {
        window_s,
        rates: rates
            .into_iter()
            .map(|r| RateTriggerResult {
                id: r.id,
                period_s: r.period_s,
                frequency_hz: 1. / r.period_s,
                trigger_count: r.ticks_ps.len() as u64,
                ticks_ps: r.ticks_ps,
            })
            .collect(),
    }
}

pub fn solve_algebraic_loop(
    equations: &[AlgebraicEquationSpec],
) -> std::result::Result<AlgebraicLoopResult, Diagnostic> {
    // Canvas IDs identify a scalar output; C3 uses qualified instance.port IDs.
    let mut stage = Vec::with_capacity(equations.len());
    for eq in equations {
        if !eq.bias.is_finite() || eq.terms.values().any(|v| !v.is_finite()) {
            return Err(Diagnostic::new(
                "tuning.non_finite",
                format!("Non-finite coefficient on '{}'", eq.id),
            ));
        }
        let id = format!("canvas.{}", eq.id);
        let inputs: Vec<_> = eq
            .direct_inputs
            .iter()
            .map(|s| format!("canvas.{s}"))
            .collect();
        let inputs: Vec<_> = inputs.iter().map(String::as_str).collect();
        stage.push(match eq.kind.as_str() {
            "affine" => {
                let terms: Vec<_> = eq
                    .terms
                    .iter()
                    .map(|(dep, &gain)| (format!("canvas.{dep}"), gain))
                    .collect();
                let terms: Vec<_> = terms
                    .iter()
                    .map(|(dep, gain)| (dep.as_str(), *gain))
                    .collect();
                feedthrough::Equation::affine(&id, eq.bias, &terms)
            }
            "nonlinear" => feedthrough::Equation::nonlinear(&id, &inputs),
            "isr" => feedthrough::Equation::isr(&id, &inputs),
            other => {
                return Err(Diagnostic::new(
                    "control.algebraic_invalid",
                    format!("Unsupported algebraic node kind '{other}'"),
                ));
            }
        });
    }
    let values = feedthrough::solve(&stage).map_err(|message| {
        let code = if message.starts_with("unsupported ISR") {
            "control.algebraic_isr"
        } else if message.starts_with("unsupported nonlinear") {
            "control.algebraic_nonlinear"
        } else if message.contains(" in feedthrough loop:") {
            "control.algebraic_singular"
        } else {
            "control.algebraic_invalid"
        };
        Diagnostic::new(code, message.replace("canvas.", ""))
    })?;
    let outputs: Vec<_> = stage.iter().map(|e| e.output().clone()).collect();
    let groups = ddea_control::analyze_graph(&outputs)
        .map_err(|e| Diagnostic::new("control.algebraic_invalid", e))?;
    let cycle_paths: Vec<_> = groups
        .iter()
        .filter(|g| !g.cycle.is_empty())
        .map(|g| {
            g.cycle
                .iter()
                .map(|&i| equations[i].id.as_str())
                .collect::<Vec<_>>()
                .join(" -> ")
        })
        .collect();
    Ok(AlgebraicLoopResult {
        solved: true,
        has_cycle: !cycle_paths.is_empty(),
        cycle_paths,
        values: values
            .into_iter()
            .map(|(id, value)| (id["canvas.".len()..].to_owned(), value))
            .collect(),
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
            buck_design: None,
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

fn open_loop((plant, controller): (bode::BodeCurve, bode::BodeCurve)) -> BodeCurveResult {
    let points: Vec<_> = plant
        .points
        .into_iter()
        .zip(controller.points)
        .map(|(p, c)| BodePoint {
            omega_rad_s: p.omega_rad_s,
            gain_db: p.gain_db + c.gain_db,
            phase_deg: p.phase_deg + c.phase_deg,
            valid: true,
            reason: None,
        })
        .collect();
    let method = controller.method.map(|m| match m {
        discrete::Method::Zoh => DiscretizationMethod::Zoh,
        discrete::Method::Tustin { prewarp_rad_s } => {
            DiscretizationMethod::Tustin { prewarp_rad_s }
        }
    });
    BodeCurveResult {
        margins: compute_margins(&points),
        points,
        ts: controller.ts,
        method,
        nyquist_rad_s: controller.upper_exclusive_rad_s,
    }
}

fn analyze_models(
    req: &TuningAnalyzeRequest,
    result: &mut TuningAnalyzeResult,
    grid: &[f64],
) -> Result<(), Diagnostic> {
    if let Some(source) = &req.buck_design {
        if req.plant.is_some()
            || req.controller.is_some()
            || req.ts.is_some()
            || req.method.is_some()
            || !req.omega_rad_s.is_empty()
            || req.timing != TimingConfig::default()
            || req.multirate.is_some()
        {
            return Err(Diagnostic::new(
                "control.design",
                "buckDesign must supply its own model, sampling, frequency grid and timing",
            ));
        }
        let a = buck_tuning::analyze_design(source.clone())
            .map_err(|e| Diagnostic::new("control.design", e))?;
        result.buck_operating_point = Some(operating_point(a.buck, a.op));
        result.discrete_poles = matrix_eigenvalues(&a.held.system.a);
        result
            .discrete_poles
            .extend(matrix_eigenvalues(&a.plan.sampled().system.a));
        result.continuous = Some(open_loop(a.continuous));
        result.discrete = Some(open_loop(a.sampled));
        result.multirate = a.schedule.map(|(w, r)| trigger_result(w, r));
        result.l1_pi = a.l1_pi;
        result.buck_analysis = Some(a.output);
        return Ok(());
    }
    let Some(spec) = req.plant.as_ref().or(req.controller.as_ref()) else {
        return Ok(());
    };
    let (plant, op) = build_state_space(spec)?;
    result.buck_operating_point = op;
    let controller = req
        .plant
        .as_ref()
        .and(req.controller.as_ref())
        .map(build_state_space)
        .transpose()?
        .map(|(ss, _)| ss);
    let combined = match &controller {
        Some(c) => series(c, &plant)?,
        None => plant.clone(),
    };
    result.continuous = Some(sweep_bode(&combined, None, grid, req.timing)?);
    if let Some(ts) = req.ts {
        let method = req.method.unwrap_or(DiscretizationMethod::Zoh);
        // Sampled feedback uses a held plant, not a discretized continuous cascade.
        let sampled = if let Some(controller) = controller {
            if matches!(req.timing.hold, TimingTerm::Equivalent { .. }) {
                return Err(Diagnostic::new(
                    "tuning.invalid_timing",
                    "Plant ZOH already accounts for input hold",
                ));
            }
            let held = discretize_state_space(&plant, ts, DiscretizationMethod::Zoh)?;
            let control = discretize_state_space(&controller, ts, method)?;
            series(&control, &held)?
        } else {
            discretize_state_space(&plant, ts, method)?
        };
        result.discrete_poles = matrix_eigenvalues(&sampled.a);
        result.discrete = Some(sweep_bode(&sampled, Some((ts, method)), grid, req.timing)?);
    }
    Ok(())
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

    if let Err(diag) = analyze_models(req, &mut result, &grid) {
        result.diagnostics.push(diag);
    }
    result.margins.continuous = result
        .continuous
        .as_ref()
        .map(|curve| curve.margins.clone());
    result.margins.discrete = result.discrete.as_ref().map(|curve| curve.margins.clone());
    result.ok = result.diagnostics.is_empty();
    if !result.ok {
        result.l1_pi = None;
    }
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
