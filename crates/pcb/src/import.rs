//! 只读导入 KiCad 8/9。保留源文件的坐标轴、网络名和对象 ID。
//! 检查用的 Board 可能带错误诊断，求解前必须拦截受影响的网络。
mod footprint;
mod sexpr;
mod shapes;

use crate::{Board, Copper, Diagnostic, Hole, Layer, Pad, Point, Ring, digest};
use geo::Intersects;
use sexpr::Expr;
use shapes::{board_outline, points, polygon, rotate, rounded_rect, track};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, Diagnostic>;

fn error(code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(
        code,
        "import",
        message,
        "请在 KiCad 中检查对应对象，修复后用支持的版本重新保存",
    )
}

pub fn kicad(bytes: &[u8]) -> Result<Board> {
    let root = sexpr::parse(bytes)?;
    let version = root.field("version")?.need(1)?;
    let mut diagnostics = vec![];
    if !matches!(version, "20240108" | "20241229") {
        diagnostics.push(error(
            "pcb.unsupported_version",
            format!("未验证 KiCad 文件版本 {version}，仅允许检查"),
        ));
    }
    let layers = stackup(&root)?;
    if !matches!(layers.len(), 2 | 4) {
        diagnostics.push(error(
            "pcb.unsupported_layer_count",
            format!("仅支持双层和四层板，当前有 {} 个铜层", layers.len()),
        ));
    }
    let outline = match board_outline(&root) {
        Ok(outline) => outline,
        Err(err) => {
            diagnostics.push(err);
            vec![]
        }
    };
    let mut reader = Reader {
        board: Board {
            version: version.into(),
            sha256: digest(bytes),
            thickness_m: root
                .child("general")
                .and_then(|g| g.child("thickness"))
                .map(|t| t.size(1))
                .transpose()?,
            layers,
            outline,
            copper: vec![],
            holes: vec![],
            ties: vec![],
            diagnostics,
            footprints: root.all("footprint").count(),
            zones: root.all("zone").count(),
        },
        nets: BTreeMap::new(),
        ids: BTreeSet::new(),
        optional_rings: BTreeMap::new(),
        vertices: 0,
    };
    for n in root.all("net") {
        let id = n.need(1)?;
        if reader.nets.insert(id, n.need(2)?).is_some() {
            return Err(n.invalid("网络编号重复"));
        }
    }
    for node in root.items() {
        let parsed = match node.tag() {
            "segment" | "arc" => reader.track(node),
            "via" => reader.via(node),
            "zone" => reader.zone(node),
            "footprint" => reader.footprint(node),
            name if name.starts_with("gr_") && node.value("layer").is_some_and(is_copper) => {
                let id = reader.id(node)?;
                reader.unsupported(node, &id, None);
                Ok(())
            }
            _ => Ok(()),
        };
        parsed.map_err(|mut d| {
            if d.object.is_none() {
                d.object = node.value("uuid").map(str::to_owned);
            }
            d
        })?;
    }
    reader.remove_unused_rings();
    Ok(reader.board)
}

fn is_copper(name: &str) -> bool {
    name.ends_with(".Cu")
}

fn stackup(root: &Expr<'_>) -> Result<Vec<Layer>> {
    // KiCad 9 的层号不同于物理层序，B.Cu 的编号小于两内层。
    let mut layers: Vec<_> = root
        .field("layers")?
        .items()
        .iter()
        .filter_map(|l| l.arg(1))
        .filter(|s| is_copper(s))
        .map(|s| Layer {
            name: s.into(),
            z_m: None,
            thickness_m: None,
        })
        .collect();
    if layers.len() < 2
        || layers.len() > 32
        || layers[0].name != "F.Cu"
        || layers.last().unwrap().name != "B.Cu"
        || layers
            .iter()
            .map(|l| &l.name)
            .collect::<BTreeSet<_>>()
            .len()
            != layers.len()
    {
        return Err(error("pcb.invalid_stackup", "铜层声明缺失、顺序错误或重复"));
    }
    let Some(stack) = root.child("setup").and_then(|s| s.child("stackup")) else {
        return Ok(layers);
    };
    let mut index = 0;
    let mut z = Some(0.);
    let mut previous = None;
    let mut dielectric = false;
    for entry in stack.all("layer") {
        let name = entry.need(1)?;
        if is_copper(name) {
            let layer = layers
                .get_mut(index)
                .filter(|l| l.name == name)
                .ok_or_else(|| entry.invalid("叠层与板面声明的层序不一致"))?;
            let t = entry.child("thickness").map(|v| v.size(1)).transpose()?;
            if index > 0 {
                z = match (z, previous, t, dielectric) {
                    (Some(z), Some(a), Some(b), true) => Some(z + 0.5 * (a + b)),
                    _ => None,
                };
            }
            layer.z_m = z;
            layer.thickness_m = t;
            previous = t;
            dielectric = false;
            index += 1;
        } else if name.starts_with("dielectric ") {
            let mut thicknesses = entry.all("thickness").peekable();
            if thicknesses.peek().is_none() {
                z = None;
            }
            for t in thicknesses {
                let height = t.size(1)?;
                z = z.map(|z| z + height);
            }
            dielectric = true;
        }
    }
    if index != layers.len() {
        return Err(error("pcb.invalid_stackup", "叠层未列全所有铜层"));
    }
    Ok(layers)
}

struct Reader<'a> {
    board: Board,
    nets: BTreeMap<&'a str, &'a str>,
    ids: BTreeSet<String>,
    optional_rings: BTreeMap<String, bool>,
    vertices: usize,
}

impl Reader<'_> {
    fn id(&mut self, node: &Expr<'_>) -> Result<String> {
        let id = match node.value("uuid") {
            Some(id) if !id.is_empty() => id.to_owned(),
            _ => {
                let id = format!("{}#{}", node.tag(), self.ids.len() + 1);
                self.board.diagnostics.push(
                    error(
                        "pcb.missing_uuid",
                        "源对象没有 UUID，使用本次文件内的序号定位",
                    )
                    .at(&id)
                    .warning(),
                );
                id
            }
        };
        if !self.ids.insert(id.clone()) {
            return Err(error("pcb.duplicate_id", "导电对象 UUID 重复").at(id));
        }
        Ok(id)
    }
    fn layer(&self, name: &str) -> Result<usize> {
        self.board
            .layers
            .iter()
            .position(|l| l.name == name)
            .ok_or_else(|| error("pcb.invalid_layer", format!("未声明铜层 {name}")))
    }
    fn net(&self, node: &Expr<'_>) -> Result<String> {
        let Some(net) = node.child("net") else {
            return Ok(String::new());
        };
        let id = net.need(1)?;
        let name = match self.nets.get(id) {
            Some(&name) => name,
            None if id == "0" => "",
            _ => return Err(node.invalid("网络编号未声明")),
        };
        if net
            .arg(2)
            .or_else(|| node.value("net_name"))
            .is_some_and(|value| value != name)
        {
            return Err(node.invalid("网络名和编号不匹配"));
        }
        Ok(name.into())
    }
    fn unsupported(&mut self, node: &Expr<'_>, id: &str, net: Option<&str>) {
        let mut d = error(
            "pcb.unsupported_object",
            format!("暂不支持 {} 类型的导电结构", node.tag()),
        )
        .at(id);
        if let Some(n) = net.filter(|n| !n.is_empty()) {
            d = d.on_net(n);
        }
        self.board.diagnostics.push(d);
    }
    fn push(&mut self, copper: Copper) -> Result<()> {
        self.vertices += copper.polygon.len();
        if self.vertices > 4_000_000 {
            return Err(error("pcb.import_limit", "版图离散顶点超过 400 万个"));
        }
        if copper.polygon.len() < 3 {
            return Err(error("pcb.invalid_shape", "铜面轮廓退化").at(copper.id));
        }
        self.board.copper.push(copper);
        Ok(())
    }
    fn track(&mut self, node: &Expr<'_>) -> Result<()> {
        let id = self.id(node)?;
        self.push(Copper {
            id,
            layer: self.layer(node.field("layer")?.need(1)?)?,
            net: self.net(node)?,
            kind: node.tag().into(),
            polygon: track(node)?,
            pad: None,
        })
    }
    fn drill(
        &mut self,
        node: &Expr<'_>,
        id: &str,
        center: Point,
        net: &str,
        plated: bool,
    ) -> Result<()> {
        let diameter_m = node.field("drill")?.size(1)?;
        self.board.holes.push(Hole {
            id: id.to_owned(),
            center,
            diameter_m,
            plated,
            layers: [0, self.board.layers.len() - 1],
            net: net.into(),
        });
        if plated && node.value("remove_unused_layers") == Some("yes") {
            self.optional_rings
                .insert(id.into(), node.value("keep_end_layers") == Some("yes"));
        }
        Ok(())
    }
    fn via(&mut self, node: &Expr<'_>) -> Result<()> {
        let id = self.id(node)?;
        let net = self.net(node)?;
        let span = node.field("layers")?;
        if node.arg(1).is_some()
            || span.arg(1) != Some("F.Cu")
            || span.arg(2) != Some("B.Cu")
            || node.child("padstack").is_some()
        {
            self.unsupported(node, &id, Some(&net));
            return Ok(());
        }
        let center = node.field("at")?.point()?;
        let d = node.field("size")?.size(1)?;
        if node.field("drill")?.size(1)? >= d {
            return Err(node.invalid("过孔没有有效铜环"));
        }
        self.drill(node, &id, center, &net, true)?;
        let ring = rounded_rect(center, [d, d], 0.5 * d, 0.)?;
        for layer in 0..self.board.layers.len() {
            self.push(Copper {
                id: id.clone(),
                net: net.clone(),
                layer,
                kind: "via".into(),
                polygon: ring.clone(),
                pad: None,
            })?;
        }
        Ok(())
    }
    fn remove_unused_rings(&mut self) {
        if self.optional_rings.is_empty() {
            return;
        }
        // 只移除环，不截断贯穿孔壁。热焊盘连接由实填辐条参与判断。
        let copper = &self.board.copper;
        let mut remove = BTreeSet::new();
        for (i, item) in copper.iter().enumerate() {
            let Some(&keep_ends) = self.optional_rings.get(&item.id) else {
                continue;
            };
            if keep_ends && (item.layer == 0 || item.layer + 1 == self.board.layers.len()) {
                continue;
            }
            let ring = polygon(&item.polygon);
            if !copper.iter().any(|other| {
                other.layer == item.layer
                    && other.net == item.net
                    && other.id != item.id
                    && !self.optional_rings.contains_key(&other.id)
                    && polygon(&other.polygon).intersects(&ring)
            }) {
                remove.insert(i);
            }
        }
        let mut i = 0;
        self.board.copper.retain(|_| {
            i += 1;
            !remove.contains(&(i - 1))
        });
    }
    fn zone(&mut self, node: &Expr<'_>) -> Result<()> {
        let id = self.id(node)?;
        if node.child("placement").is_some() || node.child("keepout").is_some() {
            self.board.diagnostics.push(
                error("pcb.rule_zone", "已排除布置区或禁布区")
                    .at(id)
                    .warning(),
            );
            return Ok(());
        }
        let net = self.net(node)?;
        if node.child("filled_polygon").is_none() {
            let mut outside = !self.board.outline.is_empty() && node.child("polygon").is_some();
            for outline in node.all("polygon") {
                let region = polygon(&points(outline)?);
                if self
                    .board
                    .outline
                    .iter()
                    .any(|r| polygon(r).intersects(&region))
                {
                    outside = false;
                }
            }
            let issue = if outside {
                error("pcb.outside_zone", "未填充区完全位于板外，已排除").warning()
            } else {
                Diagnostic::new(
                    "pcb.unfilled_zone",
                    "import",
                    "导电区缺少真实填充结果",
                    "请在 KiCad 中重新铺铜并保存版图",
                )
            };
            self.board.diagnostics.push(issue.at(id).on_net(net));
            return Ok(());
        }
        for fill in node.all("filled_polygon") {
            let name = fill
                .value("layer")
                .or_else(|| node.value("layer"))
                .ok_or_else(|| node.invalid("填充多边形缺少层名"))?;
            if node.value("layer").is_some_and(|s| s != name)
                || node
                    .child("layers")
                    .is_some_and(|l| !l.items().iter().any(|v| v.text() == Some(name)))
            {
                return Err(node.invalid("填充多边形超出声明层"));
            }
            self.push(Copper {
                id: id.clone(),
                net: net.clone(),
                layer: self.layer(name)?,
                kind: "fill".into(),
                polygon: points(fill)?,
                pad: None,
            })?;
        }
        Ok(())
    }
}
