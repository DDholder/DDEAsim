#include <ddea/app/metrics.hpp>

#include <algorithm>
#include <cmath>
#include <limits>
#include <numbers>

namespace ddea::app {
namespace {

struct NeumaierSum {
    double sum = 0.0;
    double c = 0.0;

    void add(double x) noexcept {
        const double t = sum + x;
        if (std::abs(sum) >= std::abs(x)) {
            c += (sum - t) + x;
        } else {
            c += (x - t) + sum;
        }
        sum = t;
    }

    double value() const noexcept { return sum + c; }
};

double interpolate_segment(const WaveformSample& a,
                           const WaveformSample& b,
                           double t,
                           bool is_analog) noexcept {
    if (!is_analog) {
        return a.value;
    }
    const double dt = b.time - a.time;
    if (dt <= 0.0) {
        return b.value;
    }
    const double alpha = (t - a.time) / dt;
    return a.value + alpha * (b.value - a.value);
}

bool validate_series_and_window(const SignalSeries& series,
                                double start_time,
                                double end_time,
                                bool allow_boundary_ulp_slack,
                                std::string_view pointer,
                                std::vector<Diagnostic>& diagnostics,
                                bool& is_analog_out,
                                double& clamped_start,
                                double& clamped_end) {
    const std::string& sig_id = series.descriptor.id;
    if (series.samples.empty()) {
        diagnostics.push_back({"samples.empty", "", sig_id, 0,
                               "Cannot compute metrics on empty signal '" + sig_id + "'"});
        return false;
    }
    if (!std::isfinite(start_time) || !std::isfinite(end_time) || end_time <= start_time) {
        diagnostics.push_back({"window.invalid", std::string(pointer), sig_id, 0,
                               "Statistical window requires finite startTime < endTime"});
        return false;
    }

    const double domain_start = series.samples.front().time;
    const double domain_end = series.samples.back().time;
    const double start_slack = allow_boundary_ulp_slack
                                   ? 1e-13 * std::max(1.0, std::abs(domain_start))
                                   : 0.0;
    const double end_slack = allow_boundary_ulp_slack
                                 ? 1e-13 * std::max(1.0, std::abs(domain_end))
                                 : 0.0;

    if (start_time + start_slack < domain_start || end_time - end_slack > domain_end) {
        diagnostics.push_back({"window.out_of_range", std::string(pointer), sig_id, 0,
                               "Statistical window [" + std::to_string(start_time) + ", " +
                                   std::to_string(end_time) + "] falls outside signal '" +
                                   sig_id + "' domain [" +
                                   std::to_string(domain_start) + ", " +
                                   std::to_string(domain_end) + "]"});
        return false;
    }

    clamped_start = std::max(start_time, domain_start);
    clamped_end = std::min(end_time, domain_end);
    if (clamped_end <= clamped_start) {
        diagnostics.push_back({"window.invalid", std::string(pointer), sig_id, 0,
                               "Statistical window has zero effective duration"});
        return false;
    }

    is_analog_out = (series.descriptor.kind == "analog");
    if (!is_analog_out && series.descriptor.kind != "discrete" &&
        series.descriptor.kind != "register") {
        diagnostics.push_back({"kind.invalid", "", sig_id, 0,
                               "Unsupported signal kind '" + series.descriptor.kind + "'"});
        return false;
    }
    return true;
}

std::vector<WaveformSample> slice_signal_window(const std::vector<WaveformSample>& samples,
                                                double start_time,
                                                double end_time,
                                                bool is_analog) {
    const std::size_t n = samples.size();
    std::vector<WaveformSample> sliced;
    sliced.reserve(n + 2);

    auto it_start = std::lower_bound(samples.begin(), samples.end(), start_time,
                                     [](const WaveformSample& s, double t) { return s.time < t; });
    std::size_t k = static_cast<std::size_t>(it_start - samples.begin());

    if (k < n && samples[k].time == start_time) {
        if (samples[k].side == SampleSide::Left) {
            ++k;
        }
    } else {
        const double y_start = interpolate_segment(samples[k - 1], samples[k], start_time, is_analog);
        sliced.push_back(WaveformSample{start_time, SampleSide::Continuous, y_start});
    }

    while (k < n && samples[k].time < end_time) {
        sliced.push_back(samples[k]);
        ++k;
    }

    if (k < n && samples[k].time == end_time) {
        sliced.push_back(samples[k]);
    } else {
        const double y_end = interpolate_segment(samples[k - 1], samples[k], end_time, is_analog);
        sliced.push_back(WaveformSample{end_time, SampleSide::Continuous, y_end});
    }

    return sliced;
}

bool integrate_power_channel(const WaveformDataset& dataset,
                             const PowerChannelSpec& channel,
                             const StatisticalWindow& window,
                             double& energy_out,
                             std::vector<Diagnostic>& diagnostics) {
    energy_out = 0.0;
    if (!channel.power_signal_id.empty()) {
        const SignalSeries* p = dataset.find_signal(channel.power_signal_id);
        if (!p) {
            diagnostics.push_back({"energy.missing_signal", "", channel.power_signal_id, 0,
                                   "Missing power signal '" + channel.power_signal_id + "'"});
            return false;
        }
        SignalMetrics m;
        if (!compute_signal_metrics(*p, window, m, diagnostics)) {
            return false;
        }
        energy_out = m.mean * (window.end_time - window.start_time);
        return true;
    }

    if (channel.voltage_signal_id.empty() || channel.current_signal_id.empty()) {
        diagnostics.push_back({"energy.invalid_channel", "", "", 0,
                               "Power channel requires either powerSignalId or both voltageSignalId and currentSignalId"});
        return false;
    }

    const SignalSeries* v = dataset.find_signal(channel.voltage_signal_id);
    if (!v) {
        diagnostics.push_back({"energy.missing_signal", "", channel.voltage_signal_id, 0,
                               "Missing voltage signal '" + channel.voltage_signal_id + "'"});
        return false;
    }
    const SignalSeries* i = dataset.find_signal(channel.current_signal_id);
    if (!i) {
        diagnostics.push_back({"energy.missing_signal", "", channel.current_signal_id, 0,
                               "Missing current signal '" + channel.current_signal_id + "'"});
        return false;
    }

    bool v_analog = false;
    bool i_analog = false;
    double vs = 0.0, ve = 0.0, is = 0.0, ie = 0.0;
    if (!validate_series_and_window(*v, window.start_time, window.end_time, false,
                                    "/energy/window", diagnostics, v_analog, vs, ve) ||
        !validate_series_and_window(*i, window.start_time, window.end_time, false,
                                    "/energy/window", diagnostics, i_analog, is, ie)) {
        return false;
    }

    const auto sliced_v = slice_signal_window(v->samples, vs, ve, v_analog);
    const auto sliced_i = slice_signal_window(i->samples, is, ie, i_analog);

    std::vector<double> merged_times;
    merged_times.reserve(sliced_v.size() + sliced_i.size());
    for (const auto& s : sliced_v) merged_times.push_back(s.time);
    for (const auto& s : sliced_i) merged_times.push_back(s.time);
    std::sort(merged_times.begin(), merged_times.end());
    merged_times.erase(std::unique(merged_times.begin(), merged_times.end()), merged_times.end());

    NeumaierSum sum;
    std::size_t iv = 0;
    std::size_t ii = 0;
    for (std::size_t k = 0; k + 1 < merged_times.size(); ++k) {
        const double t0 = merged_times[k];
        const double t1 = merged_times[k + 1];
        const double dt = t1 - t0;
        if (dt <= 0.0) continue;

        while (iv + 1 < sliced_v.size() && sliced_v[iv + 1].time <= t0) ++iv;
        while (ii + 1 < sliced_i.size() && sliced_i[ii + 1].time <= t0) ++ii;

        if (iv + 1 >= sliced_v.size() || ii + 1 >= sliced_i.size()) {
            continue;
        }

        const double v0 = interpolate_segment(sliced_v[iv], sliced_v[iv + 1], t0, v_analog);
        const double v1 = interpolate_segment(sliced_v[iv], sliced_v[iv + 1], t1, v_analog);
        const double i0 = interpolate_segment(sliced_i[ii], sliced_i[ii + 1], t0, i_analog);
        const double i1 = interpolate_segment(sliced_i[ii], sliced_i[ii + 1], t1, i_analog);

        const double dv = v1 - v0;
        const double di = i1 - i0;
        sum.add(dt * (v0 * i0 + 0.5 * (v0 * di + i0 * dv) + (1.0 / 3.0) * dv * di));
    }

    energy_out = sum.value();
    return true;
}

} // namespace

std::optional<StatisticalWindow> default_statistical_window(const WaveformDataset& dataset) {
    if (dataset.analytical_reference.has_value()) {
        return StatisticalWindow{
            dataset.analytical_reference->window_start,
            dataset.analytical_reference->window_end,
            "variable_timestep_trapezoidal",
        };
    }
    if (dataset.signals.empty()) {
        return std::nullopt;
    }
    double start = -std::numeric_limits<double>::infinity();
    double end = std::numeric_limits<double>::infinity();
    for (const auto& sig : dataset.signals) {
        if (sig.samples.empty()) return std::nullopt;
        start = std::max(start, sig.samples.front().time);
        end = std::min(end, sig.samples.back().time);
    }
    if (!std::isfinite(start) || !std::isfinite(end) || end <= start) {
        return std::nullopt;
    }
    return StatisticalWindow{start, end, "variable_timestep_trapezoidal"};
}

bool compute_signal_metrics(const SignalSeries& series,
                            const StatisticalWindow& window,
                            SignalMetrics& out,
                            std::vector<Diagnostic>& diagnostics) {
    out = SignalMetrics{};
    bool is_analog = false;
    double t_start = 0.0;
    double t_end = 0.0;
    if (!validate_series_and_window(series, window.start_time, window.end_time, false,
                                    "/statisticalWindow", diagnostics, is_analog, t_start, t_end)) {
        return false;
    }

    const auto sliced = slice_signal_window(series.samples, t_start, t_end, is_analog);

    double min_v = sliced.front().value;
    double max_v = sliced.front().value;
    for (const auto& pt : sliced) {
        min_v = std::min(min_v, pt.value);
        max_v = std::max(max_v, pt.value);
    }

    NeumaierSum int_y;
    NeumaierSum int_y2;
    for (std::size_t i = 0; i + 1 < sliced.size(); ++i) {
        const double dt = sliced[i + 1].time - sliced[i].time;
        if (dt <= 0.0) continue; // Jump pair (Left -> Right) at identical timestamp has dt = 0.
        const double y0 = sliced[i].value;
        const double y1 = sliced[i + 1].value;
        if (is_analog) {
            int_y.add(0.5 * (y0 + y1) * dt);
            int_y2.add(0.5 * (y0 * y0 + y1 * y1) * dt);
        } else {
            // Zero-Order Hold (ZOH) rectangular integration for discrete / register signals.
            int_y.add(y0 * dt);
            int_y2.add((y0 * y0) * dt);
        }
    }

    const double span = t_end - t_start;
    out.sample_count = sliced.size();
    out.mean = int_y.value() / span;
    out.rms = std::sqrt(std::max(0.0, int_y2.value() / span));
    out.min = min_v;
    out.max = max_v;
    return true;
}

bool compute_dataset_metrics(const WaveformDataset& dataset,
                             const StatisticalWindow& window,
                             std::map<std::string, SignalMetrics>& out,
                             std::vector<Diagnostic>& diagnostics) {
    out.clear();
    bool all_ok = true;
    for (const auto& sig : dataset.signals) {
        SignalMetrics m;
        if (!compute_signal_metrics(sig, window, m, diagnostics)) {
            all_ok = false;
        } else {
            out.emplace(sig.descriptor.id, m);
        }
    }
    return all_ok;
}

bool compute_thd(const SignalSeries& series,
                 const ThdConfig& config,
                 ThdResult& out,
                 std::vector<Diagnostic>& diagnostics) {
    out = ThdResult{};
    const std::string& sig_id = series.descriptor.id;

    if (!std::isfinite(config.fundamental_hz) || config.fundamental_hz <= 0.0) {
        diagnostics.push_back({"thd.invalid_config", "/thd/fundamentalHz", sig_id, 0,
                               "THD fundamentalHz must be finite and > 0"});
        return false;
    }
    if (!std::isfinite(config.steady_start_time)) {
        diagnostics.push_back({"thd.invalid_config", "/thd/steadyStartTime", sig_id, 0,
                               "THD steadyStartTime must be finite"});
        return false;
    }
    if (config.cycle_count < 1) {
        diagnostics.push_back({"thd.invalid_config", "/thd/cycleCount", sig_id, 0,
                               "THD cycleCount must be >= 1"});
        return false;
    }
    if (config.min_harmonic < 2 || config.min_harmonic > config.max_harmonic) {
        diagnostics.push_back({"thd.invalid_config", "/thd/maxHarmonic", sig_id, 0,
                               "THD requires 2 <= minHarmonic <= maxHarmonic"});
        return false;
    }
    if (config.antialias_strategy != "cell_average_boxcar") {
        diagnostics.push_back({"thd.invalid_strategy", "/thd/antialiasStrategy", sig_id, 0,
                               "Unsupported antialiasStrategy '" + config.antialias_strategy +
                                   "' (expected 'cell_average_boxcar')"});
        return false;
    }
    if (!std::isfinite(config.resample_rate_hz) || config.resample_rate_hz < 0.0) {
        diagnostics.push_back({"thd.invalid_config", "/thd/resampleRateHz", sig_id, 0,
                               "THD resampleRateHz must be finite and >= 0"});
        return false;
    }

    std::size_t samples_per_fundamental = 0;
    if (config.resample_rate_hz == 0.0) {
        const std::size_t min_for_20k = static_cast<std::size_t>(
            std::ceil(20000.0 / config.fundamental_hz));
        samples_per_fundamental = std::max<std::size_t>({
            256u,
            static_cast<std::size_t>(10) * static_cast<std::size_t>(config.max_harmonic),
            min_for_20k,
        });
    } else {
        const double nyquist_limit =
            2.0 * static_cast<double>(config.max_harmonic) * config.fundamental_hz;
        if (config.resample_rate_hz <= nyquist_limit) {
            diagnostics.push_back({"thd.aliasing_risk", "/thd/resampleRateHz", sig_id, 0,
                                   "Resample rate " + std::to_string(config.resample_rate_hz) +
                                       " Hz violates Nyquist margin (> 2 * maxHarmonic * fundamentalHz = " +
                                       std::to_string(nyquist_limit) + " Hz)"});
            return false;
        }
        const long long rounded = std::llround(config.resample_rate_hz / config.fundamental_hz);
        samples_per_fundamental = std::max<std::size_t>(
            static_cast<std::size_t>(2) * static_cast<std::size_t>(config.max_harmonic) + 1,
            static_cast<std::size_t>(std::max<long long>(1, rounded)));
    }

    const double requested_start = config.steady_start_time;
    const double requested_end =
        requested_start + static_cast<double>(config.cycle_count) / config.fundamental_hz;

    bool is_analog = false;
    double window_start = 0.0;
    double window_end = 0.0;
    if (!validate_series_and_window(series, requested_start, requested_end, true,
                                    "/thd", diagnostics, is_analog, window_start, window_end)) {
        return false;
    }

    const double duration = window_end - window_start;
    const std::size_t n_total = config.cycle_count * samples_per_fundamental;
    const auto sliced = slice_signal_window(series.samples, window_start, window_end, is_analog);

    // Anti-aliased cell-average boxcar resampling over [window_start, window_end].
    std::vector<double> cells(n_total, 0.0);
    std::size_t seg = 0;
    NeumaierSum dc_sum;
    for (std::size_t k = 0; k < n_total; ++k) {
        const double bin_start =
            window_start + (static_cast<double>(k) * duration) / static_cast<double>(n_total);
        const double bin_end =
            (k + 1 == n_total)
                ? window_end
                : window_start +
                      (static_cast<double>(k + 1) * duration) / static_cast<double>(n_total);
        const double bin_dt = bin_end - bin_start;
        NeumaierSum bin_int;
        double cur_t = bin_start;
        while (seg + 1 < sliced.size() && cur_t < bin_end) {
            const double seg_t0 = sliced[seg].time;
            const double seg_t1 = sliced[seg + 1].time;
            if (seg_t1 <= cur_t) {
                ++seg;
                continue;
            }
            const double seg_dt = seg_t1 - seg_t0;
            if (seg_dt <= 0.0) {
                ++seg;
                continue;
            }
            const double sub_end = std::min(bin_end, seg_t1);
            const double sub_dt = sub_end - cur_t;
            if (sub_dt > 0.0) {
                if (is_analog) {
                    const double y_a = interpolate_segment(sliced[seg], sliced[seg + 1], cur_t, true);
                    const double y_b = interpolate_segment(sliced[seg], sliced[seg + 1], sub_end, true);
                    bin_int.add(0.5 * (y_a + y_b) * sub_dt);
                } else {
                    bin_int.add(sliced[seg].value * sub_dt);
                }
                cur_t = sub_end;
            }
            if (seg_t1 <= bin_end) {
                ++seg;
            }
        }
        const double avg = (bin_dt > 0.0) ? (bin_int.value() / bin_dt) : 0.0;
        cells[k] = avg;
        dc_sum.add(avg);
    }

    const double dc_offset = dc_sum.value() / static_cast<double>(n_total);
    double max_abs_cell = 0.0;
    for (std::size_t k = 0; k < n_total; ++k) {
        max_abs_cell = std::max(max_abs_cell, std::abs(cells[k]));
        cells[k] -= dc_offset;
    }

    const auto compute_bin_rms_and_amp = [&](std::size_t bin_k, double& amp_out, double& rms_out) {
        const double delta = (2.0 * std::numbers::pi * static_cast<double>(bin_k)) /
                             static_cast<double>(n_total);
        const double cos_d = std::cos(delta);
        const double sin_d = std::sin(delta);
        double u = 1.0;
        double v = 0.0;
        NeumaierSum re;
        NeumaierSum im;
        for (std::size_t n = 0; n < n_total; ++n) {
            if ((n & 255u) == 0u && n != 0u) {
                const double theta = delta * static_cast<double>(n);
                u = std::cos(theta);
                v = std::sin(theta);
            }
            const double x = cells[n];
            re.add(x * u);
            im.add(-x * v);
            const double u_next = u * cos_d - v * sin_d;
            const double v_next = v * cos_d + u * sin_d;
            u = u_next;
            v = v_next;
        }
        const double mag = std::hypot(re.value(), im.value());
        amp_out = (2.0 * mag) / static_cast<double>(n_total);
        rms_out = amp_out / std::numbers::sqrt2;
    };

    double fund_amp = 0.0;
    double fund_rms = 0.0;
    compute_bin_rms_and_amp(config.cycle_count, fund_amp, fund_rms);
    const double zero_tol =
        std::max(1e-15, 1e-13 * std::max(std::abs(dc_offset), max_abs_cell));
    if (fund_rms <= zero_tol) {
        diagnostics.push_back({"thd.zero_fundamental", "/thd/fundamentalHz", sig_id, 0,
                               "Fundamental RMS magnitude is effectively zero; cannot compute THD"});
        return false;
    }

    NeumaierSum harm_sq_sum;
    std::map<std::uint32_t, double> harmonic_rms;
    for (std::uint32_t h = config.min_harmonic; h <= config.max_harmonic; ++h) {
        const std::size_t bin_k = static_cast<std::size_t>(h) * config.cycle_count;
        if (bin_k * 2 >= n_total) {
            diagnostics.push_back({"thd.aliasing_risk", "/thd/maxHarmonic", sig_id, 0,
                                   "Harmonic " + std::to_string(h) + " meets or exceeds Nyquist bin"});
            return false;
        }
        double h_amp = 0.0;
        double h_rms = 0.0;
        compute_bin_rms_and_amp(bin_k, h_amp, h_rms);
        harmonic_rms.emplace(h, h_rms);
        harm_sq_sum.add(h_rms * h_rms);
    }

    out.fundamental_hz = config.fundamental_hz;
    out.steady_start_time = window_start;
    out.window_start = window_start;
    out.window_end = window_end;
    out.cycle_count = config.cycle_count;
    out.min_harmonic = config.min_harmonic;
    out.max_harmonic = config.max_harmonic;
    out.resample_count = n_total;
    out.resample_rate_hz = static_cast<double>(n_total) / duration;
    out.antialias_strategy = config.antialias_strategy;
    out.dc_offset = dc_offset;
    out.fundamental_rms = fund_rms;
    out.fundamental_amplitude = fund_amp;
    out.thd_ratio = std::sqrt(std::max(0.0, harm_sq_sum.value())) / fund_rms;
    out.thd_percent = out.thd_ratio * 100.0;
    out.harmonic_rms = std::move(harmonic_rms);
    return true;
}

bool compute_energy_breakdown(const WaveformDataset& dataset,
                              const EnergyConfig& config,
                              EnergyBreakdown& out,
                              std::vector<Diagnostic>& diagnostics) {
    out = EnergyBreakdown{};
    if (!std::isfinite(config.window.start_time) || !std::isfinite(config.window.end_time) ||
        config.window.end_time <= config.window.start_time) {
        diagnostics.push_back({"window.invalid", "/energy/window", "", 0,
                               "Energy breakdown window requires finite startTime < endTime"});
        return false;
    }

    NeumaierSum e_in;
    for (const auto& ch : config.inputs) {
        double e = 0.0;
        if (!integrate_power_channel(dataset, ch, config.window, e, diagnostics)) {
            return false;
        }
        e_in.add(e);
    }

    NeumaierSum e_out;
    for (const auto& ch : config.outputs) {
        double e = 0.0;
        if (!integrate_power_channel(dataset, ch, config.window, e, diagnostics)) {
            return false;
        }
        e_out.add(e);
    }

    NeumaierSum e_loss;
    for (const auto& ch : config.losses) {
        double e = 0.0;
        if (!integrate_power_channel(dataset, ch, config.window, e, diagnostics)) {
            return false;
        }
        e_loss.add(e);
    }

    NeumaierSum e_stored_start;
    NeumaierSum e_stored_end;
    for (const auto& st : config.storage) {
        if (st.kind != "capacitor" && st.kind != "inductor") {
            diagnostics.push_back({"energy.invalid_storage_kind", "/energy/storage", st.signal_id, 0,
                                   "Unsupported storage element kind '" + st.kind +
                                       "' (expected 'capacitor' or 'inductor')"});
            return false;
        }
        if (!std::isfinite(st.value) || st.value < 0.0) {
            diagnostics.push_back({"energy.invalid_storage_value", "/energy/storage", st.signal_id, 0,
                                   "Storage element value must be finite and >= 0"});
            return false;
        }
        const SignalSeries* s = dataset.find_signal(st.signal_id);
        if (!s) {
            diagnostics.push_back({"energy.missing_signal", "/energy/storage", st.signal_id, 0,
                                   "Missing storage signal '" + st.signal_id + "'"});
            return false;
        }
        bool is_analog = false;
        double ws = 0.0, we = 0.0;
        if (!validate_series_and_window(*s, config.window.start_time, config.window.end_time, false,
                                        "/energy/window", diagnostics, is_analog, ws, we)) {
            return false;
        }
        const auto sliced = slice_signal_window(s->samples, ws, we, is_analog);
        const double x_start = sliced.front().value;
        const double x_end = sliced.back().value;
        e_stored_start.add(0.5 * st.value * x_start * x_start);
        e_stored_end.add(0.5 * st.value * x_end * x_end);
    }

    out.window_start = config.window.start_time;
    out.window_end = config.window.end_time;
    out.input_energy_j = e_in.value();
    out.output_energy_j = e_out.value();
    out.explicit_loss_energy_j = e_loss.value();
    out.stored_energy_start_j = e_stored_start.value();
    out.stored_energy_end_j = e_stored_end.value();
    out.delta_stored_energy_j = out.stored_energy_end_j - out.stored_energy_start_j;
    out.balance_residual_j = out.input_energy_j - out.output_energy_j -
                             out.explicit_loss_energy_j - out.delta_stored_energy_j;
    out.efficiency = (out.input_energy_j > 0.0) ? (out.output_energy_j / out.input_energy_j) : 0.0;
    return true;
}

nlohmann::json to_json(const StatisticalWindow& window) {
    return {
        {"startTime", window.start_time},
        {"endTime", window.end_time},
        {"integrationMethod", window.integration_method},
    };
}

nlohmann::json to_json(const SignalMetrics& metrics) {
    if (metrics.rms_only) return {{"rms", metrics.rms}};
    return {
        {"sampleCount", metrics.sample_count},
        {"mean", metrics.mean},
        {"rms", metrics.rms},
        {"min", metrics.min},
        {"max", metrics.max},
    };
}

nlohmann::json to_json(const ThdConfig& config) {
    return {
        {"fundamentalHz", config.fundamental_hz},
        {"steadyStartTime", config.steady_start_time},
        {"cycleCount", config.cycle_count},
        {"minHarmonic", config.min_harmonic},
        {"maxHarmonic", config.max_harmonic},
        {"resampleRateHz", config.resample_rate_hz},
        {"antialiasStrategy", config.antialias_strategy},
    };
}

nlohmann::json to_json(const ThdResult& result) {
    nlohmann::json harmonics = nlohmann::json::object();
    for (const auto& [h, rms] : result.harmonic_rms) {
        harmonics[std::to_string(h)] = rms;
    }
    return {
        {"fundamentalHz", result.fundamental_hz},
        {"steadyStartTime", result.steady_start_time},
        {"windowStart", result.window_start},
        {"windowEnd", result.window_end},
        {"cycleCount", result.cycle_count},
        {"minHarmonic", result.min_harmonic},
        {"maxHarmonic", result.max_harmonic},
        {"resampleRateHz", result.resample_rate_hz},
        {"resampleCount", result.resample_count},
        {"antialiasStrategy", result.antialias_strategy},
        {"dcOffset", result.dc_offset},
        {"fundamentalRms", result.fundamental_rms},
        {"fundamentalAmplitude", result.fundamental_amplitude},
        {"thdRatio", result.thd_ratio},
        {"thdPercent", result.thd_percent},
        {"harmonicRms", std::move(harmonics)},
    };
}

nlohmann::json to_json(const PowerChannelSpec& channel) {
    return {
        {"powerSignalId", channel.power_signal_id},
        {"voltageSignalId", channel.voltage_signal_id},
        {"currentSignalId", channel.current_signal_id},
    };
}

nlohmann::json to_json(const StorageElementSpec& element) {
    return {
        {"id", element.id},
        {"kind", element.kind},
        {"signalId", element.signal_id},
        {"value", element.value},
    };
}

nlohmann::json to_json(const EnergyConfig& config) {
    nlohmann::json inputs = nlohmann::json::array();
    for (const auto& c : config.inputs) inputs.push_back(to_json(c));
    nlohmann::json outputs = nlohmann::json::array();
    for (const auto& c : config.outputs) outputs.push_back(to_json(c));
    nlohmann::json losses = nlohmann::json::array();
    for (const auto& c : config.losses) losses.push_back(to_json(c));
    nlohmann::json storage = nlohmann::json::array();
    for (const auto& s : config.storage) storage.push_back(to_json(s));
    return {
        {"window", to_json(config.window)},
        {"inputs", std::move(inputs)},
        {"outputs", std::move(outputs)},
        {"losses", std::move(losses)},
        {"storage", std::move(storage)},
    };
}

nlohmann::json to_json(const EnergyBreakdown& breakdown) {
    return {
        {"windowStart", breakdown.window_start},
        {"windowEnd", breakdown.window_end},
        {"inputEnergyJ", breakdown.input_energy_j},
        {"outputEnergyJ", breakdown.output_energy_j},
        {"explicitLossEnergyJ", breakdown.explicit_loss_energy_j},
        {"storedEnergyStartJ", breakdown.stored_energy_start_j},
        {"storedEnergyEndJ", breakdown.stored_energy_end_j},
        {"deltaStoredEnergyJ", breakdown.delta_stored_energy_j},
        {"balanceResidualJ", breakdown.balance_residual_j},
        {"efficiency", breakdown.efficiency},
    };
}

} // namespace ddea::app
