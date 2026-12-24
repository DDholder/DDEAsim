use ddea_control::*;
use ddea_project::read_project;
use serde_json::json;
use std::{
    ffi::c_void,
    mem::offset_of,
    sync::atomic::{AtomicUsize, Ordering},
};

#[repr(C)]
struct Inputs {
    fault: u8,
    vout: f64,
    iabc: [f32; 3],
    bias: i32,
    mode: u8,
}
#[repr(C)]
struct Outputs {
    duty: [f32; 3],
    enable: u8,
    interval: f64,
}
fn ports() -> CBlockPorts {
    use FieldType::*;
    CBlockPorts {
        inputs: vec![
            PortSpec::new("fault", Boolean, 1),
            PortSpec::new("vout", F64, 1),
            PortSpec::new("iabc", F32, 3),
            PortSpec::new("bias", I32, 1),
            PortSpec::new("mode", U8, 1),
        ],
        outputs: vec![
            PortSpec::new("duty", F32, 3),
            PortSpec::new("enable", Boolean, 1),
            PortSpec::new("interval", F64, 1),
        ],
    }
}
fn sample(x: f64) -> PortValues {
    [
        ("vout".into(), vec![x]),
        ("iabc".into(), vec![1.25, 2., 3.5]),
        ("fault".into(), vec![0.]),
        ("mode".into(), vec![1.]),
        ("bias".into(), vec![-1.]),
    ]
    .into()
}

#[test]
fn v04_abi_layout_and_rejection_before_init() -> Result<(), String> {
    let ports = ports();
    let d = describe(&ports)?;
    assert_eq!(
        (d.inputs.size, d.inputs.alignment),
        (size_of::<Inputs>(), align_of::<Inputs>())
    );
    assert_eq!(
        (d.outputs.size, d.outputs.alignment),
        (size_of::<Outputs>(), align_of::<Outputs>())
    );
    assert_eq!(d.inputs.fields[1].offset, offset_of!(Inputs, vout));
    assert_eq!(d.inputs.fields[2].offset, offset_of!(Inputs, iabc));
    assert_eq!(d.inputs.fields[2].size, size_of::<[f32; 3]>());
    assert_eq!(d.outputs.fields[2].offset, offset_of!(Outputs, interval));
    let mutations: [fn(&mut CBlockDescriptor); 12] = [
        |a| a.abi_version += 1,
        |a| a.platform = "other".into(),
        |a| a.calling_convention = "stdcall".into(),
        |a| a.inputs.fields[0].port.id = "new".into(),
        |a| a.inputs.fields[0].port.field_type = FieldType::U8,
        |a| a.outputs.fields[0].port.width -= 1,
        |a| a.outputs.fields[0].offset += 1,
        |a| a.inputs.fields[2].alignment += 1,
        |a| a.inputs.fields[2].size += 1,
        |a| {
            a.inputs.fields.pop();
        },
        |a| a.inputs.alignment += 1,
        |a| a.outputs.size += 1,
    ];
    for mutate in mutations {
        let mut actual = d.clone();
        mutate(&mut actual);
        assert!(
            unsafe { CBlock::new(&ports, &actual, CCallbacks::default(), vec![]) }
                .err()
                .unwrap()
                .contains("ABI")
        );
    }
    assert!(unsafe { CBlock::new(&ports, &d, CCallbacks::default(), vec![]) }.is_err());
    for width in [0, usize::MAX] {
        assert!(
            describe(&CBlockPorts {
                inputs: vec![PortSpec::new("u", FieldType::F64, width)],
                outputs: vec![]
            })
            .is_err()
        );
    }
    assert!(
        describe(&CBlockPorts {
            inputs: ports.inputs.clone(),
            outputs: ports.inputs
        })
        .is_err()
    );
    Ok(())
}

static TERMINATIONS: AtomicUsize = AtomicUsize::new(0);
unsafe extern "C" fn terminate(_: *mut c_void, _: *const c_void) {
    TERMINATIONS.fetch_add(1, Ordering::Relaxed);
}
unsafe extern "C" fn init(state: *mut c_void, params: *const c_void, output: *mut c_void) {
    unsafe {
        state
            .cast::<f64>()
            .write_unaligned(params.cast::<f64>().read_unaligned());
        output
            .byte_add(offset_of!(Outputs, enable))
            .cast::<u8>()
            .write(1);
    }
}
unsafe extern "C" fn bad_init(_: *mut c_void, _: *const c_void, output: *mut c_void) {
    unsafe {
        output
            .byte_add(offset_of!(Outputs, enable))
            .cast::<u8>()
            .write(2);
    }
}
unsafe extern "C" fn run(
    t: f64,
    dt: f64,
    input: *const c_void,
    output: *mut c_void,
    state: *mut c_void,
    params: *const c_void,
) {
    unsafe {
        let u = input.cast::<Inputs>().read_unaligned();
        let state = state.cast::<f64>();
        let x =
            state.read_unaligned() + params.cast::<f64>().read_unaligned() * u.vout + u.bias as f64;
        state.write_unaligned(x);
        // Write individual fields without copying uninitialized struct padding.
        output
            .cast::<[f32; 3]>()
            .write_unaligned(u.iabc.map(|i| (x + i as f64 + t) as f32));
        output
            .byte_add(offset_of!(Outputs, enable))
            .cast::<u8>()
            .write(if u.mode == 255 { 2 } else { 1 - u.fault });
        output
            .byte_add(offset_of!(Outputs, interval))
            .cast::<f64>()
            .write_unaligned(dt);
    }
}
#[test]
fn v04_callback_isolation_rollback_and_exclusivity() -> Result<(), String> {
    let p = ports();
    let d = describe(&p)?;
    let cb = CCallbacks {
        step: Some(run),
        init: Some(init),
        terminate: Some(terminate),
        state_size: 8,
        parameter_size: 8,
        reentrant: true,
    };
    // SAFETY: repr(C) test callbacks use only the verified offsets and local state.
    let make = |callbacks, gain: f64| unsafe {
        CBlock::new(&p, &d, callbacks, gain.to_ne_bytes().to_vec())
    };
    let single = CCallbacks {
        reentrant: false,
        ..cb
    };
    {
        let mut x = make(cb, 2.)?;
        let mut y = make(cb, 5.)?;
        assert!(make(single, 2.).is_err());
        assert_eq!(x.outputs()?["enable"], [1.]);
        let first = x.step(0., 0., &sample(3.))?;
        assert_eq!(first["duty"], [8.25, 9., 10.5]);
        assert_eq!(y.step(0., 0.25, &sample(7.))?["duty"][0], 40.25);
        for (id, values) in [
            ("iabc", vec![1., 2.]),
            ("iabc", vec![1., 2., 1e200]),
            ("bias", vec![2147483648.]),
            ("bias", vec![0.5]),
            ("mode", vec![-1.]),
            ("mode", vec![256.]),
            ("fault", vec![2.]),
            ("vout", vec![f64::INFINITY]),
            ("mode", vec![255.]),
        ] {
            let mut u = sample(1.);
            u.insert(id.into(), values);
            assert!(x.step(1., 1., &u).is_err());
            assert_eq!(x.outputs()?, first);
        }
        assert!(x.step(0., -1., &sample(1.)).is_err());
        let mut u = sample(5.);
        u.insert("fault".into(), vec![1.]);
        let next = x.step(1., 1., &u)?;
        assert_eq!((next["enable"][0], next["duty"][0]), (0., 18.25));
        x.reset()?;
        assert_eq!(x.step(0., 0., &sample(3.))?, first);
        assert_eq!(y.outputs()?["interval"], [0.25]);
    }
    assert!(
        make(
            CCallbacks {
                init: Some(bad_init),
                ..single
            },
            1.
        )
        .is_err()
    );
    let only = make(single, 1.)?;
    assert!(make(cb, 1.).is_err() && make(single, 1.).is_err());
    drop(only);
    assert_eq!(TERMINATIONS.load(Ordering::Relaxed), 3);
    Ok(())
}

fn pi_project() -> ddea_project::Project {
    read_project(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/platform/fixtures/pi.ddea"
    ))
    .unwrap()
}
#[test]
fn v04_project_mapping_discrete_signals_and_boolean_ports() -> Result<(), String> {
    let mut project = pi_project();
    let before = project.document.clone();
    let binding = project_ports(&project, Default::default())?;
    assert_eq!(binding.clock_id, "sample");
    assert_eq!(binding.period_seconds, 1e-5);
    assert_eq!(
        binding.ports.inputs,
        [PortSpec::new("vout", FieldType::F64, 1)]
    );
    assert_eq!(
        binding.ports.outputs,
        [PortSpec::new("duty", FieldType::F64, 1)]
    );
    for id in ["vout", "missing"] {
        assert!(project_ports(&project, [id.into()].into()).is_err());
    }
    assert_eq!(project.document, before);
    let ports = project.document["ports"].as_array_mut().unwrap();
    for (id, kind, dtype, width) in [
        ("samples", "signal", "float", 3),
        ("enable", "signal", "uint8_t", 1),
        ("clock", "trigger", "uint8_t", 1),
    ] {
        ports.push(json!({"portId":id,"name":id,"kind":kind,"direction":"input","dtype":dtype,"width":width,"unit":"1","clockId":"sample"}));
    }
    let mapped = project_ports(&project, ["enable".into()].into())?;
    assert_eq!(
        mapped.ports.inputs,
        [
            PortSpec::new("vout", FieldType::F64, 1),
            PortSpec::new("samples", FieldType::F32, 3),
            PortSpec::new("enable", FieldType::Boolean, 1)
        ]
    );
    assert_eq!(
        project_ports(&project, Default::default())?.ports.inputs[2].field_type,
        FieldType::U8
    );
    assert!(project_ports(&project, ["clock".into()].into()).is_err());
    project.document["ports"][2]["clockId"] = json!("continuous");
    assert!(project_ports(&project, Default::default()).is_err());
    project.document["ports"][2]["clockId"] = json!("sample");
    project.document["ports"][2]["portId"] = json!("vout");
    assert!(project_ports(&project, Default::default()).is_err());
    Ok(())
}

unsafe extern "C" fn pi_step(
    _: f64,
    dt: f64,
    input: *const c_void,
    output: *mut c_void,
    state: *mut c_void,
    params: *const c_void,
) {
    let [target, kp, ki, bias, lower, upper] =
        unsafe { params.cast::<[f64; 6]>().read_unaligned() };
    let mut integral = unsafe { state.cast::<f64>().read_unaligned() };
    let error = target - unsafe { input.cast::<f64>().read_unaligned() };
    let delta = ki * dt * error;
    let base = bias + kp * error;
    let trial = base + integral + delta;
    if !((trial > upper && delta > 0.) || (trial < lower && delta < 0.)) {
        integral += delta;
    }
    unsafe {
        state.cast::<f64>().write_unaligned(integral);
        output
            .cast::<f64>()
            .write_unaligned((base + integral).clamp(lower, upper));
    }
}
#[test]
fn v04_pi_fixture_firmware_matches_discrete_pi() -> Result<(), String> {
    let project = pi_project();
    let binding = project_ports(&project, Default::default())?;
    let c = &project.document["components"][0];
    let params = ["target", "kp", "ki", "bias", "min", "max"].map(|key| c[key].as_f64().unwrap());
    let [target, kp, ki, bias, lower, upper] = params;
    let bytes: Vec<u8> = params.into_iter().flat_map(f64::to_ne_bytes).collect();
    let cb = CCallbacks {
        step: Some(pi_step),
        state_size: 8,
        parameter_size: bytes.len(),
        ..Default::default()
    };
    let expected = CBlockPorts {
        inputs: vec![PortSpec::new("vout", FieldType::F64, 1)],
        outputs: vec![PortSpec::new("duty", FieldType::F64, 1)],
    };
    for ideal in [false, true] {
        // SAFETY: static test callback uses fixed scalar records, six parameters, one state.
        let mut firmware =
            unsafe { CBlock::new(&binding.ports, &describe(&expected)?, cb, bytes.clone()) }?;
        let mut pi = DiscretePi::new(
            PiConfig {
                kp,
                ki,
                bias,
                lower,
                upper,
            },
            c["initialIntegral"].as_f64().unwrap(),
        )?;
        let config = ChannelConfig {
            trigger_id: "PI1/ready".into(),
            tick_seconds: binding.period_seconds / 1000.,
            adc: AdcConfig {
                ideal,
                window: 10,
                conversion: 20,
                bits: 8,
                upper: 25.5,
                ..Default::default()
            },
            period: 1000,
            initial_compare: 500,
            dead_time: 2,
            write_delay: 80,
            ..Default::default()
        };
        let mut channel = ControlChannel::new(config, move |t, dt, v| {
            let duty = firmware.step(t, dt, &[("vout".into(), vec![v])].into())?["duty"][0];
            assert_eq!(duty, pi.step(target, v, dt)?.duty);
            Ok(duty)
        })?;
        for tick in 0..3000 {
            let i = tick as usize / 1000;
            let input = ChannelInput {
                left: [11., 13., 12.][i],
                ..Default::default()
            };
            assert!(channel.step(tick, input, TimeDecision::Rejected)?.is_none());
            let f = channel.step(tick, input, TimeDecision::Accepted)?.unwrap();
            assert_eq!(f.pwm.active, [500, 510, 490][i]);
        }
        assert_eq!(channel.calls(), 3);
    }
    Ok(())
}
