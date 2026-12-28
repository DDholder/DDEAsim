//! 控制任务、采样和记录共用的整数时标。
use anyhow::{Result, ensure};

/// 将秒转换为 1 ps 整数刻度。只容忍浮点换算的尾差，不将亚皮秒参数吸附到近邻。
/// 事件同时写出秒数，因此换算回秒时也必须能分辨相邻刻度。
pub fn control_ticks(seconds: f64) -> Result<u64> {
    const SCALE: f64 = 1e12;
    let raw = seconds * SCALE;
    let tick = raw.round();
    ensure!(
        seconds.is_finite() && seconds >= 0.0 && tick < (1_u64 << 53) as f64,
        "控制时间须为非负有限秒数，且不能超出可精确表示的皮秒范围。"
    );
    let restored = tick / SCALE;
    ensure!(
        (tick - 1.0) / SCALE < restored && restored < (tick + 1.0) / SCALE,
        "控制时间过大，无法区分相邻的皮秒刻度。"
    );
    ensure!(
        seconds == restored || (raw - tick).abs() <= (2.0 * f64::EPSILON * tick).min(0.125),
        "控制时间必须能用整数皮秒表示。"
    );
    Ok(tick as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_ticks_checks_precision_and_range() -> Result<()> {
        assert_eq!(control_ticks(0.0)?, 0);
        assert_eq!(control_ticks(1e-12)?, 1);
        assert_eq!(control_ticks(0.1 + 0.2)?, 300_000_000_000);
        for seconds in [
            f64::NEG_INFINITY,
            f64::NAN,
            f64::INFINITY,
            f64::MAX,
            -1e-12,
            1e-24,
            0.5e-12,
            0.00001 + 0.25e-12,
            20_000_000.0,
        ] {
            assert!(control_ticks(seconds).is_err(), "{seconds}");
        }
        Ok(())
    }
}
