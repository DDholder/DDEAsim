#include "check.hpp"

#include <ddea/app/metrics.hpp>

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <exception>
#include <iostream>
#include <numbers>
#include <string>
#include <vector>

namespace {

using namespace ddea::app;

double equal_weight_mean(const std::vector<WaveformSample>& samples) {
    double sum = 0.0;
    for (const auto& s : samples) sum += s.value;
    return sum / static_cast<double>(samples.size());
}

double equal_weight_rms(const std::vector<WaveformSample>& samples) {
    double sum2 = 0.0;
    for (const auto& s : samples) sum2 += s.value * s.value;
    return std::sqrt(sum2 / static_cast<double>(samples.size()));
}

const Diagnostic* find_diag(const std::vector<Diagnostic>& diags, std::string_view code) {
    for (const auto& d : diags) {
        if (d.code == code) return &d;
    }
    return nullptr;
}

void test_variable_timestep_rc_avoids_arithmetic_mean_trap() {
    // RC discharge v(t) = exp(-t / 1e-3) over [0, 1e-3] s.
    // Cluster 400 samples densely in [0, 0.2 ms] where v is high, and 80 sparse samples in [0.2 ms, 1 ms].
    SignalSeries sig;
    sig.descriptor = {"v_c", "Capacitor Voltage", SignalQuantity::Voltage, "V", "analog"};
    const double tau = 1e-3;
    for (int k = 0; k < 400; ++k) {
        const double t = 0.0002 * (static_cast<double>(k) / 400.0);
        sig.samples.push_back({t, SampleSide::Continuous, std::exp(-t / tau)});
    }
    for (int k = 0; k <= 80; ++k) {
        const double t = 0.0002 + 0.0008 * (static_cast<double>(k) / 80.0);
        sig.samples.push_back({t, SampleSide::Continuous, std::exp(-t / tau)});
    }

    const double expected_mean = 1.0 - std::exp(-1.0);
    const double expected_rms = std::sqrt(0.5 * (1.0 - std::exp(-2.0)));

    SignalMetrics m;
    std::vector<Diagnostic> diags;
    CHECK(compute_signal_metrics(sig, {0.0, 1e-3, "variable_timestep_trapezoidal"}, m, diags));
    CHECK(diags.empty());

    const double rel_mean_err = std::abs(m.mean - expected_mean) / expected_mean;
    const double rel_rms_err = std::abs(m.rms - expected_rms) / expected_rms;
    CHECK(rel_mean_err <= 1e-4);
    CHECK(rel_rms_err <= 1e-4);

    // Naive equal-weight arithmetic mean/RMS is heavily skewed (> 25% error!) by sample clustering.
    const double naive_mean = equal_weight_mean(sig.samples);
    const double naive_rms = equal_weight_rms(sig.samples);
    CHECK(std::abs(naive_mean - expected_mean) / expected_mean > 0.20);
    CHECK(std::abs(naive_rms - expected_rms) / expected_rms > 0.20);
}

void test_v05_buck_variable_timestep_rms_and_energy() {
    // V05 Buck converter parameters:
    // Vin = 24 V, L = 100 uH, C = 220 uF, f_sw = 100 kHz (T_sw = 10 us),
    // Load step 12 ohm -> 6 ohm at t = 5 ms, simulated 0..10 ms with variable-timestep clustering at switching edges.
    const double vin = 24.0;
    const double l_val = 100e-6;
    const double c_val = 220e-6;
    const double t_sw = 1e-5; // 100 kHz
    const double t_step = 5e-3;
    const double t_end = 10e-3;
    const double r_esr = 0.05;

    SignalSeries s_vin{{"v_in", "Input Voltage", SignalQuantity::Voltage, "V", "analog"}, {}};
    SignalSeries s_iin{{"i_in", "Input Current", SignalQuantity::Current, "A", "analog"}, {}};
    SignalSeries s_vout{{"v_out", "Output Voltage", SignalQuantity::Voltage, "V", "analog"}, {}};
    SignalSeries s_iout{{"i_out", "Output Current", SignalQuantity::Current, "A", "analog"}, {}};
    SignalSeries s_il{{"i_l", "Inductor Current", SignalQuantity::Current, "A", "analog"}, {}};
    SignalSeries s_vloss{{"v_loss", "ESR Drop", SignalQuantity::Voltage, "V", "analog"}, {}};

    // Simple forward Euler / fine RK2 plant with variable dt: fine steps near switch transitions, larger steps mid-phase.
    double i_l = 1.0;
    double v_c = 12.0;
    double t = 0.0;

    // Online trapezoidal accumulators for V05 <= 0.01% verification
    double online_sum_vout = 0.0;
    double online_sum_vout2 = 0.0;
    double online_sum_il2 = 0.0;
    double steady_sum_vout = 0.0;
    double steady_sum_vout2 = 0.0;
    const double steady_t0 = 7e-3;

    const double r_load_init = 12.0;
    s_vin.samples.push_back({0.0, SampleSide::Continuous, vin});
    s_iin.samples.push_back({0.0, SampleSide::Continuous, i_l});
    s_vout.samples.push_back({0.0, SampleSide::Continuous, v_c});
    s_iout.samples.push_back({0.0, SampleSide::Continuous, v_c / r_load_init});
    s_il.samples.push_back({0.0, SampleSide::Continuous, i_l});
    s_vloss.samples.push_back({0.0, SampleSide::Continuous, i_l * r_esr});

    const std::size_t n_cycles = 1000; // 10 ms / 10 us
    for (std::size_t cyc = 0; cyc < n_cycles; ++cyc) {
        const double cyc_t0 = static_cast<double>(cyc) * t_sw;
        const double r_load = (cyc_t0 + 1e-12 >= t_step) ? 6.0 : 12.0;
        // Closed-loop duty compensation for ESR drop
        const double duty = std::clamp((12.0 + i_l * r_esr) / vin + 0.02 * (12.0 - v_c), 0.1, 0.9);
        const double t_on = duty * t_sw;

        if (cyc > 0) {
            // Switch turn-on discontinuity on i_in: Left=0, Right=i_l at cyc_t0
            s_iin.samples.push_back({cyc_t0, SampleSide::Left, 0.0});
            s_iin.samples.push_back({cyc_t0, SampleSide::Right, i_l});
        }

        // Non-uniform sub-intervals within each switching cycle:
        // Cluster 6 tiny steps around switching edge and 2 coarse steps across steady segments.
        const std::vector<double> rel_knots{
            0.0,
            0.02 * t_on, 0.05 * t_on, 0.10 * t_on, 0.90 * t_on, 0.96 * t_on, t_on,
            t_on + 0.05 * (t_sw - t_on), t_on + 0.50 * (t_sw - t_on), t_sw
        };

        for (std::size_t s = 0; s + 1 < rel_knots.size(); ++s) {
            const double t0 = cyc_t0 + rel_knots[s];
            const double t1 = cyc_t0 + rel_knots[s + 1];
            const double dt = t1 - t0;
            if (dt <= 0.0) continue;

            const bool sw_on = (rel_knots[s] + 0.5 * dt) < t_on;
            const double v_sw = sw_on ? vin : 0.0;

            const double prev_vc = v_c;
            const double prev_il = i_l;

            // Midpoint / RK2 step on Buck state equations
            const double di1 = (v_sw - v_c - i_l * r_esr) / l_val;
            const double dv1 = (i_l - v_c / r_load) / c_val;
            const double il_mid = i_l + 0.5 * dt * di1;
            const double vc_mid = v_c + 0.5 * dt * dv1;
            const double di2 = (v_sw - vc_mid - il_mid * r_esr) / l_val;
            const double dv2 = (il_mid - vc_mid / r_load) / c_val;
            i_l += dt * di2;
            v_c += dt * dv2;
            t = t1;

            const double i_out_now = v_c / r_load;
            const double v_loss_now = i_l * r_esr;
            s_vin.samples.push_back({t, SampleSide::Continuous, vin});
            s_vout.samples.push_back({t, SampleSide::Continuous, v_c});
            s_iout.samples.push_back({t, SampleSide::Continuous, i_out_now});
            s_il.samples.push_back({t, SampleSide::Continuous, i_l});
            s_vloss.samples.push_back({t, SampleSide::Continuous, v_loss_now});

            if (s + 1 == 6) {
                // Switch turn-off discontinuity at cyc_t0 + t_on: Left=i_l, Right=0
                s_iin.samples.push_back({t, SampleSide::Left, i_l});
                s_iin.samples.push_back({t, SampleSide::Right, 0.0});
            } else if (s + 1 == rel_knots.size() - 1 && cyc + 1 < n_cycles) {
                // Avoid duplicate timestamp with next cycle's turn-on jump at cyc_t0 + t_sw
            } else {
                s_iin.samples.push_back({t, SampleSide::Continuous, sw_on ? i_l : 0.0});
            }

            online_sum_vout += 0.5 * (prev_vc + v_c) * dt;
            online_sum_vout2 += 0.5 * (prev_vc * prev_vc + v_c * v_c) * dt;
            online_sum_il2 += 0.5 * (prev_il * prev_il + i_l * i_l) * dt;
            if (t0 >= steady_t0) {
                steady_sum_vout += 0.5 * (prev_vc + v_c) * dt;
                steady_sum_vout2 += 0.5 * (prev_vc * prev_vc + v_c * v_c) * dt;
            }
        }
    }

    const double online_mean_vout = online_sum_vout / t_end;
    const double online_rms_vout = std::sqrt(online_sum_vout2 / t_end);
    const double online_rms_il = std::sqrt(online_sum_il2 / t_end);
    const double steady_online_rms = std::sqrt(steady_sum_vout2 / (t_end - steady_t0));

    WaveformDataset ds;
    ds.fixture_id = "v05_buck";
    ds.signals = {s_vin, s_iin, s_vout, s_iout, s_il, s_vloss};

    std::vector<Diagnostic> diags;
    SignalMetrics m_vout;
    SignalMetrics m_il;
    SignalMetrics m_steady;
    CHECK(compute_signal_metrics(ds.signals[2], {0.0, t_end, "variable_timestep_trapezoidal"}, m_vout, diags));
    CHECK(compute_signal_metrics(ds.signals[4], {0.0, t_end, "variable_timestep_trapezoidal"}, m_il, diags));
    CHECK(compute_signal_metrics(ds.signals[2], {steady_t0, t_end, "variable_timestep_trapezoidal"}, m_steady, diags));
    CHECK(diags.empty());

    // V05 threshold <= 0.01% (1e-4)
    CHECK(std::abs(m_vout.mean - online_mean_vout) / online_mean_vout <= 1e-4);
    CHECK(std::abs(m_vout.rms - online_rms_vout) / online_rms_vout <= 1e-4);
    CHECK(std::abs(m_il.rms - online_rms_il) / online_rms_il <= 1e-4);
    CHECK(std::abs(m_steady.rms - steady_online_rms) / steady_online_rms <= 1e-4);

    // Equal-weight arithmetic mean on i_l (due to dense clustering at switching transitions) disagrees with time-weighted mean.
    const double naive_il_rms = equal_weight_rms(s_il.samples);
    CHECK(std::abs(naive_il_rms - m_il.rms) / m_il.rms > 1e-4);

    // Energy breakdown check on Buck circuit:
    // Note: i_in uses switched current (piecewise continuous except jump at t_on), so check energy conservation on
    // continuous-time RK2 plant: e_in - e_out - e_esr - delta_e_stored should be very small relative to total energy.
    EnergyConfig ecfg;
    ecfg.window = {0.0, t_end, "variable_timestep_trapezoidal"};
    ecfg.inputs = {{"", "v_in", "i_in"}};
    ecfg.outputs = {{"", "v_out", "i_out"}};
    ecfg.losses = {{"", "v_loss", "i_l"}};
    ecfg.storage = {
        {"L1", "inductor", "i_l", l_val},
        {"C1", "capacitor", "v_out", c_val},
    };
    EnergyBreakdown eb;
    CHECK(compute_energy_breakdown(ds, ecfg, eb, diags));
    CHECK(diags.empty());
    CHECK(eb.input_energy_j > 0.05);
    CHECK(eb.output_energy_j > 0.05);
    CHECK(eb.explicit_loss_energy_j > 0.0);
    CHECK(eb.efficiency > 0.85 && eb.efficiency <= 1.0);
    // Discretization residual between continuous RK2 and piecewise-linear trapezoidal over 1000 cycles is tiny.
    CHECK(std::abs(eb.balance_residual_j) / eb.input_energy_j < 5e-3);
}

void test_synthetic_thd_and_error_cases() {
    // f0 = 50 Hz, 10 steady cycles starting at 0.02 s -> window [0.02, 0.22].
    // Signal = 1.5 + 10.0*sin(2*pi*50*t) + 0.30*sin(2*pi*150*t + 0.4) -> true THD = 0.03 (3.0%).
    const double f0 = 50.0;
    const double dc = 1.5;
    const double a1 = 10.0;
    const double a3 = 0.30;
    const double expected_thd = a3 / a1;

    SignalSeries sig{{"i_ac", "AC Current", SignalQuantity::Current, "A", "analog"}, {}};
    double t = 0.0;
    std::size_t step_idx = 0;
    while (t <= 0.25) {
        const double val = dc +
                           a1 * std::sin(2.0 * std::numbers::pi * f0 * t) +
                           a3 * std::sin(2.0 * std::numbers::pi * 3.0 * f0 * t + 0.4);
        sig.samples.push_back({t, SampleSide::Continuous, val});
        // Alternate non-uniform variable timesteps (5 us, 12 us, 8 us)
        const double dt = (step_idx % 3 == 0) ? 5.0e-6 : ((step_idx % 3 == 1) ? 1.2e-5 : 8.0e-6);
        t += dt;
        ++step_idx;
    }

    ThdConfig cfg;
    cfg.fundamental_hz = 50.0;
    cfg.steady_start_time = 0.02;
    cfg.cycle_count = 10;
    cfg.min_harmonic = 2;
    cfg.max_harmonic = 40;
    cfg.resample_rate_hz = 0.0; // auto (>= 20 kHz)
    cfg.antialias_strategy = "cell_average_boxcar";

    ThdResult auto_res;
    std::vector<Diagnostic> diags;
    CHECK(compute_thd(sig, cfg, auto_res, diags));
    CHECK(diags.empty());
    CHECK(auto_res.resample_rate_hz >= 20000.0);
    CHECK(std::abs(auto_res.thd_ratio - expected_thd) / expected_thd <= 2e-4);

    // Explicit coherent oversampling rate (40 kHz) achieves <= 0.01% (1e-4) vs analytical A3/A1.
    cfg.resample_rate_hz = 40000.0;
    ThdResult res;
    CHECK(compute_thd(sig, cfg, res, diags));
    CHECK(diags.empty());
    CHECK(res.cycle_count == 10);
    CHECK(res.min_harmonic == 2 && res.max_harmonic == 40);
    CHECK(res.antialias_strategy == "cell_average_boxcar");
    CHECK(res.resample_rate_hz >= 40000.0);
    CHECK(std::abs(res.dc_offset - dc) <= 1e-3);
    CHECK(std::abs(res.fundamental_rms - (a1 / std::numbers::sqrt2)) / (a1 / std::numbers::sqrt2) <= 1e-4);
    CHECK(std::abs(res.harmonic_rms.at(3) - (a3 / std::numbers::sqrt2)) / (a3 / std::numbers::sqrt2) <= 1e-4);
    CHECK(std::abs(res.thd_ratio - expected_thd) / expected_thd <= 1e-4);
    CHECK(std::abs(res.thd_percent - expected_thd * 100.0) / (expected_thd * 100.0) <= 1e-4);

    // Nyquist aliasing rejection: 2 * 40 * 50 = 4000 Hz -> must fail with thd.aliasing_risk
    {
        ThdConfig alias_cfg = cfg;
        alias_cfg.resample_rate_hz = 4000.0;
        ThdResult bad;
        std::vector<Diagnostic> errs;
        CHECK(!compute_thd(sig, alias_cfg, bad, errs));
        CHECK(find_diag(errs, "thd.aliasing_risk") != nullptr);
    }

    // Invalid strategy rejection -> thd.invalid_strategy
    {
        ThdConfig strat_cfg = cfg;
        strat_cfg.antialias_strategy = "naive_point_sample";
        ThdResult bad;
        std::vector<Diagnostic> errs;
        CHECK(!compute_thd(sig, strat_cfg, bad, errs));
        CHECK(find_diag(errs, "thd.invalid_strategy") != nullptr);
    }

    // Zero fundamental -> thd.zero_fundamental (0.0 and non-zero constant DC signals)
    for (const double dc_val : {0.0, 5.0, 12.0, 1000.0, 1e6, 1e9}) {
        SignalSeries dc_sig{{"v_dc", "DC", SignalQuantity::Voltage, "V", "analog"},
                            {{0.0, SampleSide::Continuous, dc_val},
                             {0.15, SampleSide::Continuous, dc_val},
                             {0.3, SampleSide::Continuous, dc_val}}};
        ThdResult bad;
        std::vector<Diagnostic> errs;
        CHECK(!compute_thd(dc_sig, cfg, bad, errs));
        CHECK(find_diag(errs, "thd.zero_fundamental") != nullptr);
    }

    // Large DC offset (1e6 V) + AC fundamental (10 A) + 3rd harmonic (0.3 A) -> |thd_ratio - 0.03| <= 1e-4
    {
        const double large_dc = 1e6;
        SignalSeries big_dc_ac{{"v_big_dc_ac", "Big DC + AC", SignalQuantity::Voltage, "V", "analog"}, {}};
        double t_cur = 0.0;
        std::size_t idx = 0;
        while (t_cur <= 0.25) {
            const double val = large_dc +
                               a1 * std::sin(2.0 * std::numbers::pi * f0 * t_cur) +
                               a3 * std::sin(2.0 * std::numbers::pi * 3.0 * f0 * t_cur + 0.4);
            big_dc_ac.samples.push_back({t_cur, SampleSide::Continuous, val});
            const double dt = (idx % 3 == 0) ? 5.0e-6 : ((idx % 3 == 1) ? 1.2e-5 : 8.0e-6);
            t_cur += dt;
            ++idx;
        }
        ThdResult big_res;
        std::vector<Diagnostic> big_diags;
        CHECK(compute_thd(big_dc_ac, cfg, big_res, big_diags));
        CHECK(big_diags.empty());
        CHECK(std::abs(big_res.thd_ratio - expected_thd) <= 1e-4);
    }
}

void test_lossless_and_lossy_analytical_energy_balance() {
    // 1) Lossless LC tank: L = 100 uH, C = 100 uF, omega = 1/sqrt(LC) = 10000 rad/s.
    // v_c(t) = V0*cos(omega*t), i_l(t) = (V0 / Z0)*sin(omega*t), Z0 = sqrt(L/C) = 1 ohm, V0 = 10 V.
    // Exact energy stored 0.5*C*v^2 + 0.5*L*i^2 == constant => balance_residual_j == 0.
    {
        const double l_val = 100e-6;
        const double c_val = 100e-6;
        const double omega = 1.0 / std::sqrt(l_val * c_val);
        const double v0 = 10.0;
        const double z0 = std::sqrt(l_val / c_val);

        SignalSeries vc{{"v_c", "Cap Voltage", SignalQuantity::Voltage, "V", "analog"}, {}};
        SignalSeries il{{"i_l", "Inductor Current", SignalQuantity::Current, "A", "analog"}, {}};
        for (int k = 0; k <= 500; ++k) {
            const double t = 0.0005 * (static_cast<double>(k) / 500.0);
            vc.samples.push_back({t, SampleSide::Continuous, v0 * std::cos(omega * t)});
            il.samples.push_back({t, SampleSide::Continuous, (v0 / z0) * std::sin(omega * t)});
        }

        WaveformDataset ds;
        ds.signals = {vc, il};
        EnergyConfig cfg;
        cfg.window = {0.0, 0.0004, "variable_timestep_trapezoidal"};
        cfg.storage = {
            {"C1", "capacitor", "v_c", c_val},
            {"L1", "inductor", "i_l", l_val},
        };
        EnergyBreakdown eb;
        std::vector<Diagnostic> diags;
        CHECK(compute_energy_breakdown(ds, cfg, eb, diags));
        CHECK(diags.empty());
        CHECK(std::abs(eb.delta_stored_energy_j) < 1e-12);
        CHECK(std::abs(eb.balance_residual_j) < 1e-12);
    }

    // 2) Lossy RL step: Vin = 24 V, R = 6 ohm, L = 120 uH (tau = 20 us), over [0, 100 us].
    // i(t) = (Vin/R)*(1 - exp(-t/tau)), v_r(t) = i(t)*R, p_in = Vin*i(t), p_loss = v_r(t)*i(t).
    // e_in - e_loss - 0.5*L*i(T)^2 == 0 analytically!
    {
        const double vin = 24.0;
        const double r = 6.0;
        const double l_val = 120e-6;
        const double tau = l_val / r;

        SignalSeries sv_in{{"v_in", "Vin", SignalQuantity::Voltage, "V", "analog"}, {}};
        SignalSeries sv_r{{"v_r", "Vr", SignalQuantity::Voltage, "V", "analog"}, {}};
        SignalSeries si{{"i_l", "Il", SignalQuantity::Current, "A", "analog"}, {}};
        for (int k = 0; k <= 2000; ++k) {
            // Non-uniform quadratic spacing
            const double u = static_cast<double>(k) / 2000.0;
            const double t = 1e-4 * (0.5 * u + 0.5 * u * u);
            const double i_val = (vin / r) * (1.0 - std::exp(-t / tau));
            sv_in.samples.push_back({t, SampleSide::Continuous, vin});
            sv_r.samples.push_back({t, SampleSide::Continuous, i_val * r});
            si.samples.push_back({t, SampleSide::Continuous, i_val});
        }

        WaveformDataset ds;
        ds.signals = {sv_in, sv_r, si};
        EnergyConfig cfg;
        cfg.window = {0.0, 1e-4, "variable_timestep_trapezoidal"};
        cfg.inputs = {{"", "v_in", "i_l"}};
        cfg.losses = {{"", "v_r", "i_l"}};
        cfg.storage = {{"L1", "inductor", "i_l", l_val}};

        EnergyBreakdown eb;
        std::vector<Diagnostic> diags;
        CHECK(compute_energy_breakdown(ds, cfg, eb, diags));
        CHECK(diags.empty());
        CHECK(eb.input_energy_j > 0.0);
        CHECK(eb.explicit_loss_energy_j > 0.0);
        CHECK(eb.delta_stored_energy_j > 0.0);
        CHECK(std::abs(eb.balance_residual_j) < 1e-7);
    }
}

} // namespace

int main() {
    try {
        test_variable_timestep_rc_avoids_arithmetic_mean_trap();
        test_v05_buck_variable_timestep_rms_and_energy();
        test_synthetic_thd_and_error_cases();
        test_lossless_and_lossy_analytical_energy_balance();
    } catch (const std::exception& e) {
        std::cerr << "app_metrics_thd_energy_test failure: " << e.what() << '\n';
        return 1;
    }
    return 0;
}
