use super::*;
use crate::{bode::response, feedthrough::solve_dense};
use std::f64::consts::TAU;

type Phasor = (f64, f64);

fn margins(points: &[Value]) -> Value {
    let mut result = json!({"gainCrossoverRadS":null,"phaseMarginDeg":null,"phaseCrossoverRadS":null,"gainMarginDb":null});
    for pair in points.windows(2) {
        let a = &pair[0];
        let b = &pair[1];
        if a["valid"] != true || b["valid"] != true {
            continue;
        }
        let f = |v: &Value, k: &str| v[k].as_f64().unwrap();
        let w = |t: f64| (f(a, "omegaRadS").ln() * (1. - t) + f(b, "omegaRadS").ln() * t).exp();
        let (g, p) = (f(a, "gainDb"), f(a, "phaseDeg"));
        let (dg, dp) = (f(b, "gainDb") - g, f(b, "phaseDeg") - p);
        let tg = -g / dg;
        let tp = (-180. - p) / dp;
        if result["gainCrossoverRadS"].is_null() && (0.0..=1.).contains(&tg) {
            result["gainCrossoverRadS"] = w(tg).into();
            result["phaseMarginDeg"] = (180. + p + tg * dp).into();
        }
        if result["phaseCrossoverRadS"].is_null() && (0.0..=1.).contains(&tp) {
            result["phaseCrossoverRadS"] = w(tp).into();
            result["gainMarginDb"] = (-g - tp * dg).into();
        }
    }
    result
}

#[derive(Default)]
struct Curve {
    points: Vec<Value>,
    phase: Option<f64>,
}

impl Curve {
    fn invalid(&mut self, w: f64, reason: &str) {
        self.points
            .push(json!({"omegaRadS":w,"gainDb":0.,"phaseDeg":0.,"valid":false,"reason":reason}));
        self.phase = None;
    }

    fn append(&mut self, w: f64, (re, im): Phasor) {
        let gain = 20. * re.hypot(im).log10();
        if !gain.is_finite() {
            return self.invalid(w, "undefined_response");
        }
        let mut angle = im.atan2(re);
        if let Some(previous) = self.phase {
            angle += TAU * ((previous - angle) / TAU).round();
        }
        self.phase = Some(angle);
        self.points
            .push(json!({"omegaRadS":w,"gainDb":gain,"phaseDeg":angle.to_degrees(),"valid":true}));
    }

    fn finish(self, q: &Request, sampled: bool, return_ratio: bool) -> Value {
        let limits = if return_ratio {
            margins(&self.points)
        } else {
            json!({})
        };
        json!({"points":self.points, "margins":limits,
            "nyquistRadS":sampled.then_some(PI/q.ts), "ts":sampled.then_some(q.ts),
            "method":sampled.then_some(&q.method)})
    }
}

impl Path {
    fn evaluate(&self, q: &Request, w: f64, sampled: bool) -> Result<[Phasor; 3]> {
        let n = self.models.len();
        let (im, re) = if sampled {
            (w * q.ts).sin_cos()
        } else {
            (w, 0.)
        };
        let bad = || {
            error(
                "tuning.singular",
                &q.loop_selection.injection_id,
                &format!("在 {w} rad/s 处的有向环路方程奇异或超出数值范围。"),
            )
        };
        let mut gains = Vec::with_capacity(n);
        for m in &self.models {
            let value = if m.delay {
                let (sin, cos) = (w * q.ts).sin_cos();
                (cos, -sin)
            } else {
                let system = if sampled {
                    &m.sampled
                } else {
                    m.continuous.as_ref().ok_or_else(bad)?
                };
                response(system, re, im).map_err(|_| bad())?
            };
            gains.push(value);
        }
        let plant = gains[self.plant];
        // 延迟属于控制器输出，在含次级反馈的图中也只计一次。
        let (s, c) = (w * self.delay).sin_cos();
        let (a, b) = gains[self.controller];
        gains[self.controller] = (c * a + s * b, c * b - s * a);
        let mut matrix = vec![vec![0.; 2 * n]; 2 * n];
        let mut rhs = vec![vec![0.]; 2 * n];
        for (i, row) in matrix.iter_mut().enumerate() {
            row[i] = 1.;
        }
        // y_i = H_i Σ w_ij y_j。断环处注入单位信号，其他输入的微扰为零。
        for &(i, from, weight) in &self.routes {
            let (r, t) = gains[i];
            let (r, t) = (weight * r, weight * t);
            if let Some(j) = from {
                matrix[i][j] -= r;
                matrix[i][j + n] += t;
                matrix[i + n][j] -= t;
                matrix[i + n][j + n] -= r;
            } else {
                rhs[i][0] += r;
                rhs[i + n][0] += t;
            }
        }
        let out = solve_dense(matrix, rhs).map_err(|_| bad())?;
        let (x, y) = (-out[self.feedback][0], -out[self.feedback + n][0]);
        // 带符号返回比 L = −y_return。闭环给出断环端口的互补灵敏度 L/(1+L)。
        let norm = (1. + x).hypot(y);
        let closed = if norm == 0. {
            (f64::NAN, 0.)
        } else {
            (
                (x / norm) * ((1. + x) / norm) + (y / norm).powi(2),
                (y / norm) / norm,
            )
        };
        Ok([plant, (x, y), closed])
    }

    fn curves(&self, q: &Request, sampled: bool) -> Result<[Value; 3]> {
        if !sampled
            && self
                .models
                .iter()
                .any(|m| m.continuous.is_none() && !m.delay)
        {
            return Ok([Value::Null, Value::Null, Value::Null]);
        }
        let mut curves: [Curve; 3] = Default::default();
        for &w in &q.omega_rad_s {
            if sampled && w >= PI / q.ts {
                for curve in &mut curves {
                    curve.invalid(w, "above_nyquist");
                }
                continue;
            }
            let values = self.evaluate(q, w, sampled)?;
            for (curve, value) in curves.iter_mut().zip(values) {
                curve.append(w, value);
            }
        }
        let [plant, ratio, closed] = curves;
        let mut plant = plant.finish(q, sampled, false);
        if sampled {
            let p = q
                .blocks
                .iter()
                .find(|b| b.id == q.loop_selection.plant_id)
                .unwrap();
            plant["method"] = if p.params["domain"] == "discrete" {
                Value::Null
            } else {
                p.params
                    .get("method")
                    .cloned()
                    .unwrap_or_else(|| json!({"kind":"zoh"}))
            };
        }
        Ok([
            plant,
            ratio.finish(q, sampled, true),
            closed.finish(q, sampled, false),
        ])
    }

    pub(super) fn sweep(&self, q: &Request) -> Result<Value> {
        let [plant_c, ratio_c, closed_c] = self.curves(q, false)?;
        let [plant_z, ratio_z, closed_z] = self.curves(q, true)?;
        Ok(
            json!({"ok":true,"source":"L0_analytical","continuous":ratio_c,"discrete":ratio_z,
            "discretePoles":[],"diagnostics":[],"l1Pi":null,
            "margins":{"continuous":ratio_c["margins"],"discrete":ratio_z["margins"]},
            "responses":{
                "plant":{"continuous":plant_c,"discrete":plant_z},
                "returnRatio":{"continuous":ratio_c,"discrete":ratio_z},
                "closedLoop":{"continuous":closed_c,"discrete":closed_z}
            }}),
        )
    }
}
