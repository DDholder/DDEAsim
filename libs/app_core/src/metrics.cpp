#include <ddea/app/metrics.hpp>

#include <algorithm>
#include <cmath>
#include <limits>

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
    const std::string& sig_id = series.descriptor.id;

    if (series.samples.empty()) {
        diagnostics.push_back({"samples.empty", "", sig_id, 0,
                               "Cannot compute metrics on empty signal '" + sig_id + "'"});
        return false;
    }
    if (!std::isfinite(window.start_time) || !std::isfinite(window.end_time) ||
        window.end_time <= window.start_time) {
        diagnostics.push_back({"window.invalid", "/statisticalWindow", sig_id, 0,
                               "Statistical window requires finite startTime < endTime"});
        return false;
    }
    if (window.start_time < series.samples.front().time ||
        window.end_time > series.samples.back().time) {
        diagnostics.push_back({"window.out_of_range", "/statisticalWindow", sig_id, 0,
                               "Statistical window [" + std::to_string(window.start_time) + ", " +
                                   std::to_string(window.end_time) + "] falls outside signal '" +
                                   sig_id + "' domain [" +
                                   std::to_string(series.samples.front().time) + ", " +
                                   std::to_string(series.samples.back().time) + "]"});
        return false;
    }

    const bool is_analog = (series.descriptor.kind == "analog");
    if (!is_analog && series.descriptor.kind != "discrete" && series.descriptor.kind != "register") {
        diagnostics.push_back({"kind.invalid", "", sig_id, 0,
                               "Unsupported signal kind '" + series.descriptor.kind + "'"});
        return false;
    }

    const auto& samples = series.samples;
    const std::size_t n = samples.size();
    std::vector<WaveformSample> sliced;
    sliced.reserve(n + 2);

    // Find first sample with time >= window.start_time.
    auto it_start = std::lower_bound(samples.begin(), samples.end(), window.start_time,
                                     [](const WaveformSample& s, double t) { return s.time < t; });
    std::size_t k = static_cast<std::size_t>(it_start - samples.begin());

    if (k < n && samples[k].time == window.start_time) {
        // At a (Left, Right) jump pair at t_start, begin at Right (t_start+).
        if (samples[k].side == SampleSide::Left) {
            ++k;
        }
    } else {
        // Interpolate/hold at t_start from the enclosing segment (samples[k-1], samples[k]).
        const double y_start = interpolate_segment(samples[k - 1], samples[k], window.start_time, is_analog);
        sliced.push_back(WaveformSample{window.start_time, SampleSide::Continuous, y_start});
    }

    // Interior points strictly before t_end (and any points at t_start itself).
    while (k < n && samples[k].time < window.end_time) {
        sliced.push_back(samples[k]);
        ++k;
    }

    // End boundary at t_end.
    if (k < n && samples[k].time == window.end_time) {
        // If t_end hits a (Left, Right) jump pair, stop at Left (t_end-).
        sliced.push_back(samples[k]);
    } else {
        const double y_end = interpolate_segment(samples[k - 1], samples[k], window.end_time, is_analog);
        sliced.push_back(WaveformSample{window.end_time, SampleSide::Continuous, y_end});
    }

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

    const double span = window.end_time - window.start_time;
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

nlohmann::json to_json(const StatisticalWindow& window) {
    return {
        {"startTime", window.start_time},
        {"endTime", window.end_time},
        {"integrationMethod", window.integration_method},
    };
}

nlohmann::json to_json(const SignalMetrics& metrics) {
    return {
        {"sampleCount", metrics.sample_count},
        {"mean", metrics.mean},
        {"rms", metrics.rms},
        {"min", metrics.min},
        {"max", metrics.max},
    };
}

} // namespace ddea::app
