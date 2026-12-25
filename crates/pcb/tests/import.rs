use ddea_pcb::{Board, Copper, import::kicad};
use geo::{Area, Polygon};
use std::collections::BTreeSet;

const EKA: &str =
    include_str!("../../../tests/pcb/EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb");
const PADNE: &[u8] = include_bytes!(
    "../../../tests/pcb/padne-acab836/tests/kicad/long_trace_current/long_trace_current.kicad_pcb"
);
const FRAMED: &[u8] = include_bytes!("../../../tests/pcb/coupons/t02_framed.kicad_pcb");
const WINDOW: &str = include_str!("../../../tests/pcb/coupons/v02_window.kicad_pcb");
const FOUR: &str = include_str!("../../../tests/pcb/coupons/v09_four_layer.kicad_pcb");

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-12,
        "实测 {actual}，预期 {expected}"
    );
}

fn pad<'a>(board: &'a Board, reference: &str, pin: &str, layer: usize) -> &'a Copper {
    let mut pads = board.copper.iter().filter(|c| {
        c.layer == layer
            && c.pad
                .as_ref()
                .is_some_and(|p| p.reference == reference && p.pin == pin)
    });
    let p = pads.next().unwrap();
    assert!(pads.next().is_none());
    p
}

fn bounds(c: &Copper) -> [f64; 2] {
    [0, 1].map(|i| {
        let values = c.polygon.iter().map(|p| p[i]);
        values.clone().fold(f64::NEG_INFINITY, f64::max) - values.fold(f64::INFINITY, f64::min)
    })
}

#[test]
fn t02_read_only_real_pads_and_missing_outline() {
    let raw = kicad(PADNE).unwrap();
    assert_eq!(
        raw.sha256,
        "b4faf20c466c3f08bcb437aaff363dddf01f8e7f8bcd75699ecbf9e0546e2637"
    );
    assert_eq!(raw.diagnostics[0].code, "pcb.outline_missing");
    assert!(raw.outline.is_empty());
    let b = kicad(FRAMED).unwrap();
    assert_eq!(b.version, "20240108");
    assert!(b.diagnostics.is_empty(), "{:?}", b.diagnostics);
    assert_eq!(b.layers.len(), 2);
    assert!(
        b.layers
            .iter()
            .all(|l| l.thickness_m.is_none() && l.z_m.is_none())
    );
    assert_eq!(b.footprints, 2);
    assert_eq!(b.copper.len(), 3);
    assert_eq!(
        serde_json::to_vec(&b.copper).unwrap(),
        serde_json::to_vec(&raw.copper).unwrap()
    );
    for (reference, x) in [("TP1", 125.3), ("TP2", 225.3)] {
        let c = pad(&b, reference, "1", 0);
        close(c.pad.as_ref().unwrap().center[0], x * 1e-3);
        close(bounds(c)[0], 2e-3);
        close(bounds(c)[1], 2e-3);
    }
    let trace = b.copper.iter().find(|c| c.kind == "segment").unwrap();
    assert_eq!(trace.net, "Net-(TP1-Pad1)");
    close(bounds(trace)[0], 100.2e-3);
    close(bounds(trace)[1], 0.2e-3);
    let copy: Board = serde_json::from_slice(&serde_json::to_vec(&b).unwrap()).unwrap();
    assert_eq!(
        serde_json::to_vec(&b).unwrap(),
        serde_json::to_vec(&copy).unwrap()
    );
}

#[test]
fn t03_eka_original_ids_networks_positions_and_stackup() {
    let b = kicad(EKA.as_bytes()).unwrap();
    assert_eq!(
        b.sha256,
        "9c8e646190f567f59145975109ab07edf2fc128313b1f4cb57f714d6be2194b0"
    );
    assert_eq!(b.version, "20241229");
    assert!(
        b.diagnostics.iter().all(|d| d.severity == "warning"),
        "{:?}",
        b.diagnostics
    );
    assert_eq!(
        b.diagnostics
            .iter()
            .filter(|d| d.code == "pcb.rule_zone")
            .count(),
        4
    );
    assert_eq!(
        b.diagnostics
            .iter()
            .filter(|d| d.code == "pcb.outside_zone")
            .count(),
        1
    );
    assert_eq!(b.outline.len(), 1);
    close(b.outline[0][2][0] - b.outline[0][0][0], 76e-3);
    close(b.outline[0][2][1] - b.outline[0][0][1], 74.25e-3);
    close(b.thickness_m.unwrap(), 1.6e-3);
    assert_eq!((b.footprints, b.zones, b.ties.len()), (119, 26, 7));
    assert_eq!(b.layers.len(), 4);
    for (i, layer) in b.layers.iter().enumerate() {
        assert_eq!(layer.name, ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"][i]);
        close(layer.thickness_m.unwrap(), 35e-6);
        close(layer.z_m.unwrap(), [0., 0.135e-3, 1.41e-3, 1.545e-3][i]);
        assert_eq!(
            b.copper
                .iter()
                .filter(|c| c.layer == i && c.kind == "fill")
                .count(),
            [23, 1, 1, 5][i]
        );
    }
    for (kind, n) in [
        ("segment", 616),
        ("arc", 16),
        ("bridge", 7),
        ("via", 193),
        ("pad", 366),
    ] {
        assert_eq!(
            b.copper
                .iter()
                .filter(|c| c.kind == kind)
                .map(|c| &c.id)
                .collect::<BTreeSet<_>>()
                .len(),
            n,
            "{kind}"
        );
    }
    let output = "/Buck Stage 1/OUT";
    for (name, pin, layer, x, y, net) in [
        ("L101", "2", 0, 155.875, 81.25, output),
        ("L201", "2", 0, 155.875, 63., output),
        ("J4", "2", 0, 173.3, 75.25, output),
        ("J4", "1", 0, 173.3, 80.25, "GND"),
        ("C10", "2", 0, 173.3, 61.05, "GND"),
        ("R24", "2", 3, 119.75, 61.675, "GND"),
    ] {
        let item = pad(&b, name, pin, layer);
        assert_eq!(item.net, net);
        let pad = item.pad.as_ref().unwrap();
        close(pad.center[0], x * 1e-3);
        close(pad.center[1], y * 1e-3);
        assert!(pad.schematic_path.as_deref().unwrap().starts_with('/'));
    }
    assert_ne!(pad(&b, "L101", "1", 0).net, pad(&b, "L201", "1", 0).net);
    assert_eq!(
        b.copper
            .iter()
            .filter(|c| c.net == output && c.kind == "fill")
            .count(),
        3
    );
    assert!(
        !b.copper
            .iter()
            .any(|c| c.net == output && matches!(c.kind.as_str(), "segment" | "via" | "arc"))
    );
    assert_eq!(
        b.copper
            .iter()
            .filter(|c| c.layer == 0 && c.kind == "via" && c.net == "GND")
            .count(),
        140
    );
    let hole = b
        .holes
        .iter()
        .find(|h| h.id == "4e12e107-7fbc-4753-b674-5cf1183c57be")
        .unwrap();
    close(hole.diameter_m, 0.3e-3);
    close(hole.center[0], 162.8e-3);
    close(hole.center[1], 78.6e-3);
    for name in ["NT1", "NT2", "NT3", "NT101", "NT102", "NT201", "NT202"] {
        let a = pad(&b, name, "1", 0);
        let z = pad(&b, name, "2", 0);
        let group = b.ties.iter().find(|g| g.contains(&a.id)).unwrap();
        assert_eq!(group.len(), 3);
        assert!(group.contains(&z.id));
        assert!(
            b.copper
                .iter()
                .any(|c| c.kind == "bridge" && group.contains(&c.id))
        );
        if name == "NT1" {
            assert_eq!(a.net, "/Feedback/FP+");
            assert_eq!(z.net, output);
        }
    }
}

#[test]
fn t03_undeclared_copper_bridge_is_not_an_exception() {
    let i = EKA.find("(property \"Reference\" \"NT1\"").unwrap();
    let board = format!(
        "{}{}",
        &EKA[..i],
        EKA[i..].replacen("(net_tie_pad_groups \"1, 2\")", "", 1)
    );
    let b = kicad(board.as_bytes()).unwrap();
    let issue = b
        .diagnostics
        .iter()
        .find(|d| d.code == "pcb.net_conflict")
        .unwrap();
    assert!(issue.message.contains("NT1"));
    assert_eq!(
        issue.object.as_deref(),
        Some("251252a1-097f-4c34-9a8c-0ba2c5c9fae1")
    );
    assert_eq!(b.ties.len(), 6);
}

#[test]
fn v02_v09_fills_pad_rotation_and_unused_inner_ring() {
    let b = kicad(WINDOW.as_bytes()).unwrap();
    assert!(b.diagnostics.is_empty());
    let face = b.copper.iter().find(|c| c.kind == "fill").unwrap();
    close(
        Polygon::new(face.polygon.clone().into(), vec![]).unsigned_area(),
        96e-6,
    );
    let p = pad(&b, "TP1", "1", 0);
    close(p.pad.as_ref().unwrap().center[0], 7e-3);
    close(bounds(p)[0], 1e-3);
    close(bounds(p)[1], 2e-3);
    let b = kicad(FOUR.as_bytes()).unwrap();
    assert!(b.diagnostics.is_empty());
    assert_eq!(b.holes.len(), 1);
    assert_eq!(b.holes[0].layers, [0, 3]);
    assert_eq!(
        b.copper
            .iter()
            .filter(|c| c.kind == "via")
            .map(|c| c.layer)
            .collect::<Vec<_>>(),
        [0, 1, 3]
    );
}

#[test]
fn v01_reject_truncation_depth_invalid_numbers_and_duplicates() {
    assert_eq!(kicad(&PADNE[..100]).unwrap_err().code, "pcb.invalid_syntax");
    assert_eq!(kicad(&[255]).unwrap_err().code, "pcb.invalid_encoding");
    assert_eq!(
        kicad("(".repeat(100).as_bytes()).unwrap_err().code,
        "pcb.import_limit"
    );
    for number in ["NaN", "inf", "0", "-1"] {
        let src = FOUR.replace("(width 0.5)", &format!("(width {number})"));
        let issue = kicad(src.as_bytes()).unwrap_err();
        assert_eq!(issue.code, "pcb.invalid_field");
        assert!(issue.object.is_some());
    }
    let src = FOUR.replace("000000000010", "000000000008");
    assert_eq!(kicad(src.as_bytes()).unwrap_err().code, "pcb.duplicate_id");
}

#[test]
fn v01_unsupported_objects_and_missing_fill_not_silently_accepted() {
    for (source, code) in [
        (
            WINDOW.replace("20241229", "20259999"),
            "pcb.unsupported_version",
        ),
        (
            WINDOW.replace("filled_polygon", "polygon"),
            "pcb.unfilled_zone",
        ),
        (
            WINDOW.replace("smd rect", "smd custom"),
            "pcb.unsupported_object",
        ),
        (WINDOW.replace("gr_rect", "gr_line"), "pcb.outline_open"),
        (
            FOUR.replace("(via ", "(via blind "),
            "pcb.unsupported_object",
        ),
    ] {
        let b = kicad(source.as_bytes()).unwrap();
        let issue = b
            .diagnostics
            .iter()
            .find(|d| d.code == code && d.severity == "error")
            .unwrap();
        if matches!(code, "pcb.unfilled_zone" | "pcb.unsupported_object") {
            assert!(issue.object.is_some() && issue.net.is_some());
        }
        if code == "pcb.unfilled_zone" {
            assert!(!b.copper.iter().any(|c| c.kind == "fill"));
        }
    }
}

#[test]
fn v02_mirrored_local_coordinates_arc_and_nonplated_cutout() {
    let board = br#"(kicad_pcb (version 20241229)
        (layers (0 "F.Cu" signal)(2 "B.Cu" signal))
        (gr_line (start 0 0)(end 10 0)(layer "Edge.Cuts"))
        (gr_line (start 10 10)(end 10 0)(layer "Edge.Cuts"))
        (gr_line (start 0 0)(end 0 10)(layer "Edge.Cuts"))
        (gr_arc (start 0 10)(mid 5 15)(end 10 10)(layer "Edge.Cuts"))
        (gr_circle (center 8 5)(end 9 5)(layer "Edge.Cuts"))
        (footprint "R" (layer "B.Cu")(at 5 6 90)(property "Reference" "R1")
          (pad "1" smd oval (at 1 -2 180)(size 2 1)(layers "B.Cu")(uuid "p"))
          (pad "" np_thru_hole circle (at 1 0)(size 1 1)(drill 1)(layers "*.Cu")(uuid "h")))
        (arc (start 1 2)(mid 2 1)(end 3 2)(layer "F.Cu")(width 0.2)(uuid "a")))"#;
    let b = kicad(board).unwrap();
    assert!(b.diagnostics.is_empty(), "{:?}", b.diagnostics);
    assert_eq!(b.outline.len(), 2);
    let p = pad(&b, "R1", "1", 1);
    close(p.pad.as_ref().unwrap().center[0], 3e-3);
    close(p.pad.as_ref().unwrap().center[1], 5e-3);
    close(bounds(p)[0], 2e-3);
    assert_eq!(b.copper.len(), 2);
    assert_eq!(b.holes.len(), 1);
    assert!(!b.holes[0].plated);
    let arc = b.copper.iter().find(|c| c.id == "a").unwrap();
    let area = Polygon::new(arc.polygon.clone().into(), vec![]).unsigned_area();
    let expected = std::f64::consts::PI * (0.2 + 0.01) * 1e-6;
    assert!((area / expected - 1.).abs() < 0.002);
}
