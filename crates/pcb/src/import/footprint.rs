//! 封装内的局部坐标在 KiCad 板文件里已按放置面翻转。
//! 焊盘中心随封装旋转，焊盘 at 的角度是绝对角，不能再叠加封装角。
use super::{
    Copper, Expr, Pad, Reader, Result, error, is_copper, points, polygon, rotate, rounded_rect,
};
use geo::Intersects;
use std::collections::BTreeSet;

impl Reader<'_> {
    pub(super) fn footprint(&mut self, fp: &Expr<'_>) -> Result<()> {
        let at = fp.field("at")?;
        let reference = fp
            .all("property")
            .find(|x| x.arg(1) == Some("Reference"))
            .and_then(|x| x.arg(2))
            .or_else(|| {
                fp.all("fp_text")
                    .find(|x| x.arg(1) == Some("reference"))
                    .and_then(|x| x.arg(2))
            })
            .unwrap_or_default();
        let start = self.board.copper.len();
        for node in fp.all("pad") {
            self.pad(node, at, reference, fp.value("path"))
                .map_err(|mut d| {
                    d.object = node.value("uuid").map(str::to_owned);
                    d
                })?;
        }
        let pads = start..self.board.copper.len();
        let mut groups = vec![];
        if let Some(declaration) = fp.child("net_tie_pad_groups") {
            for group in declaration.items().iter().skip(1) {
                let mut ids = vec![];
                let names = group.text().ok_or_else(|| fp.invalid("铜桥分组格式错误"))?;
                for name in names.split(',').map(str::trim) {
                    let pad = self.board.copper[pads.clone()]
                        .iter()
                        .find(|c| c.pad.as_ref().is_some_and(|p| p.pin == name))
                        .ok_or_else(|| fp.invalid("铜桥引用了不存在的焊盘"))?;
                    if ids.contains(&pad.id) {
                        return Err(fp.invalid("铜桥重复引用同一焊盘"));
                    }
                    ids.push(pad.id.clone());
                }
                if ids.len() < 2 {
                    return Err(fp.invalid("铜桥分组至少需要两个焊盘"));
                }
                groups.push(ids);
            }
        }
        for node in fp.items() {
            let Some(name) = node.value("layer") else {
                continue;
            };
            if node.tag() == "property" || (!is_copper(name) && name != "Edge.Cuts") {
                continue;
            }
            let id = self.id(node)?;
            if node.tag() != "fp_poly"
                || !is_copper(name)
                || !matches!(node.value("fill"), Some("yes" | "solid"))
                || node
                    .child("stroke")
                    .and_then(|s| s.child("width"))
                    .is_some_and(|w| w.number(1).ok() != Some(0.))
            {
                self.unsupported(node, &id, None);
                continue;
            }
            let layer = self.layer(name)?;
            let origin = at.point()?;
            let angle = at.angle()?;
            let ring: Vec<_> = points(node)?
                .into_iter()
                .map(|p| rotate(p, origin, angle))
                .collect();
            let shape = polygon(&ring);
            let touched: Vec<_> = self.board.copper[pads.clone()]
                .iter()
                .filter(|c| c.layer == layer && shape.intersects(&polygon(&c.polygon)))
                .collect();
            let net = touched.first().map(|c| c.net.clone()).unwrap_or_default();
            if let Some(group) = groups
                .iter_mut()
                .find(|g| touched.len() >= 2 && touched.iter().all(|c| g.contains(&c.id)))
            {
                group.push(id.clone());
            } else if touched.iter().any(|c| c.net != net) {
                self.board.diagnostics.push(
                    error(
                        "pcb.net_conflict",
                        format!(
                            "{reference} 存在未声明的跨网铜桥，涉及 {}",
                            touched
                                .iter()
                                .map(|c| c.net.as_str())
                                .collect::<Vec<_>>()
                                .join("、")
                        ),
                    )
                    .at(&id),
                );
            }
            self.push(Copper {
                id,
                net,
                layer,
                kind: "bridge".into(),
                polygon: ring,
                pad: None,
            })?;
        }
        self.board.ties.extend(groups);
        Ok(())
    }

    fn pad(
        &mut self,
        node: &Expr<'_>,
        at: &Expr<'_>,
        reference: &str,
        path: Option<&str>,
    ) -> Result<()> {
        let plated = node.need(2)? == "thru_hole";
        let non_plated = node.need(2)? == "np_thru_hole";
        let mut layers = BTreeSet::new();
        for name in node
            .field("layers")?
            .items()
            .iter()
            .skip(1)
            .filter_map(Expr::text)
        {
            match name {
                "*.Cu" => layers.extend(0..self.board.layers.len()),
                "F&B.Cu" => layers.extend([0, self.board.layers.len() - 1]),
                name if is_copper(name) => {
                    layers.insert(self.layer(name)?);
                }
                _ => {}
            }
        }
        if layers.is_empty() && !plated && !non_plated {
            return Ok(());
        }
        let id = self.id(node)?;
        let net = self.net(node)?;
        let pos = node.field("at")?;
        let center = rotate(pos.point()?, at.point()?, at.angle()?);
        let width = node.field("size")?.size(1)?;
        let height = node.field("size")?.size(2)?;
        let short = width.min(height);
        if node
            .child("drill")
            .is_some_and(|d| d.arg(1) == Some("oval") || d.child("offset").is_some())
            || node.child("chamfer").is_some()
            || node.child("padstack").is_some()
            || !matches!(
                node.need(2)?,
                "smd" | "thru_hole" | "np_thru_hole" | "connect"
            )
        {
            self.unsupported(node, &id, Some(&net));
            return Ok(());
        }
        if plated || non_plated {
            if plated && node.field("drill")?.size(1)? >= short {
                return Err(node.invalid("通孔焊盘没有有效铜环"));
            }
            self.drill(node, &id, center, &net, plated)?;
            if non_plated {
                return Ok(());
            }
        }
        let radius = match node.need(3)? {
            "circle" if width == height => width * 0.5,
            "oval" => short * 0.5,
            "rect" => 0.,
            "roundrect" => {
                let ratio = node.field("roundrect_rratio")?.number(1)?;
                if !(0.0..=0.5).contains(&ratio) {
                    return Err(node.invalid("圆角比例超出范围"));
                }
                ratio * short
            }
            _ => {
                self.unsupported(node, &id, Some(&net));
                return Ok(());
            }
        };
        let ring = rounded_rect(center, [width, height], radius, pos.angle()?)?;
        let pad = Pad {
            reference: reference.into(),
            pin: node.need(1)?.into(),
            center,
            schematic_path: path.map(str::to_owned),
        };
        for layer in layers {
            self.push(Copper {
                id: id.clone(),
                net: net.clone(),
                layer,
                kind: "pad".into(),
                polygon: ring.clone(),
                pad: Some(pad.clone()),
            })?;
        }
        Ok(())
    }
}
