//! 对矩形热网格做有向线积分。每条边先分到行，再积分被列边界截断的横坐标。
//! 同一算法用于铜、开孔、焊盘和直流三角形，保留斜边及孔洞的实际交叠面积。
use super::*;
use geo::{BoundingRect, MultiPolygon};

#[derive(Clone)]
pub(super) struct Grid {
    pub origin: Point,
    pub size: Point,
    pub nx: usize,
    pub ny: usize,
}

fn strip(lo: f64, hi: f64, max: usize) -> std::ops::Range<usize> {
    (lo.floor() as usize).min(max)..(hi.ceil() as usize).min(max)
}
/// 沿射线从 a 到 b 积分 cell 左边界起的截断宽度。
fn width(a: f64, b: f64) -> f64 {
    if a >= 1. {
        return 1.;
    }
    if b <= 0. {
        return 0.;
    }
    if a >= 0. && b <= 1. {
        return 0.5 * (a + b);
    }
    let x = a.max(0.);
    let y = b.min(1.);
    ((y - x) * (y + x) * 0.5 + (b - 1.).max(0.)) / (b - a)
}

impl Grid {
    pub fn new(outline: &MultiPolygon, edge: f64) -> Result<Self> {
        let bounds = outline
            .bounding_rect()
            .ok_or_else(|| err("outline", "缺少热分析所需的板框"))?;
        if ![bounds.width(), bounds.height(), edge]
            .into_iter()
            .all(positive)
        {
            return Err(err("edgeM", "板框和热网格长度须为有限正数"));
        }
        let nx = (bounds.width() / edge - 1e-10).ceil().max(1.) as usize;
        let ny = (bounds.height() / edge - 1e-10).ceil().max(1.) as usize;
        Ok(Self {
            origin: bounds.min().into(),
            size: [bounds.width() / nx as f64, bounds.height() / ny as f64],
            nx,
            ny,
        })
    }
    pub fn len(&self) -> usize {
        self.nx * self.ny
    }
    pub fn area(&self) -> f64 {
        self.size[0] * self.size[1]
    }
    pub fn center(&self, i: usize) -> Point {
        [
            self.origin[0] + ((i % self.nx) as f64 + 0.5) * self.size[0],
            self.origin[1] + ((i / self.nx) as f64 + 0.5) * self.size[1],
        ]
    }
    fn unit(&self, p: Point) -> Point {
        [
            (p[0] - self.origin[0]) / self.size[0],
            (p[1] - self.origin[1]) / self.size[1],
        ]
    }

    fn add_edge(&self, a: Point, b: Point, rows: &mut impl FnMut(usize, f64, f64, f64)) {
        if a[1] == b[1] {
            return;
        }
        let sign = if a[1] < b[1] { 1. } else { -1. };
        let (p, q) = if sign > 0. { (a, b) } else { (b, a) };
        let x = |y: f64| p[0] + (q[0] - p[0]) * ((y - p[1]) / (q[1] - p[1]));
        for j in strip(p[1], q[1], self.ny) {
            let y0 = p[1].max(j as f64);
            let y1 = q[1].min((j + 1) as f64);
            let (x0, x1) = (x(y0), x(y1));
            rows(j * self.nx, x0.min(x1), x0.max(x1), sign * (y1 - y0));
        }
    }

    pub fn areas(&self, shape: &MultiPolygon, cancel: &AtomicBool) -> Result<Vec<f64>> {
        let mut acc = vec![0.; self.len()];
        let mut diff = vec![0.; self.len()];
        for (i, p) in shape.0.iter().enumerate() {
            if i % 128 == 0 {
                poll(cancel)?
            }
            for line in std::iter::once(p.exterior()).chain(p.interiors()) {
                for pair in line.0.windows(2) {
                    let a = self.unit(pair[0].into());
                    let b = self.unit(pair[1].into());
                    self.add_edge(a, b, &mut |row, l, r, dy| {
                        // 列的右边界在 l 左侧时，整条分段贡献 dy。
                        let end = (l.floor() as usize).min(self.nx);
                        if end > 0 {
                            diff[row] += dy;
                            if end < self.nx {
                                diff[row + end] -= dy;
                            }
                        }
                        for x in strip(l, r, self.nx) {
                            acc[row + x] += dy * width(l - x as f64, r - x as f64);
                        }
                    });
                }
            }
        }
        let mut sum = 0.;
        for (k, a) in acc.iter_mut().enumerate() {
            if k % self.nx == 0 {
                sum = 0.;
            }
            sum += diff[k];
            *a = (*a + sum).abs().clamp(0., 1.) * self.area();
        }
        Ok(acc)
    }

    /// 热源投影按每个三角形独立积分。小单元全在同一格时避免重复裁剪。
    pub fn triangle(
        &self,
        points: [Point; 3],
        mut emit: impl FnMut(usize, f64) -> Result<()>,
    ) -> Result<()> {
        let p = points.map(|v| self.unit(v));
        let xr = strip(
            p[0][0].min(p[1][0]).min(p[2][0]),
            p[0][0].max(p[1][0]).max(p[2][0]),
            self.nx,
        );
        let mut yr = strip(
            p[0][1].min(p[1][1]).min(p[2][1]),
            p[0][1].max(p[1][1]).max(p[2][1]),
            self.ny,
        );
        if xr.len().saturating_mul(yr.len()) > 500_000 {
            return Err(err("mesh", "单一直流单元覆盖热网格过大，请调整网格"));
        }
        // 使用格内相对坐标，避免小三角形在绝对坐标下相消。
        for y in yr.by_ref() {
            for x in xr.clone() {
                let mut part = 0.;
                for edge in 0..3 {
                    let (a, b) = (p[edge], p[(edge + 1) % 3]);
                    if a[1] == b[1] {
                        continue;
                    }
                    let lo = a[1].min(b[1]).max(y as f64);
                    let hi = a[1].max(b[1]).min(y as f64 + 1.);
                    if hi <= lo {
                        continue;
                    }
                    let f =
                        |v: f64| (a[0] - x as f64) + (b[0] - a[0]) * ((v - a[1]) / (b[1] - a[1]));
                    let (u, v) = (f(lo), f(hi));
                    part += (hi - lo) * (b[1] - a[1]).signum() * width(u.min(v), u.max(v));
                }
                let area = part.abs() * self.area();
                if area > 0. {
                    emit(y * self.nx + x, area)?;
                }
            }
        }
        Ok(())
    }

    /// 返回穿过右边或下边的板材实际宽度，开槽与钻孔不导热。
    pub fn edges(
        &self,
        shape: &MultiPolygon,
        axis: usize,
        cancel: &AtomicBool,
    ) -> Result<Vec<f64>> {
        let (m, n) = if axis == 0 {
            (self.nx, self.ny)
        } else {
            (self.ny, self.nx)
        };
        let mut crossings = vec![vec![]; m];
        for p in &shape.0 {
            poll(cancel)?;
            for ring in std::iter::once(p.exterior()).chain(p.interiors()) {
                for line in ring.0.windows(2) {
                    let mut a = self.unit(line[0].into());
                    let mut b = self.unit(line[1].into());
                    if a[axis] > b[axis] {
                        std::mem::swap(&mut a, &mut b)
                    }
                    if a[axis] == b[axis] {
                        continue;
                    }
                    let start = (a[axis].floor() as usize).saturating_add(1);
                    let end = (b[axis].floor() as usize).min(m - 1);
                    for (k, list) in crossings.iter_mut().enumerate().take(end + 1).skip(start) {
                        let t = (k as f64 - a[axis]) / (b[axis] - a[axis]);
                        list.push(a[1 - axis] + t * (b[1 - axis] - a[1 - axis]));
                    }
                }
            }
        }
        let mut out = vec![0.; self.len()];
        for (i, mut line) in crossings.into_iter().enumerate().skip(1) {
            line.sort_by(f64::total_cmp);
            for pair in line.chunks_exact(2) {
                for j in strip(pair[0], pair[1], n) {
                    let idx = if axis == 0 {
                        j * self.nx + i - 1
                    } else {
                        (i - 1) * self.nx + j
                    };
                    out[idx] +=
                        (pair[1].min((j + 1) as f64) - pair[0].max(j as f64)) * self.size[1 - axis];
                }
            }
        }
        Ok(out)
    }

    /// 外轮廓和开槽侧面积按边段真实长度分配。钻孔内壁单独建模。
    pub fn perimeter(&self, outline: &MultiPolygon) -> Vec<f64> {
        let mut edge = vec![0.; self.len()];
        for polygon in &outline.0 {
            for ring in std::iter::once(polygon.exterior()).chain(polygon.interiors()) {
                for line in ring.0.windows(2) {
                    let p = self.unit(line[0].into());
                    let q = self.unit(line[1].into());
                    let len = (line[1].x - line[0].x).hypot(line[1].y - line[0].y);
                    let mut cuts = vec![0., 1.];
                    for k in 0..2 {
                        if q[k] == p[k] {
                            continue;
                        }
                        for val in
                            (p[k].min(q[k]).ceil() as usize)..=(p[k].max(q[k]).floor() as usize)
                        {
                            let f = (val as f64 - p[k]) / (q[k] - p[k]);
                            if f > 0. && f < 1. {
                                cuts.push(f);
                            }
                        }
                    }
                    cuts.sort_by(f64::total_cmp);
                    for ts in cuts.windows(2) {
                        let at = |i: usize| p[i] + (q[i] - p[i]) * (ts[0] + ts[1]) / 2.;
                        let col = (at(0).floor() as usize).min(self.nx - 1);
                        let row = (at(1).floor() as usize).min(self.ny - 1);
                        edge[row * self.nx + col] += len * (ts[1] - ts[0]);
                    }
                }
            }
        }
        edge
    }
}
