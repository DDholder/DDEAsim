use crate::*;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Coupon {
    case_id: String,
    length_m: f64,
    width_m: f64,
    thickness_m: f64,
    neck_length_m: Option<f64>,
    neck_width_m: Option<f64>,
}

/// 试片只读取几何与厚度。参考值不参与网格生成、边界施加或求解。
pub fn read_board(bytes: &[u8]) -> Result<Board, Diagnostic> {
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return import::kicad(bytes);
    }
    let c: Coupon =
        serde_json::from_slice(bytes).map_err(|_| invalid("boardPath", "无法读取铜条试片尺寸"))?;
    let (l, w) = (c.length_m, c.width_m);
    if !(l > 0. && w > 0. && valid_thickness(c.thickness_m)) {
        return Err(invalid("boardPath", "铜条尺寸无效"));
    }
    let polygon = match (c.case_id.as_str(), c.neck_length_m, c.neck_width_m) {
        ("PCB-T01", None, None) => vec![[0., 0.], [l, 0.], [l, w], [0., w]],
        ("PCB-V07", Some(nl), Some(nw)) if nl > 0. && nl < l && nw > 0. && nw < w => {
            let (x, y) = ((l - nl) / 2., (w - nw) / 2.);
            vec![
                [0., 0.],
                [x, 0.],
                [x, y],
                [l - x, y],
                [l - x, 0.],
                [l, 0.],
                [l, w],
                [l - x, w],
                [l - x, w - y],
                [x, w - y],
                [x, w],
                [0., w],
            ]
        }
        _ => return Err(invalid("boardPath", "试片编号或缩颈尺寸无效")),
    };
    Ok(Board {
        version: c.case_id,
        sha256: digest(bytes),
        thickness_m: Some(c.thickness_m),
        layers: vec![Layer {
            name: "F.Cu".into(),
            z_m: Some(0.),
            thickness_m: Some(c.thickness_m),
        }],
        outline: vec![polygon.clone()],
        copper: vec![Copper {
            id: "strip".into(),
            net: "Cu".into(),
            layer: 0,
            kind: "strip".into(),
            polygon,
            pad: None,
        }],
        holes: vec![],
        ties: vec![],
        diagnostics: vec![],
        footprints: 0,
        zones: 0,
    })
}
