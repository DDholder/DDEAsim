//! FFT 预览使用窗相干增益校正；接收机采用高斯中频滤波和复包络检波。
//! 检波在原始、未加窗周期记录上执行，不把单个 FFT 格点当成扫频接收机。
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Channel {
    Plus,
    Minus,
    Common,
    Differential,
}
impl Channel {
    pub fn title(self) -> &'static str {
        match self {
            Self::Plus => "正线",
            Self::Minus => "负线",
            Self::Common => "共模",
            Self::Differential => "差模",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Detector {
    Average,
    Peak,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Window {
    Rectangular,
    Hann,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Receiver {
    pub band_hz: [f64; 2],
    pub rbw_hz: f64,
    pub step_hz: f64,
    pub dwell_s: f64,
    pub detector: Detector,
    pub preview_window: Window,
    pub correction_db: [f64; 2],
    pub delay_s: [f64; 2],
    pub pre_corrected: bool,
    pub noise_floor_dbuv: f64,
}
impl Receiver {
    pub(super) fn validate(&self, fs: f64, n: usize) -> Result<()> {
        let [lo, hi] = self.band_hz;
        if !(128..=1_048_576).contains(&n)
            || ![fs, lo, hi, self.rbw_hz, self.step_hz, self.dwell_s]
                .into_iter()
                .all(positive)
            || hi < lo
            || hi + 2. * self.rbw_hz >= fs / 2.
            || lo < 2. * self.rbw_hz
            || self.step_hz > self.rbw_hz / 2.
            || self.rbw_hz * n as f64 / fs < 4.
            || self.dwell_s * fs > n as f64 + 1e-8
            || self.dwell_s * self.rbw_hz < 4.
        {
            return Err(error(
                "receiver",
                "频带距直流与奈奎斯特边界至少 2 倍 RBW，步进不超过半带宽，驻留及记录至少 4/RBW 秒",
            ));
        }
        let points = ((hi - lo) / self.step_hz).ceil() + 1.;
        if points > 16384. || points * (self.rbw_hz * n as f64 / fs).max(1.) > 4e6 {
            return Err(error("stepHz", "接收机扫频预算不足，请分段计算"));
        }
        if self
            .correction_db
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 200.)
            || self
                .delay_s
                .iter()
                .any(|v| !v.is_finite() || v.abs() * fs >= n as f64 / 2.)
            || !(-300.0..=200.).contains(&self.noise_floor_dbuv)
            || self.pre_corrected && (self.correction_db != [0.; 2] || self.delay_s != [0.; 2])
        {
            return Err(error(
                "correctionDb",
                "线损或探头延时越界，已校准数据不得重复校正",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spectrum {
    pub frequency_hz: f64,
    pub plus_v: Option<C>,
    pub minus_v: Option<C>,
    pub common_v: Option<C>,
    pub differential_v: C,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reading {
    pub frequency_hz: f64,
    pub channel: Channel,
    pub rms_v: f64,
    pub dbuv: Option<f64>,
    pub below_floor: bool,
}

fn weight(window: Window, x: f64) -> f64 {
    match window {
        Window::Hann => 0.5 - 0.5 * (TAU * x).cos(),
        Window::Rectangular => 1.,
    }
}
/// 在指定频率同步解调，直接求投影，避免半格读数的扇贝损失。
pub fn preview_tone(samples: &[f64], fs: f64, f: f64, window: Window) -> Result<C> {
    if samples.len() < 8
        || !positive(fs)
        || !positive(f)
        || f >= fs / 2.
        || samples.iter().any(|v| !v.is_finite())
    {
        return Err(error("samples", "频率或采样序列无效"));
    }
    let mut sum = C::ZERO;
    let mut gain = 0.;
    for (i, v) in samples.iter().enumerate() {
        let w = weight(window, i as f64 / samples.len() as f64);
        sum += C::from_polar(w * v, -TAU * f * i as f64 / fs);
        gain += w;
    }
    Ok(sum * SQRT_2 / gain)
}

/// 仅用于 FFT 预览。周期 Hann 窗频谱为三点卷积，中心权重按相干增益归一化。
pub(super) fn spectrum(
    bins: &[[C; 2]],
    k: usize,
    df: f64,
    window: Window,
    common: bool,
) -> Spectrum {
    let at = |i: usize| match window {
        Window::Rectangular => bins[k][i],
        Window::Hann => bins[k][i] - 0.5 * (bins[k - 1][i] + bins[k + 1][i]),
    };
    let (a, b) = (at(0), at(1));
    let [cm, dm] = modes(a, b);
    Spectrum {
        frequency_hz: k as f64 * df,
        plus_v: common.then_some(a),
        minus_v: common.then_some(b),
        common_v: common.then_some(cm),
        differential_v: dm,
    }
}

/// 输入为未加窗、已校准的单边 RMS 复电压。每个中频通道只反变换通带附近的频点。
pub fn scan(
    bins: &[[C; 2]],
    fs: f64,
    n: usize,
    r: &Receiver,
    common: bool,
    cancel: &AtomicBool,
) -> Result<Vec<Reading>> {
    r.validate(fs, n)?;
    if bins.len() != n / 2 + 1 || bins.iter().flatten().any(|x| !x.is_finite()) {
        return Err(error("bins", "接收机复数输入缺失或长度与记录不符"));
    }
    let df = fs / n as f64;
    let half = (2. * r.rbw_hz / df).ceil() as usize;
    let padded = (half * 8).next_power_of_two();
    let dwell_count = ((padded as f64 * df * r.dwell_s).round() as usize).clamp(1, padded);
    let ifft = FftPlanner::<f64>::new().plan_fft_inverse(padded);
    let mut scratch = vec![C::ZERO; ifft.get_inplace_scratch_len()];
    let mut buf = vec![C::ZERO; padded];
    let [lo, hi] = r.band_hz;
    let count = ((hi - lo) / r.step_hz).ceil() as usize;
    let mut readings = vec![];
    for j in 0..=count {
        poll(cancel)?;
        let f = (lo + r.step_hz * j as f64).min(hi);
        let k = (f / df).round() as usize;
        for channel in [
            Channel::Plus,
            Channel::Minus,
            Channel::Common,
            Channel::Differential,
        ] {
            if !common && channel != Channel::Differential {
                continue;
            }
            buf.fill(C::ZERO);
            for (idx, [p, m]) in bins
                .iter()
                .copied()
                .enumerate()
                .take(k + half + 1)
                .skip(k.saturating_sub(half).max(1))
            {
                // ±RBW/2 处电压为一半，复包络仅用模值，移频不改变读数。
                let x = 2. * (idx as f64 * df - f) / r.rbw_hz;
                let gain = (-std::f64::consts::LN_2 * x * x).exp();
                let v = match channel {
                    Channel::Plus => p,
                    Channel::Minus => m,
                    Channel::Common => (p + m) / 2.,
                    Channel::Differential => p - m,
                };
                buf[(padded + idx - k) % padded] = v * gain;
            }
            ifft.process_with_scratch(&mut buf, &mut scratch);
            let amp = buf[..dwell_count].iter().map(|v| v.norm());
            let rms_v = match r.detector {
                Detector::Average => amp.sum::<f64>() / dwell_count as f64,
                Detector::Peak => amp.fold(0., f64::max),
            };
            let dbuv = dbuv(rms_v);
            readings.push(Reading {
                frequency_hz: f,
                channel,
                rms_v,
                dbuv,
                below_floor: dbuv.is_none_or(|v| v < r.noise_floor_dbuv),
            });
        }
    }
    Ok(readings)
}
