//! K3 合成矩阵对照。输入和参考解均为二进制有理数，构造、核验和输出不计时。
use anyhow::{Context, Result, ensure};
use ddea_kernel::{FactorKey, LinearSolver, Matrix, replay};
use ddea_project::sha256;
use serde_json::json;
use std::time::Instant;

fn matrix(kind: &str, n: usize) -> Matrix {
    let mut a = Matrix::zeros(n, n);
    for i in 0..n {
        if kind == "dense" {
            // 严格对角占优，所有非对角元素均非零。
            for j in 0..n {
                let sign = if (i * j + i + j).is_multiple_of(3) {
                    -1.
                } else {
                    1.
                };
                a[(i, j)] = sign * (1 + (17 * i + 23 * j + i * j) % 7) as f64 / 128.;
            }
            a[(i, i)] = 1. + n as f64 / 16.;
            continue;
        }
        // 三对角网络。另一个工况加入跨带支路、行缩放和半圈行置换，触发换主元。
        let (row, scale) = if kind == "pivot" {
            ((i + n / 2) % n, 2_f64.powi((i % 11) as i32 - 5))
        } else {
            (i, 1.)
        };
        a[(row, i)] = scale * (4. + (i % 9) as f64 / 16.);
        if i > 0 {
            a[(row, i - 1)] = -scale;
        }
        if i + 1 < n {
            a[(row, i + 1)] = -scale;
        }
        if kind == "pivot" {
            a[(row, (i + n / 4) % n)] = -scale / 4.;
            a[(row, (i + n - 3) % n)] = scale / 8.;
        }
    }
    a
}

fn append_bits(dst: &mut Vec<u8>, values: &[f64]) {
    for v in values {
        dst.extend_from_slice(&v.to_le_bytes());
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let kind = args
        .next()
        .context("请指定矩阵类型 band、pivot 或 dense。")?;
    ensure!(
        matches!(kind.as_str(), "band" | "pivot" | "dense"),
        "矩阵类型无效。"
    );
    let n: usize = args
        .next()
        .context("请指定矩阵阶数。")?
        .parse()
        .context("矩阵阶数应为整数。")?;
    let rhs: usize = args
        .next()
        .map_or(Ok(8), |s| s.parse())
        .context("右端项数量应为整数。")?;
    ensure!(
        (8..=512).contains(&n) && (2..=32).contains(&rhs) && args.next().is_none(),
        "用法为 matrix_study <band|pivot|dense> <阶数 8～512> [右端项数量 2～32]。"
    );
    let a = matrix(&kind, n);
    let mut inputs = Vec::new();
    for i in 0..n {
        append_bits(&mut inputs, a.row(i));
    }
    let samples: Vec<_> = (0..rhs)
        .map(|r| {
            let x: Vec<_> = (0..n)
                .map(|j| (((j * 23 + r * 13 + j * r) % 67) as f64 - 33.) / 16.)
                .collect();
            let b: Vec<_> = (0..n)
                .map(|i| a.row(i).iter().zip(&x).map(|(u, v)| u * v).sum())
                .collect();
            append_bits(&mut inputs, &x);
            append_bits(&mut inputs, &b);
            replay::Sample {
                a: a.clone(),
                b,
                key: FactorKey::default(),
                x,
            }
        })
        .collect();

    // 首次计算分解，随后保持矩阵不变且更新右端项。按求解返回顺序记录所有诊断位。
    let mut solver = LinearSolver::default();
    let mut answers = Vec::new();
    let mut diagnostics = Vec::new();
    let mut times = Vec::new();
    let mut rcond = 0.;
    let mut min_pivot = 0.;
    let (mut max_abs, mut max_backward) = (0_f64, 0_f64);
    for s in &samples {
        let start = Instant::now();
        let result = solver.solve(&s.a, &s.b, s.key)?;
        times.push(start.elapsed().as_nanos());
        append_bits(&mut answers, &result.x);
        append_bits(&mut diagnostics, &result.row_scale);
        append_bits(&mut diagnostics, &result.column_scale);
        rcond = result.rcond;
        min_pivot = result.min_abs_pivot;
        append_bits(&mut diagnostics, &[rcond, min_pivot, result.backward_error]);
        let backward = a.check_residual(&s.b, &result.x)?;
        ensure!(
            backward == result.backward_error,
            "原矩阵残差与求解器诊断不一致。"
        );
        max_backward = max_backward.max(backward);
        for (actual, expected) in result.x.iter().zip(&s.x) {
            max_abs = max_abs.max((actual - expected).abs());
        }
    }
    let stats = solver.stats();
    ensure!(
        stats.factorizations == 1 && stats.hits == rhs - 1,
        "右端项复用计数不一致。"
    );
    // 独立重放同一批输入。阶段计时包括缓存查询和残差检查，各分项未覆盖所有成本。
    let replay = replay::dense(&samples)?;
    ensure!(
        replay["factorizations"] == stats.factorizations
            && replay["hits"] == stats.hits
            && replay["max_abs_error"] == max_abs
            && replay["max_backward_error"] == max_backward,
        "分段计量与常规求解结果不一致。"
    );
    let report = json!({
        "kind": kind, "n": n, "rhs": rhs, "inputSha256": sha256(&inputs),
        "inputNnz": replay["input_nnz"], "factorNnz": replay["factor_nnz"],
        "factorizations": stats.factorizations, "hits": stats.hits,
        "peakFactorBytes": replay["peak_factor_bytes"],
        "timing": {
            "coldNs": times[0], "cachedNs": times[1..].iter().sum::<u128>(),
            "stageNs": replay["stage_ns"], "factorNs": replay["factor_ns"],
            "conditionNs": replay["condition_ns"], "solveNs": replay["solve_ns"]
        },
        "accuracy": {
            "xSha256": sha256(&answers), "diagnosticsSha256": sha256(&diagnostics),
            "rcond": rcond, "minAbsPivot": min_pivot,
            "maxAbsError": max_abs, "maxBackwardError": max_backward
        }
    });
    println!("{report}");
    Ok(())
}
