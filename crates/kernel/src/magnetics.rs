//! Linear magnetics. Ports are ordered (dotted, undotted); currents enter dots.
use crate::{Element, Kind, Matrix, Row, positive, solver::dot};
use anyhow::{Result, anyhow, ensure};
use std::collections::{BTreeMap, BTreeSet};

fn check_ports(id: &str, primary: (&str, &str), secondary: (&str, &str), turns: f64) -> Result<()> {
    ensure!(!id.is_empty(), "transformer ID required");
    ensure!(positive(turns), "{id}: invalid turns ratio Np/Ns");
    for (p, n) in [primary, secondary] {
        ensure!(
            !p.is_empty() && !n.is_empty() && p != n,
            "{id}: invalid winding terminals ({p}, {n})"
        );
    }
    Ok(())
}

/// Lossless transformer, `turns = Np/Ns`. The first terminal of each port is
/// dotted. The primary branch `id` imposes Vp = turns * Vs. A dependent current
/// source `id:s` imposes Is = -turns * Ip without a singular storage matrix.
pub fn ideal_transformer(
    id: &str,
    primary: (&str, &str),
    secondary: (&str, &str),
    turns: f64,
) -> Result<Vec<Element>> {
    check_ports(id, primary, secondary, turns)?;
    Ok(vec![
        Element::new(Kind::VCVS, id, primary.0, primary.1, turns)
            .voltage_control(secondary.0, secondary.1),
        Element::new(
            Kind::CCCS,
            &format!("{id}:s"),
            secondary.0,
            secondary.1,
            -turns,
        )
        .current_control(id),
    ])
}

/// Finite coupling with primary-referred magnetizing inductance and leakage
/// inductances on their respective windings (H). `turns = Np/Ns`; dots first.
/// Supply initial currents for `id` and `id:s`. The common flux stores energy
/// `0.5 * magnetizing * (Ip + Is / turns)^2`, plus the two leakage energies.
pub fn finite_transformer(
    id: &str,
    primary: (&str, &str),
    secondary: (&str, &str),
    turns: f64,
    magnetizing: f64,
    leakage: (f64, f64),
) -> Result<Vec<Element>> {
    check_ports(id, primary, secondary, turns)?;
    let (lp, ls) = leakage;
    ensure!(
        positive(magnetizing),
        "{id}: invalid magnetizing inductance"
    );
    ensure!(
        lp >= 0. && ls >= 0. && (lp > 0. || ls > 0.),
        "{id}: finite coupling requires nonnegative leakage and at least one positive leakage"
    );
    let mutual = magnetizing / turns;
    let primary_l = magnetizing + lp;
    let secondary_l = mutual / turns + ls;
    ensure!(
        positive(mutual) && positive(primary_l) && positive(secondary_l),
        "{id}: unrepresentable winding inductances"
    );
    let other = format!("{id}:s");
    Ok(vec![
        Element::new(Kind::L, id, primary.0, primary.1, primary_l),
        Element::new(Kind::L, &other, secondary.0, secondary.1, secondary_l),
        Element::new(Kind::Mutual, &format!("{id}:m"), id, &other, mutual),
    ])
}

/// Resolve after all L diagonals are stamped so netlist order is immaterial.
pub(crate) fn stamp_mutual(
    mutual: &[&Element],
    branches: &BTreeMap<String, usize>,
    rows: &mut [Row],
    e: &mut Matrix,
) -> Result<()> {
    let mut pairs = BTreeSet::new();
    let mut windings = BTreeSet::new();
    for el in mutual {
        let id = &el.id;
        // Only L branches have a positive diagonal in E.
        let winding = |name: &str| {
            branches
                .get(name)
                .copied()
                .filter(|&i| e[(i, i)] > 0.)
                .ok_or_else(|| anyhow!("{id}: expected inductor branch: {name}"))
        };
        let (a, b) = (winding(&el.p)?, winding(&el.n)?);
        ensure!(a != b, "{id}: self coupling of {}", el.p);
        ensure!(
            pairs.insert((a.min(b), a.max(b))),
            "{id}: duplicate coupling of {} and {}",
            el.p,
            el.n
        );
        for (i, j) in [(a, b), (b, a)] {
            e[(i, j)] = el.value;
            rows[i].elements.push(id.clone());
            windings.insert(i);
        }
    }

    // Cholesky of D^-1 L D^-1, D = diag(sqrt(Lii)). Pairwise |k| < 1
    // alone does not guarantee positive energy for three or more windings.
    let indices: Vec<_> = windings.into_iter().collect();
    let n = indices.len();
    // Allow for rounding in the two roots, divisions and inner products.
    let pivot_floor = 8. * n as f64 * f64::EPSILON;
    let mut lower = Matrix::zeros(n, n);
    for (i, &a) in indices.iter().enumerate() {
        for (j, &b) in indices[..=i].iter().enumerate() {
            let k = if i == j {
                1.
            } else {
                e[(a, b)] / e[(a, a)].sqrt() / e[(b, b)].sqrt()
            };
            let rest = k - dot(&lower.row(i)[..j], &lower.row(j)[..j]);
            lower[(i, j)] = if i == j {
                ensure!(
                    rest > pivot_floor,
                    "{}: inductance matrix not numerically positive definite (couplings: {:?})",
                    rows[a].name,
                    rows[a].elements
                );
                rest.sqrt()
            } else {
                rest / lower[(j, j)]
            };
        }
    }
    Ok(())
}
