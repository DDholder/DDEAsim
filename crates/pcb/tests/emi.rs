use ddea_pcb::emi::*;
use num_complex::Complex64 as C;
use std::{
    f64::consts::{SQRT_2, TAU},
    sync::atomic::AtomicBool,
};
static RUN: AtomicBool = AtomicBool::new(false);
fn arm(filtered: bool) -> EmiStudy {
    let board = ddea_pcb::read_board(include_bytes!(
        "../../../tests/pcb/EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb"
    ))
    .unwrap();
    eka_study(&board, filtered).unwrap()
}
fn tone(study: &mut EmiStudy, amplitude: f64, sign: f64) {
    let n = 8192;
    let fs = 8_192_000.;
    study.sample_hz = fs;
    let wave: Vec<_> = (0..n)
        .map(|i| amplitude * SQRT_2 * (TAU * 1e6 * i as f64 / fs).cos())
        .collect();
    study.excitation = Excitation::Measured {
        minus_v: wave.iter().map(|x| x * sign).collect(),
        plus_v: wave,
        synchronous: true,
        anti_alias_hz: 3.5e6,
    };
    study.receiver.band_hz = [900e3, 1.1e6];
    study.receiver.step_hz = 5000.;
    study.receiver.rbw_hz = 20000.;
    study.receiver.dwell_s = 1e-3;
}
fn peak(r: &EmiResult, ch: Channel) -> &Reading {
    r.maxima.iter().find(|v| v.channel == ch).unwrap()
}
#[test]
fn v57_calibration_missing_return_and_invalid_boundaries() {
    let v = divider(C::new(2e-3, 0.), C::new(50., 0.), C::new(50., 0.)).unwrap();
    assert!((v.re - 1e-3).abs() < 1e-10);
    let mut s = arm(false);
    s.fixture.return_h = None;
    s.fixture.return_ohm = None;
    let data = analyze(&s, &RUN).unwrap();
    assert!(
        data.readings
            .iter()
            .all(|v| v.channel == Channel::Differential)
    );
    assert!(
        data.spectrum
            .iter()
            .all(|v| v.common_v.is_none() && v.plus_v.is_none() && v.minus_v.is_none())
    );
    s.fixture.termination_ohm = 75.;
    assert!(s.validate().is_err());
    s.fixture.termination_ohm = 50.;
    s.fixture.cable_length_m = 0.;
    assert!(s.validate().is_err());
    s.fixture.cable_length_m = 0.5;
    s.receiver.correction_db = [1., 1.];
    s.receiver.pre_corrected = true;
    assert!(s.validate().is_err());
}
#[test]
fn v58_coherent_channels_and_polarity() {
    let mut s = arm(false);
    tone(&mut s, 1e-3, 1.);
    let in_phase = analyze(&s, &RUN).unwrap();
    assert!((peak(&in_phase, Channel::Common).dbuv.unwrap() - 60.).abs() < 0.01);
    assert!(peak(&in_phase, Channel::Differential).rms_v < 1e-9);
    tone(&mut s, 1e-3, -1.);
    let out_of_phase = analyze(&s, &RUN).unwrap();
    assert!((peak(&out_of_phase, Channel::Differential).dbuv.unwrap() - 66.0206).abs() < 0.01);
    assert!(peak(&out_of_phase, Channel::Common).rms_v < 1e-9);
    let a = C::new(0.003, -0.002);
    let b = C::new(0.001, 0.004);
    assert_eq!(modes(a, b)[0], modes(b, a)[0]);
    assert_eq!(modes(a, b)[1], -modes(b, a)[1]);
    if let Excitation::Measured { synchronous, .. } = &mut s.excitation {
        *synchronous = false;
    }
    assert!(s.validate().is_err());
}
#[test]
fn v59_off_bin_window_gain_correction_and_sampling() {
    let mut s = arm(false);
    for f in [1e6, 1_000_500.] {
        let wave: Vec<_> = (0..8192)
            .map(|i| 1e-3 * SQRT_2 * (TAU * f * i as f64 / 8_192_000. + 0.7).cos())
            .collect();
        for w in [Window::Hann, Window::Rectangular] {
            let amp = preview_tone(&wave, 8_192_000., f, w).unwrap().norm();
            assert!((dbuv(amp).unwrap() - 60.).abs() < 0.01);
        }
    }
    tone(&mut s, 1e-3 / 10f64.powf(0.3), 1.);
    s.receiver.correction_db = [6., 6.];
    let r = analyze(&s, &RUN).unwrap();
    assert!((peak(&r, Channel::Plus).dbuv.unwrap() - 60.).abs() < 0.01);
    s.receiver.dwell_s = 50e-6;
    assert!(s.validate().is_err());
    s.receiver.dwell_s = 1e-3;
    s.sample_hz = 1e6;
    assert!(s.validate().is_err());
    assert_eq!(
        analyze(&s, &AtomicBool::new(true)).unwrap_err().code,
        "pcb.cancelled"
    );
}

#[test]
fn v59_dual_tone_and_pulse_train_against_direct_envelope() {
    let mut s = arm(false);
    tone(&mut s, 1e-3, 1.);
    let n = 8192;
    let mut r = s.receiver;
    r.band_hz = [1e6, 1e6];
    for pulse in [false, true] {
        let mut bins = vec![[C::ZERO; 2]; n / 2 + 1];
        let ks: Vec<i32> = if pulse {
            (-12..=12).collect()
        } else {
            vec![-1, 1]
        };
        let mut envelope = vec![C::ZERO; n];
        for k in ks {
            let amp = if !pulse {
                1e-3
            } else if k == 0 {
                0.25e-3
            } else {
                let x = k as f64 * std::f64::consts::PI;
                1e-3 * (x / 4.).sin() / x
            };
            bins[(1000 + 2 * k) as usize][0] = C::new(amp, 0.);
            let gain = 2f64.powf(-(0.2 * k as f64).powi(2));
            for (i, y) in envelope.iter_mut().enumerate() {
                *y += C::from_polar(amp * gain, TAU * 2. * k as f64 * i as f64 / n as f64);
            }
        }
        for det in [Detector::Peak, Detector::Average] {
            r.detector = det;
            let amp = envelope.iter().map(|v| v.norm());
            let reference = match det {
                Detector::Peak => amp.fold(0., f64::max),
                Detector::Average => amp.sum::<f64>() / n as f64,
            };
            let rows = scan(&bins, s.sample_hz, n, &r, true, &RUN).unwrap();
            assert!((rows[0].dbuv.unwrap() - dbuv(reference).unwrap()).abs() < 0.1);
        }
    }
}

#[test]
fn v60_rc_cutoff_and_filter_comparison() {
    let f = 1. / (TAU * 1e3 * 1e-7);
    assert!((20. * rc_filter(1e3, 1e-7, f).unwrap().norm().log10() + 3.0103).abs() < 0.001);
    let a = analyze(&arm(false), &RUN).unwrap();
    let b = analyze(&arm(true), &RUN).unwrap();
    assert_eq!(a.readings.len(), b.readings.len());
    assert_eq!(a.source, b.source);
    assert_eq!(b.dc_drop_v, Some(0.048));
    assert_ne!(
        peak(&a, Channel::Differential).dbuv,
        peak(&b, Channel::Differential).dbuv
    );
    assert!(b.diagnostics.iter().any(|x| x.message.contains("输入阻抗")));
}
