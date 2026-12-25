use super::*;
use crate::geometry::shape;
use geo::{Area, BooleanOps, Intersects};
use std::collections::BTreeMap;

/// 同时保留第一相的高侧、开关节点、共源和回流段。四段按回路方向串联。
pub fn eka_study(board: &Board) -> Result<ParasiticStudy> {
    eka_phase_study(board, 1)
}

/// 按原理图分图实例绑定整相端口，另核对 L101 / L201 的两个电气端点。
/// 两相分别提取，共用参考铜面不能重复累加。
pub fn eka_phase_study(board: &Board, phase: usize) -> Result<ParasiticStudy> {
    if !(1..=2).contains(&phase) {
        return Err(problem("phase", "EKA 只有第一相与第二相"));
    }
    let switch_net = format!("/Buck Stage {phase}/HS");
    let source_net = format!("Net-(NT{phase}01-Pad1)");
    let high = format!("Q{phase}01");
    let low = format!("Q{phase}02");
    let cap = format!("C{phase}03");
    let shunt = format!("R{phase}03");
    let coil = format!("L{phase}01");
    let mut instance = None;
    let mut group = |name: &str, pins: &[&str]| -> Result<Vec<Port>> {
        let mut ports = vec![];
        for pin in pins {
            let mut found = false;
            for c in board.copper.iter().filter(|c| c.layer == 0) {
                if let Some(p) = &c.pad
                    && p.reference == name
                    && p.pin == *pin
                {
                    let path = p
                        .schematic_path
                        .as_ref()
                        .ok_or_else(|| problem(name, "未找到原理图分图路径"))?;
                    let sheet = path
                        .rsplit_once('/')
                        .ok_or_else(|| problem(name, "无法解析原理图路径"))?
                        .0;
                    if sheet.is_empty() || instance.is_some_and(|v| v != sheet) {
                        return Err(problem(name, "端子不属于同一原理图实例"));
                    }
                    instance = Some(sheet);
                    found = true;
                    ports.push(Port {
                        reference: name.into(),
                        pin: p.pin.clone(),
                        layer: "F.Cu".into(),
                        id: Some(c.id.clone()),
                    });
                }
            }
            if !found {
                return Err(problem(name, "EKA 所选相缺少指定引脚"));
            }
        }
        ports.sort_by(|a, b| a.pin.cmp(&b.pin).then(a.id.cmp(&b.id)));
        Ok(ports)
    };
    let path = |name: &str, role: &str, net: &str, inlet: Vec<Port>, outlet: Vec<Port>| Conductor {
        name: name.into(),
        role: role.into(),
        net: net.into(),
        inlet,
        outlet,
    };
    let terminals = group(&coil, &["1", "2"])?;
    for port in terminals {
        let expected = if port.pin == "1" {
            switch_net.as_str()
        } else {
            "/Buck Stage 1/OUT"
        };
        if !board
            .copper
            .iter()
            .any(|c| Some(c.id.as_str()) == port.id.as_deref() && c.net == expected)
        {
            return Err(problem(&coil, "所选相的电感与换流节点或公共输出映射不符"));
        }
    }
    let conductors = vec![
        path(
            "输入旁路",
            "positive",
            "VIN",
            group(&cap, &["1"])?,
            group(&high, &["5"])?,
        ),
        path(
            "开关铜面",
            "switch",
            &switch_net,
            group(&high, &["1", "2", "3"])?,
            group(&low, &["5"])?,
        ),
        path(
            "共源采样",
            "source",
            &source_net,
            group(&low, &["1", "2", "3"])?,
            group(&shunt, &["1"])?,
        ),
        path(
            "旁路回流",
            "return",
            "GND",
            group(&shunt, &["2"])?,
            group(&cap, &["2"])?,
        ),
    ];
    let mut frequencies_hz = vec![0.];
    frequencies_hz.extend((0..=80).map(|i| 10f64.powf(4. + i as f64 / 20.)));
    Ok(ParasiticStudy {
        schema_version: 1,
        board_sha256: board.sha256.clone(),
        material: Material {
            resistivity_ohm_m: 1.72e-8,
            temperature_c: 20.,
            source: "EKA 文件叠层，20 ℃ 铜电阻率、成品孔径及单侧镀铜 20 µm 为试验假设".into(),
            thickness_m: BTreeMap::new(),
            z_m: BTreeMap::new(),
            plating_m: Some(20e-6),
            diameter_kind: Some("finished".into()),
            via_plating_m: BTreeMap::new(),
        },
        relative_permittivity: 4.,
        loss_tangent: 0.018,
        dielectric_source: "试验假设，各介质均按相对介电常数 4、损耗角正切 0.018，待补板厂资料"
            .into(),
        conductors,
        reference_net: "GND".into(),
        mesh: MeshSettings {
            edge_m: 0.0016,
            levels: 3,
            max_triangles: 1500000,
            tolerance: 1e-10,
            max_iterations: 10000,
        },
        frequencies_hz,
        reference_ohm: 50.,
        skin_effect: true,
    })
}

/// 在原有铺铜上移动第一相 C103 两个实铜接触面。原图及其他对象保持不变。
/// 非布线器，不允许破坏连通、跨网短接或切入孔洞。模拟派生板的摘要由父版和位移确定。
pub fn move_eka_c103(board: &Board, offset_m: [f64; 2]) -> Result<Board> {
    if offset_m == [0., 0.] || !offset_m.iter().all(|d| d.is_finite() && d.abs() <= 0.01) {
        return Err(problem(
            "offsetM",
            "C103 需设置有效非零位移，每个方向不超过 10 mm",
        ));
    }
    let mut copied = board.clone();
    let mut count = 0;
    let is_c103 = |c: &crate::Copper| c.pad.as_ref().is_some_and(|p| p.reference == "C103");
    let shift = |point: &mut [f64; 2]| {
        point[0] += offset_m[0];
        point[1] += offset_m[1];
    };
    let mut frame = geo::MultiPolygon::<f64>::new(vec![]);
    for edge in &board.outline {
        frame = frame.xor(&shape(edge));
    }
    for c in copied.copper.iter_mut().filter(|c| is_c103(c)) {
        if c.layer != 0 || c.kind != "pad" {
            return Err(problem("C103", "只支持顶层贴片旁路电容"));
        }
        count += 1;
        for point in &mut c.polygon {
            shift(point);
        }
        shift(&mut c.pad.as_mut().unwrap().center);
        let patch = shape(&c.polygon);
        if patch.difference(&frame).unsigned_area() > 1e-16
            || board
                .holes
                .iter()
                .any(|hole| hole.layers[0] == 0 && patch.intersects(&crate::geometry::drill(hole)))
        {
            return Err(problem("C103", "位移使焊盘超出板框或覆盖孔洞"));
        }
        let mut connected = false;
        for near in board.copper.iter().filter(|n| n.layer == 0 && !is_c103(n)) {
            let other = shape(&near.polygon);
            if patch.intersects(&other) {
                if near.net != c.net || near.pad.is_some() {
                    return Err(problem(&near.id, "位移导致异网或其他器件焊盘接触"));
                }
                connected |= patch.intersection(&other).unsigned_area() > 1e-14;
            }
        }
        if !connected {
            return Err(problem(
                &c.id,
                "移动后未接触原铺铜或走线，需先重布线并重新导入",
            ));
        }
    }
    if count != 2 {
        return Err(problem("C103", "缺少 EKA 第一相双端旁路电容"));
    }
    copied.sha256 = digest(
        &serde_json::to_vec(&("eka.c103.position/1", &board.sha256, offset_m))
            .map_err(|_| problem("offsetM", "无法冻结 C103 坐标"))?,
    );
    Ok(copied)
}
