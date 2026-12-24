use ddea_control::{CBlock, FieldType, PortValues};
use g1_fixture::{descriptor, firmware, ports};

pub fn step(block: &mut CBlock, t: f64, dt: f64, v: f64) -> Result<f64, String> {
    let values = block.step(t, dt, &PortValues::from([("vout".into(), vec![v])]))?;
    Ok(values["duty"][0])
}

#[test]
fn compiled_c_abi_is_checked_before_execution() {
    #[repr(C)]
    struct Outputs {
        duty: f64,
        integral: f64,
        frozen: u8,
    }
    let abi = descriptor();
    assert_eq!(abi.inputs.size, size_of::<f64>());
    assert_eq!(abi.outputs.size, size_of::<Outputs>());
    assert_eq!(abi.outputs.alignment, align_of::<Outputs>());
    assert_eq!(
        abi.outputs.fields[1].offset,
        std::mem::offset_of!(Outputs, integral)
    );
    assert_eq!(
        abi.outputs.fields[2].offset,
        std::mem::offset_of!(Outputs, frozen)
    );
    assert_eq!(abi.outputs.fields[2].size, size_of::<u8>());
    let mut swapped = ports();
    swapped.outputs.swap(0, 1);
    let mut wrong_type = ports();
    wrong_type.outputs[2].field_type = FieldType::Boolean;
    let mut wide = ports();
    wide.inputs[0].width = 2;
    for spec in [swapped, wrong_type, wide] {
        assert!(firmware(&spec).is_err());
    }
}

#[test]
fn integral_freeze_and_saturation_vectors() -> Result<(), String> {
    let mut fw = firmware(&ports())?;
    let mut t = 0.0;
    for (dt, v, duty, integral, frozen) in [
        (1e-5, 12., 0.5, 0., false),
        (1e-5, 10., 0.5202, 0.0002, false),
        (2e-5, 13., 0.49, 0., false),
        (0., -100., 0.95, 0., false),
        (0.003, 2., 0.90, 0.30, false),
        (0.001, 2., 0.90, 0.30, true),
        (1e-5, -100., 0.95, 0.30, true),
        (0.001, 17., 0.70, 0.25, false),
        (0.0055, 22., 0.10, -0.30, false),
        (0.001, 22., 0.10, -0.30, true),
        (1e-5, 100., 0.05, -0.30, true),
        (0.001, 7., 0.30, -0.25, false),
    ] {
        t += dt;
        assert!((step(&mut fw, t, dt, v)? - duty).abs() < 1e-14);
        let out = fw.outputs()?;
        assert!((out["integral"][0] - integral).abs() < 1e-14);
        assert_eq!(out["frozen"][0], u8::from(frozen) as f64);
    }
    Ok(())
}

#[test]
fn isolated_c_state_and_reset() -> Result<(), String> {
    let mut a = firmware(&ports())?;
    let mut b = firmware(&ports())?;
    let initial = a.outputs()?;
    assert_eq!((initial["duty"][0], initial["integral"][0]), (0.5, 0.0));
    let first = step(&mut a, 0., 1e-5, 10.)?;
    assert!((step(&mut b, 0., 1e-5, 15.)? - 0.4697).abs() < 1e-14);
    assert!(step(&mut a, 1e-5, 1e-5, 10.)? > first);
    a.reset()?;
    assert_eq!(a.outputs()?, initial);
    assert!((step(&mut b, 1e-5, 1e-5, 12.)? - 0.4997).abs() < 1e-14);
    assert_eq!(step(&mut a, 0., 1e-5, 10.)?, first);
    Ok(())
}
