//! Continuous C3 control blocks in the kernel MNA stage equations.
use anyhow::Result;
use ddea_control::continuous::StateSpace;
use ddea_kernel::{Element, Kind};

/// Embed a C3 continuous block in a kernel circuit using voltage signals.
/// Reserve `name/` for this instance's internal nodes and element IDs. Supply
/// initial states as storage voltages `name/x0`, `name/x1`, ... . A unit
/// capacitor per row integrates Ax + Bu. A 1-ohm summing node followed by an
/// isolated voltage source imposes y = Cx + Du, even under external load.
/// Thus TR-BDF2 solves the direct feedback and the state at *both* stages,
/// with no controller callback, state mutation, or lagged input on a retry.
pub fn continuous_voltage_block(
    name: &str,
    model: &StateSpace,
    input: (&str, &str),
    output: (&str, &str),
) -> Result<Vec<Element>> {
    model.validate().map_err(anyhow::Error::msg)?;
    if name.trim().is_empty() || output.0 == output.1 {
        anyhow::bail!("Expected a named block and distinct output terminals");
    }
    let mut elements = Vec::new();
    let state = |i: usize| format!("{name}/x{i}");
    let sum = format!("{name}/sum");
    for (i, row) in model.a.iter().chain([&model.c]).enumerate() {
        let (node, input_gain) = if i == model.a.len() {
            elements.push(Element::new(Kind::R, &sum, &sum, "0", 1.));
            (sum.clone(), model.d)
        } else {
            let node = state(i);
            elements.push(Element::new(Kind::C, &node, &node, "0", 1.));
            (node, model.b[i])
        };
        for (j, &gain) in row.iter().enumerate().filter(|(_, gain)| **gain != 0.) {
            elements.push(
                Element::new(Kind::VCCS, &format!("{node}/x{j}"), "0", &node, gain)
                    .voltage_control(&state(j), "0"),
            );
        }
        if input_gain != 0. {
            elements.push(
                Element::new(Kind::VCCS, &format!("{node}/u"), "0", &node, input_gain)
                    .voltage_control(input.0, input.1),
            );
        }
    }
    elements.push(
        Element::new(Kind::VCVS, &format!("{name}/out"), output.0, output.1, 1.)
            .voltage_control(&sum, "0"),
    );
    Ok(elements)
}
