//! 采用 KiCad 的 1 nm 固定格，避免按单次包围盒重新量化同一条接触边。
use geo::{BooleanOps, LineString, MultiPolygon, Polygon};
pub(crate) use i_overlay::core::overlay_rule::OverlayRule as Rule;
use i_overlay::{
    core::{
        fill_rule::FillRule,
        overlay::{Overlay, ShapeType},
    },
    i_float::int::point::IntPoint,
};

fn add(data: &mut Overlay, shape: &impl BooleanOps<Scalar = f64>, side: ShapeType) {
    for ring in shape.rings() {
        data.add_path_iter(
            ring.0
                .iter()
                .map(|p| IntPoint::new((p.x * 1e9).round() as i32, (p.y * 1e9).round() as i32)),
            side,
        );
    }
}
fn finish(mut data: Overlay, op: Rule) -> MultiPolygon<f64> {
    let polygons = data
        .overlay(op, FillRule::NonZero)
        .into_iter()
        .map(|contours| {
            let mut rings = contours.into_iter().map(|r| {
                LineString::from_iter(
                    r.into_iter()
                        .map(|p| (p.x as f64 * 1e-9, p.y as f64 * 1e-9)),
                )
            });
            Polygon::new(rings.next().unwrap(), rings.collect())
        })
        .collect();
    MultiPolygon::new(polygons)
}
pub(crate) fn merge<'a>(shapes: impl Iterator<Item = &'a Polygon<f64>>) -> MultiPolygon<f64> {
    let mut data = Overlay::new(0);
    for p in shapes {
        add(&mut data, p, ShapeType::Subject);
    }
    finish(data, Rule::Subject)
}
pub(crate) fn cut(
    a: &MultiPolygon<f64>,
    b: &impl BooleanOps<Scalar = f64>,
    op: Rule,
) -> MultiPolygon<f64> {
    let mut data = Overlay::new(0);
    add(&mut data, a, ShapeType::Subject);
    add(&mut data, b, ShapeType::Clip);
    finish(data, op)
}
