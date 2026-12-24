#pragma once

#include <algorithm>
#include <cmath>
#include <stdexcept>
#include <utility>
#include <vector>

namespace g1 {

struct Metrics {
    double minimum, maximum, mean, rms;
};

class Meter {
public:
    void add(double seconds, double voltage) {
        if (!std::isfinite(seconds) || !std::isfinite(voltage) || (seen_ && seconds < last_))
            throw std::invalid_argument("invalid or out-of-order voltage sample");
        if (!seen_) {
            first_ = seconds;
            minimum_ = maximum_ = voltage;
            seen_ = true;
        } else {
            // Integrate the linear segment and its square exactly. At a jump,
            // both limits affect extrema but the zero-width segment adds no area.
            const long double dt = static_cast<long double>(seconds) - last_;
            const long double a = previous_, b = voltage;
            area_ += dt * (a + b) / 2;
            energy_ += dt * (a * a + a * b + b * b) / 3;
            minimum_ = std::min(minimum_, voltage);
            maximum_ = std::max(maximum_, voltage);
        }
        last_ = seconds;
        previous_ = voltage;
    }

    Metrics result() const {
        const long double duration = static_cast<long double>(last_) - first_;
        if (duration <= 0) throw std::invalid_argument("voltage trace needs positive duration");
        return {minimum_, maximum_, static_cast<double>(area_ / duration),
                static_cast<double>(std::sqrt(energy_ / duration))};
    }

private:
    bool seen_{};
    double first_{}, last_{}, previous_{}, minimum_{}, maximum_{};
    long double area_{}, energy_{};
};

// Independent replay: reverse traversal and Simpson quadrature of v and v².
inline Metrics recompute(const std::vector<std::pair<double, double>>& samples) {
    if (samples.empty() || samples.back().first <= samples.front().first)
        throw std::invalid_argument("voltage trace needs positive duration");
    double low = samples.back().second, high = low;
    long double area = 0, energy = 0, duration = 0;
    for (auto it = samples.rbegin(); it != samples.rend(); ++it) {
        const auto [t, v] = *it;
        if (!std::isfinite(t) || !std::isfinite(v))
            throw std::invalid_argument("non-finite voltage trace");
        low = std::min(low, v);
        high = std::max(high, v);
        if (it == samples.rbegin()) continue;
        const long double dt = static_cast<long double>((it - 1)->first) - t;
        if (dt < 0) throw std::invalid_argument("out-of-order voltage trace");
        const long double a = v, b = (it - 1)->second, mid = (a + b) / 2;
        area += dt * (a + 4 * mid + b) / 6;
        energy += dt * (a * a + 4 * mid * mid + b * b) / 6;
        duration += dt;
    }
    return {low, high, static_cast<double>(area / duration),
            static_cast<double>(std::sqrt(energy / duration))};
}

} // namespace g1
