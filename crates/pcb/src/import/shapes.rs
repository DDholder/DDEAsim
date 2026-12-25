//! 使用固定轮廓精度。求解档位只改变三角网格，不能重画铜边。
use super::{Expr, Point, Result, Ring, error};
use geo::{Intersects, Polygon, Validation};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

pub(super) fn polygon(points: &[Point]) -> Polygon {
    Polygon::new(points.to_vec().into(), vec![])
}

pub(super) fn rotate([x, y]: Point, [ox, oy]: Point, angle: f64) -> Point {
    let (s, c) = angle.sin_cos();
    [ox + c * x - s * y, oy + s * x + c * y]
}

pub(super) fn points(shape: &Expr<'_>) -> Result<Ring> {
    let mut out = Ring::new();
    for point in shape.field("pts")?.items().iter().skip(1) {
        if point.tag() != "xy" {
            return Err(point.invalid("多边形顶点类型未支持"));
        }
        out.push(point.point()?);
    }
    out.dedup();
    if out.len() > 1 && out.first() == out.last() {
        out.pop();
    }
    if out.len() < 3 {
        return Err(shape.invalid("多边形顶点不足"));
    }
    Ok(out)
}

fn distance(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn rounded_arc(ring: &mut Ring, center: Point, radius: f64, first: f64, sweep: f64) -> Result<()> {
    // 弦高不超过 0.5 µm。单弧设上限，防止异常半径耗尽内存。
    let max_angle = (2.0 * (1. - (0.5e-6 / radius).min(1.)).acos()).min(PI / 8.);
    let count = (sweep.abs() / max_angle).ceil() as usize;
    if !(1..=4096).contains(&count) {
        return Err(error("pcb.invalid_arc", "圆弧退化或超出轮廓精度预算"));
    }
    for i in 0..=count {
        let angle = first + sweep * (i as f64 / count as f64);
        let p = rotate([radius, 0.], center, angle);
        if ring.last().is_none_or(|&q| distance(q, p) > 1e-13) {
            ring.push(p);
        }
    }
    Ok(())
}

fn finish(mut ring: Ring) -> Ring {
    if ring.len() > 1 && distance(ring[0], ring[ring.len() - 1]) < 1e-13 {
        ring.pop();
    }
    ring
}

pub(super) fn rounded_rect(center: Point, [w, h]: Point, radius: f64, angle: f64) -> Result<Ring> {
    let mut ring = Ring::new();
    for (i, (x, y)) in [(1., 1.), (-1., 1.), (-1., -1.), (1., -1.)]
        .into_iter()
        .enumerate()
    {
        let pivot = [x * (0.5 * w - radius), y * (0.5 * h - radius)];
        if radius > 0. {
            rounded_arc(&mut ring, pivot, radius, i as f64 * FRAC_PI_2, FRAC_PI_2)?;
        } else {
            ring.push(pivot);
        }
    }
    Ok(finish(ring)
        .into_iter()
        .map(|p| rotate(p, center, angle))
        .collect())
}

fn arc_data(node: &Expr<'_>, a: Point, b: Point) -> Result<(Point, f64, f64, f64)> {
    let m = node.field("mid")?.point()?;
    let [x, y] = [m[0] - a[0], m[1] - a[1]];
    let [u, v] = [b[0] - a[0], b[1] - a[1]];
    let det = 2. * (x * v - y * u);
    if det.abs() < 1e-20 {
        return Err(node.invalid("圆弧三点共线"));
    }
    let s = x * x + y * y;
    let t = u * u + v * v;
    let center = [a[0] + (s * v - t * y) / det, a[1] + (t * x - s * u) / det];
    let angle = |p: Point| (p[1] - center[1]).atan2(p[0] - center[0]);
    let start = angle(a);
    let mut sweep = (angle(b) - start).rem_euclid(TAU);
    if det < 0. {
        sweep -= TAU;
    }
    Ok((center, distance(center, a), start, sweep))
}

pub(super) fn track(node: &Expr<'_>) -> Result<Ring> {
    let a = node.field("start")?.point()?;
    let b = node.field("end")?.point()?;
    let width = node.field("width")?.size(1)?;
    let radius = width * 0.5;
    let chord = distance(a, b);
    if chord == 0. {
        return Err(node.invalid("走线端点重合"));
    }
    if node.tag() == "segment" {
        return rounded_rect(
            [(a[0] + b[0]) / 2., (a[1] + b[1]) / 2.],
            [chord + width, width],
            radius,
            (b[1] - a[1]).atan2(b[0] - a[0]),
        );
    }
    let (center, r, start, sweep) = arc_data(node, a, b)?;
    if r <= radius || (sweep.abs() > PI && chord < width) {
        return Err(node.invalid("铜弧内径退化或端帽自交"));
    }
    let mut ring = Ring::new();
    let end = start + sweep;
    let cap = sweep.signum() * PI;
    rounded_arc(&mut ring, center, r + radius, start, sweep)?;
    rounded_arc(&mut ring, b, radius, end, cap)?;
    rounded_arc(&mut ring, center, r - radius, end, -sweep)?;
    rounded_arc(&mut ring, a, radius, start + cap, cap)?;
    Ok(finish(ring))
}

pub(super) fn board_outline(root: &Expr<'_>) -> Result<Vec<Ring>> {
    let mut rings = vec![];
    let mut chains = vec![];
    for node in root
        .items()
        .iter()
        .filter(|x| x.value("layer") == Some("Edge.Cuts"))
    {
        match node.tag() {
            "gr_rect" => {
                let [x, y] = node.field("start")?.point()?;
                let [u, v] = node.field("end")?.point()?;
                rings.push(vec![[x, y], [u, y], [u, v], [x, v]]);
            }
            "gr_circle" => {
                let center = node.field("center")?.point()?;
                let r = distance(center, node.field("end")?.point()?);
                rings.push(rounded_rect(center, [2. * r, 2. * r], r, 0.)?);
            }
            "gr_poly" => rings.push(points(node)?),
            "gr_arc" | "gr_line" => {
                let a = node.field("start")?.point()?;
                let b = node.field("end")?.point()?;
                if a == b {
                    return Err(node.invalid("板框线段退化"));
                }
                let mut chain = vec![a, b];
                if node.tag() == "gr_arc" {
                    let (center, r, start, sweep) = arc_data(node, a, b)?;
                    chain.clear();
                    rounded_arc(&mut chain, center, r, start, sweep)?;
                    // 端点保留原值，避免舍入造成伪间隙。
                    if chain.len() < 2 {
                        return Err(node.invalid("板框弧退化"));
                    }
                    chain[0] = a;
                    *chain.last_mut().unwrap() = b;
                }
                chains.push(chain);
            }
            _ => return Err(node.invalid("板框图元未支持")),
        }
        if chains.len() + rings.len() > 8192 {
            return Err(error("pcb.import_limit", "板框图元过多"));
        }
    }
    while let Some(mut chain) = chains.pop() {
        while chain.first() != chain.last() {
            let end = chain.last();
            let Some(i) = chains
                .iter()
                .position(|s| s.first() == end || s.last() == end)
            else {
                return Err(error("pcb.outline_open", "Edge.Cuts 板框存在未闭合端点"));
            };
            let mut next = chains.swap_remove(i);
            if next.last() == end {
                next.reverse();
            }
            chain.extend(next.into_iter().skip(1));
        }
        chain.pop();
        rings.push(chain);
    }
    if rings.is_empty() {
        return Err(error(
            "pcb.outline_missing",
            "没有找到闭合的 Edge.Cuts 板框",
        ));
    }
    let polygons: Vec<_> = rings.iter().map(|r| polygon(r)).collect();
    for (i, p) in polygons.iter().enumerate() {
        if !p.is_valid()
            || polygons[..i]
                .iter()
                .any(|q| q.exterior().intersects(p.exterior()))
        {
            return Err(error(
                "pcb.invalid_outline",
                "板框或开槽边界退化、自交或相互接触",
            ));
        }
    }
    Ok(rings)
}
