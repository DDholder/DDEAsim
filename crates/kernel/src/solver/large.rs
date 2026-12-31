//! 中大型 MNA 优化。保留逐元素消元次序、全主元的列优先平局规则与精确条件数。
use super::{Lu, Matrix, finite};

pub(super) const LARGE: usize = 32;

impl Matrix {
    pub(super) fn same_coefficients(&self, other: &Self) -> bool {
        if self.nr < LARGE {
            return self == other;
        }
        self.shape() == other.shape()
            && self
                .data
                .chunks(128)
                .zip(other.data.chunks(128))
                .all(|(a, b)| {
                    // 块内不短路，允许编译器并行比较。与 f64 的逐项相等语义一致。
                    a.iter().zip(b).fold(true, |ok, (x, y)| ok & (x == y))
                })
    }

    pub(super) fn mul_rows(&self, b: &Self) -> Self {
        let mut result = Self::zeros(self.nr, b.nc);
        for (i, out) in result.data.chunks_exact_mut(b.nc).enumerate() {
            for (k, &a) in self.row(i).iter().enumerate() {
                if a != 0. {
                    for (v, x) in out.iter_mut().zip(b.row(k)) {
                        *v += a * x;
                    }
                }
            }
        }
        result
    }

    pub(super) fn one_norm_rows(&self) -> f64 {
        let mut sums = vec![0.; self.nc];
        for row in self.data.chunks_exact(self.nc) {
            for (sum, x) in sums.iter_mut().zip(row) {
                *sum += x.abs();
            }
        }
        sums.into_iter().fold(0., f64::max)
    }
}

// 独立列连续存放，共用一次系数读取。禁止将乘减换成融合运算。
fn subtract(row: &mut [f64], pivot: &[f64], f: f64) {
    for (x, y) in row.iter_mut().zip(pivot) {
        *x -= f * y;
    }
}

impl Lu {
    pub(super) fn factor_large(mut a: Matrix, full: bool) -> Self {
        let (m, n) = a.shape();
        let mut rows: Vec<_> = (0..m).collect();
        let mut cols: Vec<_> = (0..n).collect();
        let mut rank = 0;
        let mut maxpivot = 0f64;
        // 活动行的最大值列。未被消元和列交换影响的行可以复用。
        let mut peaks = if full { vec![None; m] } else { vec![] };
        // 负零减负零可变为正零。输入带负零时仍然执行全部消元乘减。
        let skip_zero = !a.data.iter().any(|x| x.to_bits() == (-0_f64).to_bits());
        for k in 0..m.min(n) {
            let (mut i, mut j) = (k, k);
            let mut pivot = a[(k, k)].abs();
            for r in k..m {
                let c = if full {
                    *peaks[r].get_or_insert_with(|| {
                        let mut best = k;
                        let mut value = 0.;
                        for (col, x) in a.row(r).iter().enumerate().skip(k) {
                            if x.abs() > value {
                                best = col;
                                value = x.abs();
                            }
                        }
                        best
                    })
                } else {
                    k
                };
                let v = a[(r, c)].abs();
                if v > pivot || (v == pivot && c < j) {
                    (i, j, pivot) = (r, c, v);
                }
            }
            maxpivot = maxpivot.max(pivot);
            if pivot == 0. || (full && pivot <= maxpivot * f64::EPSILON * m.min(n) as f64) {
                break;
            }
            rank += 1;
            if i != k {
                rows.swap(i, k);
                if full {
                    peaks.swap(i, k);
                }
                let (above, below) = a.data.split_at_mut(i * n);
                above[k * n..(k + 1) * n].swap_with_slice(&mut below[..n]);
            }
            if j != k {
                cols.swap(j, k);
                for row in a.data.chunks_exact_mut(n) {
                    row.swap(j, k);
                }
            }
            let (top, below) = a.data.split_at_mut((k + 1) * n);
            let pivot_row = &top[k * n..];
            let can_skip = skip_zero && finite(pivot_row);
            for (offset, row) in below.chunks_exact_mut(n).enumerate() {
                let r = k + 1 + offset;
                let f = row[k] / pivot_row[k];
                row[k] = f;
                if f != 0. || !can_skip {
                    subtract(&mut row[k + 1..], &pivot_row[k + 1..], f);
                    if full {
                        peaks[r] = None;
                    }
                } else if full && (peaks[r] == Some(k) || peaks[r] == Some(j)) {
                    // 原第 k 列在同行平局中总会胜出，未胜出时搬到 j 不会改变最大列。
                    peaks[r] = None;
                }
            }
        }
        Self {
            lu: a,
            rows,
            cols,
            rank,
        }
    }

    /// 同时解单位阵的所有列。工作行按消元序排列，最后按列置换还原未知量。
    /// 下三角仍从左到右、上三角仍从右到左，除法仍逐元素执行。
    pub(super) fn inverse_rows(&self) -> Option<Matrix> {
        let width = self.lu.nr;
        let mut inverse = Matrix::zeros(self.lu.nc, width);
        for i in 0..self.rank {
            let (above, rest) = inverse.data.split_at_mut(i * width);
            let row = &mut rest[..width];
            row[self.rows[i]] = 1.;
            for (j, &f) in self.lu.row(i)[..i].iter().enumerate() {
                if f != 0. {
                    subtract(row, &above[j * width..(j + 1) * width], f);
                }
            }
        }
        for i in (0..self.rank).rev() {
            let (top, below) = inverse.data.split_at_mut((i + 1) * width);
            let row = &mut top[i * width..];
            let coeff = self.lu.row(i);
            for (j, &f) in coeff[i + 1..self.rank].iter().enumerate().rev() {
                if f != 0. {
                    subtract(row, &below[j * width..(j + 1) * width], f);
                }
            }
            for x in row {
                *x /= coeff[i];
            }
        }
        if !inverse.valid() {
            return None;
        }
        // 部分主元没有列交换。全主元用原地行交换恢复，避免另分配一份逆矩阵。
        if self.cols.iter().enumerate().any(|(i, &c)| i != c) {
            let mut dest = self.cols.clone();
            for i in 0..dest.len() {
                while dest[i] != i {
                    let j = dest[i];
                    let (top, below) = inverse.data.split_at_mut(j * width);
                    top[i * width..(i + 1) * width].swap_with_slice(&mut below[..width]);
                    dest.swap(i, j);
                }
            }
        }
        Some(inverse)
    }
}

/// 不可变矩阵的非零列号。严格按原列序排列，不把小系数当成零。
pub(crate) struct SparseRows {
    offsets: Vec<usize>,
    columns: Vec<usize>,
}

impl SparseRows {
    pub(crate) fn new(matrix: &Matrix) -> Option<Self> {
        if matrix.nc < LARGE {
            return None;
        }
        let count = matrix.data.iter().filter(|&&x| x != 0.).count();
        if count > matrix.data.len() / 4 {
            return None;
        }
        let mut offsets = Vec::with_capacity(matrix.nr + 1);
        let mut columns = Vec::with_capacity(count);
        offsets.push(0);
        for row in matrix.data.chunks_exact(matrix.nc) {
            columns.extend((0..row.len()).filter(|&j| row[j] != 0.));
            offsets.push(columns.len());
        }
        Some(Self { offsets, columns })
    }

    pub(crate) fn entries(&self, i: usize) -> &[usize] {
        &self.columns[self.offsets[i]..self.offsets[i + 1]]
    }

    /// 调用方保证向量有限。若只加负零，缺失的正零可能改变结果符号。
    pub(crate) fn dot(&self, matrix: &Matrix, i: usize, x: &[f64]) -> f64 {
        let row = matrix.row(i);
        let value: f64 = self.entries(i).iter().map(|&j| row[j] * x[j]).sum();
        if value.to_bits() == (-0_f64).to_bits() {
            super::dot(row, x)
        } else {
            value
        }
    }
}

/// 仅对满秩、无列交换且填充后仍稀疏的 LU 建立行索引，主对角线位置分隔上下三角。
pub(super) struct Substitution {
    offsets: Vec<usize>,
    columns: Vec<usize>,
    pub(super) original: Option<SparseRows>,
}
impl Substitution {
    pub(super) fn new(lu: &Matrix, original: &Matrix) -> Option<Box<Self>> {
        let n = lu.nc;
        if n < LARGE {
            return None;
        }
        let count = lu.data.iter().filter(|&&x| x != 0.).count();
        if count > lu.data.len() / 4 {
            return None;
        }
        let mut columns = Vec::with_capacity(count - n);
        let mut offsets = Vec::with_capacity(2 * n + 1);
        offsets.push(0);
        for i in 0..n {
            let row = lu.row(i);
            columns.extend((0..i).filter(|&j| row[j] != 0.));
            offsets.push(columns.len());
            columns.extend((i + 1..n).filter(|&j| row[j] != 0.));
            offsets.push(columns.len());
        }
        Some(Box::new(Self {
            offsets,
            columns,
            original: SparseRows::new(original),
        }))
    }

    pub(super) fn bytes(&self) -> usize {
        let extra = self
            .original
            .as_ref()
            .map_or(0, |p| p.offsets.capacity() + p.columns.capacity());
        size_of::<Self>()
            + (self.offsets.capacity() + self.columns.capacity() + extra) * size_of::<usize>()
    }

    fn entries(&self, part: usize) -> &[usize] {
        &self.columns[self.offsets[part]..self.offsets[part + 1]]
    }

    pub(super) fn solve(&self, factor: &Lu, b: &[f64]) -> Vec<f64> {
        let mut x = vec![0.; factor.rank];
        for i in 0..factor.rank {
            let row = factor.lu.row(i);
            let mut v = b[factor.rows[i]];
            for &j in self.entries(2 * i) {
                v -= row[j] * x[j];
            }
            // 只有零结果可能受被省略的有符号零影响。非有限中间值走原路径。
            if !v.is_finite() {
                return factor.solve(b);
            }
            if v == 0. {
                v = b[factor.rows[i]];
                for j in 0..i {
                    v -= row[j] * x[j];
                }
            }
            x[i] = v;
        }
        for i in (0..factor.rank).rev() {
            let row = factor.lu.row(i);
            let mut v = x[i];
            for &j in self.entries(2 * i + 1).iter().rev() {
                v -= row[j] * x[j];
            }
            if v == 0. {
                v = x[i];
                for j in (i + 1..factor.rank).rev() {
                    v -= row[j] * x[j];
                }
            }
            x[i] = v / row[i];
            if !x[i].is_finite() {
                return factor.solve(b);
            }
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_pivot_ties_permutations_and_rank_match_scalar() {
        for (m, n) in [(33, 38), (47, 35), (53, 53)] {
            for seed in 0..8 {
                let mut a = Matrix::zeros(m, n);
                // 同值主元分散到不同行列，消元产生填充。部分矩阵留出自由变量。
                for i in 0..m {
                    for j in 0..n {
                        let code = (i * 17 + j * 13 + i * j + seed * 7) % 43;
                        if code < 4 {
                            a[(i, j)] = code as f64 - 2.;
                        }
                    }
                    a[(i, (i + seed) % n)] = if i % 2 == 0 { 4. } else { -4. };
                }
                if seed % 2 == 0 {
                    for i in 0..m {
                        a[(i, 1)] = a[(i, 0)];
                    }
                    for j in 0..n {
                        a[(1, j)] = a[(0, j)];
                    }
                }
                let expected = Lu::factor_scalar(a.clone(), true);
                let actual = Lu::full(a);
                assert_eq!(actual.rank, expected.rank);
                assert_eq!(actual.rows, expected.rows);
                assert_eq!(actual.cols, expected.cols);
                for (x, y) in actual.lu.data.iter().zip(&expected.lu.data) {
                    assert_eq!(x.to_bits(), y.to_bits());
                }
                let inverse = actual.left_inverse();
                let mut b = vec![0.; m];
                for j in 0..m {
                    b[j] = 1.;
                    for (i, x) in expected.solve(&b).into_iter().enumerate() {
                        assert_eq!(inverse[(i, j)], x);
                    }
                    b[j] = 0.;
                }
            }
        }
    }
}
