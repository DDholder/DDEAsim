//! 同一 RLC 网络的两条独立计算路径。时域逐支路梯形伴随模型，频域用连续阻抗与周期脉冲卷积。
//! 采样间隔和记录长度由用户选择，保留原始两条曲线以识别带宽、尾部和离散误差。
use super::*;
use rustfft::FftPlanner;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoadStep {
    /// 硬件实测可选线性斜坡，默认使用两端斜率为零的升余弦边沿。
    #[serde(default)]
    pub linear_ramp: bool,
    pub delta_a: f64,
    pub rise_s: f64,
    pub tick_s: f64,
    pub samples: usize,
    pub max_linear_a: f64,
    pub recovery_band_v: f64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepResult {
    pub time_s: Vec<f64>,
    pub load_a: Vec<f64>,
    pub drop_v: Vec<f64>,
    pub convolution_v: Vec<f64>,
    pub peak_v: f64,
    pub convolution_peak_v: f64,
    pub recovery_s: Option<f64>,
    pub convolution_recovery_s: Option<f64>,
    pub final_v: f64,
    pub max_error_v: f64,
    pub peak_error: f64,
    pub recovery_error: Option<f64>,
    pub settled: bool,
}

impl LoadStep {
    pub(super) fn validate(&self, p: &PdnStudy) -> Result<()> {
        if [
            self.delta_a,
            self.tick_s,
            self.max_linear_a,
            self.recovery_band_v,
        ]
        .iter()
        .any(|x| !x.is_finite() || *x <= 0.)
            || !self.rise_s.is_finite()
            || self.rise_s < 0.
            || self.rise_s / self.tick_s >= self.samples as f64 / 4.
            || !self.samples.is_power_of_two()
            || !(64..=32768).contains(&self.samples)
        {
            return Err(error(
                "step",
                "须提供正的采样间隔、恢复带和电流，采样数为 64～32768 的 2 次幂，边沿小于四分之一窗口",
            ));
        }
        if self.delta_a > self.max_linear_a {
            return Err(error(
                "maxLinearA",
                "阶跃超过线性电流范围，请改用含限流的瞬态模型",
            ));
        }
        if p.model_frequency_hz[0] > 0. || 0.5 / self.tick_s > p.model_frequency_hz[1] {
            return Err(error(
                "modelFrequencyHz",
                "阶跃卷积需要覆盖直流至采样频率一半的模型",
            ));
        }
        Ok(())
    }
    pub(super) fn simulate(&self, c: &Circuit, cancel: &AtomicBool) -> Result<StepResult> {
        let n = self.samples;
        let dt = self.tick_s;
        let time_s: Vec<_> = (0..n).map(|k| dt * k as f64).collect();
        let load_a: Vec<_> = time_s
            .iter()
            .map(|&t| {
                if self.rise_s == 0. {
                    self.delta_a
                } else {
                    let fraction = (t / self.rise_s).min(1.);
                    self.delta_a
                        * if self.linear_ramp {
                            fraction
                        } else {
                            0.5 - 0.5 * (std::f64::consts::PI * fraction).cos()
                        }
                }
            })
            .collect();
        let (dc, _) = c.phasor(0., cancel)?;
        let final_v = ac::voltage(&dc, 0, c.ports[0].nodes).re * self.delta_a;
        // 零初态脉冲至记录中点回落，保留后半段供检验周期卷积的尾部泄漏。
        let mut fft = FftPlanner::new();
        let mut buf: Vec<_> = load_a
            .iter()
            .map(|&a| C::new(a, 0.))
            .chain(load_a.iter().map(|&a| C::new(self.delta_a - a, 0.)))
            .collect();
        fft.plan_fft_forward(2 * n).process(&mut buf);
        for i in 0..=n {
            poll(cancel)?;
            let omega = TAU * i as f64 / (2. * n as f64 * dt);
            let (x, _) = c.phasor(omega, cancel)?;
            let z = ac::voltage(&x, 0, c.ports[0].nodes);
            buf[i] *= z;
            if i > 0 && i < n {
                buf[2 * n - i] = buf[i].conj();
            }
        }
        fft.plan_fft_inverse(2 * n).process(&mut buf);
        let convolution_v: Vec<_> = buf[..n].iter().map(|v| v.re / (2 * n) as f64).collect();
        let (mut m, _) = c.stamp();
        let companion: Vec<_> = c
            .branches
            .iter()
            .enumerate()
            .map(|(j, br)| {
                let l = 2. * br.inductance_h / dt;
                let cap = if br.capacitance_f > 0. {
                    dt / (2. * br.capacitance_f)
                } else {
                    0.
                };
                let k = c.n + j;
                m[k][k] = C::new(-(br.resistance_ohm + l + cap), 0.);
                (l, cap)
            })
            .collect();
        let mut dynamic = c
            .interconnect
            .as_ref()
            .map(|v| link::Dynamic::new(v, &mut m, c.n + c.branches.len(), dt));
        let size = m.len();
        let mut unit = blank(size, size);
        for (i, row) in unit.iter_mut().enumerate() {
            row[i] = C::ONE;
        }
        let (inverse, _) = ac::solve(&m, &unit, cancel)?;
        let mut history = vec![(0., 0., 0.); companion.len()];
        let mut drop_v = Vec::with_capacity(n);
        let mut b = vec![0.; size];
        let nodes = c.ports[0].nodes;
        let mut x = vec![0.; size];
        for (t, load) in load_a.iter().enumerate() {
            if t % 128 == 0 {
                poll(cancel)?;
            }
            b.fill(0.);
            for (node, sign) in nodes.into_iter().zip([1., -1.]) {
                if node != 0 {
                    b[node - 1] = sign * load;
                }
            }
            for (j, &(l, cap)) in companion.iter().enumerate() {
                let (i, v_l, v_c) = history[j];
                b[c.n + j] = v_c - v_l + (cap - l) * i;
            }
            if let Some(board) = &dynamic {
                board.rhs(&mut b);
            }
            for (value, row) in x.iter_mut().zip(&inverse) {
                *value = row.iter().zip(&b).map(|(a, b)| a.re * b).sum();
            }
            if x.iter().any(|v| !v.is_finite()) {
                return Err(error("step", "阶跃计算发散，请检查终接和步长"));
            }
            let at = |i: usize| if i == 0 { 0. } else { x[i - 1] };
            drop_v.push(at(nodes[0]) - at(nodes[1]));
            if let Some(board) = &mut dynamic {
                board.advance(&x);
            }
            for (j, &(l, cap)) in companion.iter().enumerate() {
                let (i, v_l, v_c) = history[j];
                let next = x[c.n + j];
                history[j] = (next, l * (next - i) - v_l, v_c + cap * (next + i));
            }
        }
        let metrics = |values: &[f64]| {
            let peak = values.iter().copied().fold(0., f64::max);
            let k = values
                .iter()
                .rposition(|v| (v - final_v).abs() > self.recovery_band_v)
                .map_or(0, |idx| idx + 1);
            (peak, (k < n - n / 20).then_some(k as f64 * dt))
        };
        let (peak_v, recovery_s) = metrics(&drop_v);
        let (convolution_peak_v, convolution_recovery_s) = metrics(&convolution_v);
        let peak_error = (peak_v - convolution_peak_v).abs() / peak_v.abs().max(1e-15);
        let recovery_error = recovery_s
            .zip(convolution_recovery_s)
            .map(|(a, b)| (a - b).abs() / a.max(dt));
        let max_error_v = drop_v
            .iter()
            .zip(&convolution_v)
            .map(|(a, b)| (a - b).abs())
            .fold(0., f64::max);
        Ok(StepResult {
            time_s,
            load_a,
            drop_v,
            convolution_v,
            final_v,
            peak_v,
            convolution_peak_v,
            recovery_s,
            convolution_recovery_s,
            max_error_v,
            peak_error,
            recovery_error,
            settled: recovery_error.is_some(),
        })
    }
}
