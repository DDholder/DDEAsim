use ddea_control::discrete;
use ddea_g1::continuous::continuous_voltage_block;
use ddea_kernel::{CircuitPlan, Element, Kind, LinearSolver, Stepper, Storage, from_storage};
use serde_json::json;

// RC output v; sensed y = v + 0.5u; PI: x' = 200(1-y), u = x + 0.2(1-y).
// D=0.2 closes an instantaneous loop through the sensor. Eliminating u,y with
// x(0)=v(0)=0 gives x=v and v'=(200-300v)/1.1. No sampled/held control here.
fn integrate(steps: u32) -> anyhow::Result<(f64, f64)> {
    let pi = discrete::pi(0.2, 200.).unwrap();
    let mut elements = vec![
        Element::new(Kind::Voltage, "reference", "r", "0", 1.),
        Element::new(Kind::R, "R", "u", "v", 1000.),
        Element::new(Kind::C, "C", "v", "0", 1e-6),
        Element::new(Kind::VCVS, "sensor", "y", "v", 0.5).voltage_control("u", "0"),
    ];
    elements.extend(continuous_voltage_block("pi", &pi, ("r", "y"), ("u", "0"))?);
    let plan = CircuitPlan::new(elements)?;
    let mut state = from_storage(
        &plan,
        &Storage::from([("C".into(), 0.), ("pi/x0".into(), 0.)]),
        0.,
    )?;
    let v = plan.node("v")?.unwrap();
    let x = plan.node("pi/x0")?.unwrap();
    let u = plan.node("u")?.unwrap();
    let y = plan.node("y")?.unwrap();
    let mut solver = LinearSolver::default();
    let mut stepper = Stepper::new(&plan, &mut solver);
    let h = 1e-3 / f64::from(steps);
    let mut residual = 0_f64;
    for _ in 0..steps {
        let step = stepper.fixed(&state, h)?;
        for trial in [&step.stage, &step.end] {
            let z = &trial.x;
            let c3 = pi.stage(trial.time, &[z[x]], 1. - z[y]).unwrap();
            residual = residual
                .max((z[u] - c3.y).abs())
                .max((z[y] - z[v] - 0.5 * z[u]).abs());
            assert!((z[x] - z[v]).abs() < 1e-11);
            assert!((c3.dx[0] - 1000. * (z[u] - z[v])).abs() < 1e-8);
        }
        state = step.end;
    }
    Ok((state.x[v], residual))
}

#[test]
fn v07_c3_pi_coupled_to_physical_rc_at_both_tr_bdf2_stages() -> anyhow::Result<()> {
    let (v1, r1) = integrate(100)?;
    let (v2, r2) = integrate(200)?;
    let exact = 2. / 3. * (1. - (-0.3_f64 / 1.1).exp());
    let ratio = (v1 - exact).abs() / (v2 - exact).abs();
    assert!((3.9..4.1).contains(&ratio));
    assert!((v2 - exact).abs() < 2e-8 && r1.max(r2) < 1e-12);
    println!(
        "\nV07 {}",
        json!({"case":"tr_bdf2_rc_pi","exact_v":exact,"v_10us":v1,"v_5us":v2,"error_ratio":ratio,"max_stage_residual":r1.max(r2)})
    );
    Ok(())
}
