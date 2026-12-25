//! 端口小信号计算。电压、电流均使用复数 RMS 相量，节点 0 为参考点。
use crate::Diagnostic;
use num_complex::Complex64 as C;
use std::sync::atomic::AtomicBool;

pub(crate) type Matrix = Vec<Vec<C>>;
pub(crate) type Result<T> = std::result::Result<T, Diagnostic>;

pub(crate) fn error(field: &str, message: &str) -> Diagnostic {
    Diagnostic::new(
        "pcb.ac.invalid",
        "frequency",
        message,
        "请核对源、终接、板上端口、模型频带和 SI 单位",
    )
    .at(field)
}

pub(crate) fn blank(rows: usize, cols: usize) -> Matrix {
    vec![vec![C::ZERO; cols]; rows]
}

pub(crate) fn stamp(m: &mut Matrix, k: usize, pair: [usize; 2]) {
    for (node, sign) in pair.into_iter().zip([1., -1.]) {
        if node != 0 {
            m[node - 1][k] += sign;
            m[k][node - 1] += sign;
        }
    }
}

pub(crate) fn excite(rhs: &mut Matrix, col: usize, pair: [usize; 2]) {
    for (node, sign) in pair.into_iter().zip([1., -1.]) {
        if node != 0 {
            rhs[node - 1][col] += sign;
        }
    }
}
pub(crate) fn voltage(solution: &Matrix, col: usize, pair: [usize; 2]) -> C {
    let at = |n: usize| {
        if n == 0 {
            C::ZERO
        } else {
            solution[n - 1][col]
        }
    };
    at(pair[0]) - at(pair[1])
}

/// 行归一化后按列选主元。解出全部注入端口及逆矩阵，由无穷范数求取原矩阵条件数。
pub(crate) fn solve(m: &Matrix, b: &Matrix, cancel: &AtomicBool) -> Result<(Matrix, f64)> {
    let n = m.len();
    let cols = b[0].len();
    let singular = || {
        Diagnostic::new(
            "pcb.ac.singular",
            "frequency",
            "端口方程奇异或数值精度不足",
            "请检查悬空节点、理想零阻环及谐振频点",
        )
    };
    let mut a = blank(n, 2 * n + cols);
    let mut norm = 0.0_f64;
    for i in 0..n {
        norm = norm.max(m[i].iter().map(|x| x.norm()).sum());
        let scale = m[i].iter().map(|x| x.norm()).fold(0., f64::max);
        if !(scale > 0. && scale.is_finite()) {
            return Err(singular());
        }
        a[i][..n].copy_from_slice(&m[i]);
        a[i][n..n + cols].copy_from_slice(&b[i]);
        a[i][n + cols + i] = C::ONE;
        for x in &mut a[i] {
            *x /= scale;
        }
    }
    for k in 0..n {
        crate::poll(cancel)?;
        let mut p = k;
        for i in k + 1..n {
            if a[i][k].norm_sqr() > a[p][k].norm_sqr() {
                p = i;
            }
        }
        a.swap(k, p);
        let pivot = a[k][k];
        if !pivot.is_finite() || pivot.norm() < 1e-15 {
            return Err(singular());
        }
        for x in &mut a[k][k..] {
            *x /= pivot;
        }
        let (top, bottom) = a.split_at_mut(k);
        let (row, below) = bottom.split_first_mut().unwrap();
        for target in top.iter_mut().chain(below) {
            let factor = target[k];
            if factor == C::ZERO {
                continue;
            }
            for (x, y) in target[k..].iter_mut().zip(&row[k..]) {
                *x -= factor * y;
            }
        }
    }
    let mut out = blank(n, cols);
    let mut inverse_norm = 0.0_f64;
    for (row, values) in a.iter().zip(&mut out) {
        if row.iter().any(|v| !v.is_finite()) {
            return Err(singular());
        }
        inverse_norm = inverse_norm.max(row[n + cols..].iter().map(|x| x.norm()).sum());
        values.copy_from_slice(&row[n..n + cols]);
    }
    let condition = norm * inverse_norm;
    if !condition.is_finite() || condition > 1e15 {
        return Err(singular());
    }
    Ok((out, condition))
}
