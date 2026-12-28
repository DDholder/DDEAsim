//! U0 独立复核控制库。老通用图没有复位端口，这里只验证控制库实例隔离。
use ddea_control::discrete::Method;
use ddea_control::tuning::DutyDesign;
use ddea_control::{DiscretePi, PiConfig};

const TS: f64 = 1e-5;
const PI: PiConfig = PiConfig {
    kp: 0.01,
    ki: 10.,
    bias: 0.5,
    lower: 0.05,
    upper: 0.95,
};

fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 1e-12,
        "实测 {actual}，期望 {expected}"
    );
}

#[test]
fn uc01_pi_recovers_on_the_first_reverse_sample() -> Result<(), String> {
    let mut fresh = DiscretePi::new(PI, 0.)?;
    let first = fresh.step(1., 0., TS)?;
    near(first.integral, 0.0001);
    near(first.duty, 0.5101);
    assert!(!first.frozen);
    for (sign, limit, expected) in [(1., 0.95, 0.9399), (-1., 0.05, 0.0601)] {
        for count in [1, 200] {
            let mut controller = DiscretePi::new(PI, sign * 0.45)?;
            for _ in 0..count {
                let saturated = controller.step(sign, 0., TS)?;
                assert!(saturated.frozen);
                near(saturated.integral, sign * 0.45);
                near(saturated.duty, limit);
            }
            let reversed = controller.step(-sign, 0., TS)?;
            println!(
                "误差 {sign} V 持续 {count} 拍，反向首拍积分 {:.6}，占空比 {:.6}",
                reversed.integral, reversed.duty
            );
            assert!(!reversed.frozen);
            near(reversed.integral, sign * 0.4499);
            near(reversed.duty, expected);
        }
    }
    Ok(())
}

#[test]
fn uc01_c3_reset_preserves_the_other_instance() -> Result<(), String> {
    let plan = DutyDesign {
        kp: PI.kp,
        ki: PI.ki,
        derivative: None,
        bias: PI.bias,
        lower: PI.lower,
        upper: PI.upper,
    }
    .compile(TS, Method::Zoh)?;
    let mut a = plan.start()?;
    let mut b = plan.start()?;
    // C3 的 ZOH 实现先输出后更新。两实例积累方向相反。
    for k in 0..3 {
        near(a.step(1., 0.)?.duty, 0.51 + 0.0001 * k as f64);
        near(b.step(0., 1.)?.duty, 0.49 - 0.0001 * k as f64);
    }
    a.reset();
    let restarted = a.step(1., 0.)?.duty;
    let untouched = b.step(0., 1.)?.duty;
    println!("复位后目标实例占空比 {restarted:.6}，另一实例占空比 {untouched:.6}");
    near(restarted, 0.51);
    near(untouched, 0.4897);
    Ok(())
}
