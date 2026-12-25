//! Real, 32-bit-index SuiteSparse KLU 1.3.9 from klu_sys =0.2.0.
use super::Stats;
use anyhow::{Result, ensure};
use ddea_kernel::Matrix;
use klu_sys as sys;
use std::{ffi::c_void, ptr, time::Instant};

// ABI of vendor/KLU/Include/klu.h. Do NOT allocate sys::KluCommon: its
// size_t = c_ulong is 32 bits on Win64, so klu_defaults would overrun it.
#[repr(C)]
#[derive(Default)]
struct Common {
    // tol, memgrow, initmem_amd, initmem, maxwork
    options: [f64; 5],
    btf: i32,
    ordering: i32,
    scale: i32,
    user_order: Option<unsafe extern "C" fn(i32, *mut i32, *mut i32, *mut i32, *mut Common) -> i32>,
    user_data: *mut c_void,
    halt_if_singular: i32,
    status: i32,
    nrealloc: i32,
    structural_rank: i32,
    numerical_rank: i32,
    singular_col: i32,
    noffdiag: i32,
    // flops, rcond, condest, rgrowth, work
    estimates: [f64; 5],
    memusage: usize,
    mempeak: usize,
}

impl Common {
    fn raw(&mut self) -> *mut sys::KluCommon {
        ptr::from_mut(self).cast()
    }
}

// klu_numeric is opaque in klu_sys. Read its actual fill and U pivots, not
// AMD's symbolic estimates. Pin the dependency above when using this layout.
#[repr(C)]
struct Numeric {
    n: i32,
    nblocks: i32,
    lnz: i32,
    unz: i32,
    max_lnz_block: i32,
    max_unz_block: i32,
    // Pnum, Pinv, Lip, Uip, Llen, Ulen
    index: [*mut i32; 6],
    lubx: *mut *mut c_void,
    lusize: *mut usize,
    udiag: *mut f64,
    rs: *mut f64,
    worksize: usize,
    work: *mut c_void,
    xwork: *mut c_void,
    iwork: *mut i32,
    offp: *mut i32,
    offi: *mut i32,
    offx: *mut c_void,
    nzoff: i32,
}

// Checked against clang -fdump-record-layouts on the vendored klu.h.
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<Common>() == 160 && std::mem::offset_of!(Common, memusage) == 144);
    assert!(size_of::<Numeric>() == 168 && std::mem::offset_of!(Numeric, udiag) == 88);
    assert!(std::mem::offset_of!(Numeric, nzoff) == 160);
};

pub(super) struct Factors {
    common: Common,
    symbolic: *mut sys::KluSymbolic,
    numeric: *mut sys::KluNumeric,
    n: i32,
}

impl Factors {
    pub(super) fn compute(
        a: &Matrix,
        rows: &[f64],
        cols: &[f64],
        stats: &mut Stats,
    ) -> Result<Self> {
        let start = Instant::now();
        let n = rows.len();
        ensure!(
            n > 0 && n <= 46340 && a.shape() == (n, n) && cols.len() == n,
            "KLU requires square input fitting 32-bit indices"
        );
        let mut ap = Vec::with_capacity(n + 1);
        let mut ai = Vec::new();
        let mut ax = Vec::new();
        let mut one_norm = 0_f64;
        ap.push(0_i32);
        for j in 0..n {
            let mut sum = 0.;
            for i in 0..n {
                let v = a[(i, j)];
                if v != 0. {
                    ai.push(i as i32);
                    let scaled = v * rows[i] * cols[j];
                    ensure!(
                        scaled.is_finite() && scaled != 0.,
                        "KLU: lost coefficient ({i},{j}) during scaling"
                    );
                    sum += scaled.abs();
                    ax.push(scaled);
                }
            }
            one_norm = one_norm.max(sum);
            ap.push(ai.len() as i32);
        }
        stats.csc += start.elapsed();
        ensure!(!ax.is_empty(), "KLU: zero matrix");
        let mut f = Self {
            common: Common::default(),
            symbolic: ptr::null_mut(),
            numeric: ptr::null_mut(),
            n: n as i32,
        };
        // SAFETY: Common matches the pinned C ABI. The n+1 column pointers
        // delimit sorted, unique, in-bounds rows, and Ax and Ai have equal
        // length <= n*n <= i32::MAX. Neither call retains the input arrays.
        unsafe {
            ensure!(
                sys::klu_defaults(f.common.raw()) != 0,
                "KLU defaults failed"
            );
            f.common.scale = 0; // already equilibrated as in the dense baseline
            let start = Instant::now();
            f.symbolic = sys::klu_analyze(f.n, ap.as_ptr(), ai.as_ptr(), f.common.raw());
            stats.symbolic += start.elapsed();
            ensure!(
                !f.symbolic.is_null() && f.common.status == 0,
                "KLU analysis failed: status {}",
                f.common.status
            );
            let start = Instant::now();
            f.numeric = sys::klu_factor(
                ap.as_ptr(),
                ai.as_ptr(),
                ax.as_mut_ptr(),
                f.symbolic,
                f.common.raw(),
            );
            stats.factor += start.elapsed();
            ensure!(
                !f.numeric.is_null() && f.common.status == 0,
                "KLU factor failed: status {}, column {}",
                f.common.status,
                f.common.singular_col
            );
        }
        // SAFETY: successfully factorized, real KLU numeric object owns an
        // n-entry U diagonal and row permutation. Neither outlives `f`.
        let (pivot, row, nnz) = unsafe {
            let num = &*f.numeric.cast::<Numeric>();
            let diag = std::slice::from_raw_parts(num.udiag, n);
            let mut k = 0;
            for (j, value) in diag.iter().enumerate() {
                ensure!(value.is_finite(), "KLU: invalid pivot {j}");
                if value.abs() < diag[k].abs() {
                    k = j;
                }
            }
            (
                diag[k].abs(),
                *num.index[0].add(k),
                (num.lnz - num.n + num.unz + num.nzoff) as usize,
            )
        };
        let roundoff = n as f64 * f64::EPSILON;
        ensure!(
            pivot > roundoff,
            "KLU: equation row {row}: unstable pivot {pivot}"
        );
        // Same exact inverse 1-norm check as dense, with one scratch column.
        let start = Instant::now();
        let mut column = vec![0.; n];
        let mut inverse_norm = 0_f64;
        for j in 0..n {
            column.fill(0.);
            column[j] = 1.;
            f.solve(&mut column)?;
            let sum = column.iter().map(|v| v.abs()).sum::<f64>();
            ensure!(sum.is_finite(), "KLU: nonfinite inverse column {j}");
            inverse_norm = inverse_norm.max(sum);
        }
        let rcond = (one_norm * inverse_norm).recip();
        stats.condition += start.elapsed();
        ensure!(
            rcond.is_finite() && rcond > 16. * roundoff,
            "KLU: equation row {row}: ill-conditioned scaled matrix, rcond = {rcond}"
        );
        stats.min_pivot = Some(stats.min_pivot.map_or(pivot, |v| v.min(pivot)));
        stats.min_rcond = Some(stats.min_rcond.map_or(rcond, |v| v.min(rcond)));
        stats.input_nnz += ax.len();
        stats.factor_nnz += nnz;
        stats.peak_native_bytes = stats.peak_native_bytes.max(f.common.mempeak);
        Ok(f)
    }

    pub(super) fn bytes(&self) -> usize {
        self.common.memusage
    }

    pub(super) fn solve(&mut self, x: &mut [f64]) -> Result<()> {
        ensure!(x.len() == self.n as usize, "KLU: RHS dimension mismatch");
        // SAFETY: handles belong to the same successful factorization, `x`
        // is exactly one full RHS, and &mut self gives exclusive workspace.
        let ok = unsafe {
            sys::klu_solve(
                self.symbolic,
                self.numeric,
                self.n,
                1,
                x.as_mut_ptr(),
                self.common.raw(),
            )
        };
        ensure!(
            ok != 0 && self.common.status == 0,
            "KLU solve failed: status {}",
            self.common.status
        );
        Ok(())
    }
}

impl Drop for Factors {
    fn drop(&mut self) {
        // SAFETY: unique owner; partial construction may leave either handle null.
        unsafe {
            if !self.numeric.is_null() {
                sys::klu_free_numeric(&mut self.numeric, self.common.raw());
            }
            if !self.symbolic.is_null() {
                sys::klu_free_symbolic(&mut self.symbolic, self.common.raw());
            }
        }
    }
}
