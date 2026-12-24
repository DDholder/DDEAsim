#pragma once

#include <cmath>
#include <stdexcept>

namespace g1 {

struct ReferenceState {
    double current, voltage;
};

// Exact forced-synchronous Buck segment. Split at every gate or load change.
class ReferenceStep {
public:
    ReferenceStep(double seconds, double resistance, bool high) {
        constexpr double L = 100e-6, C = 220e-6;
        if (!std::isfinite(seconds) || seconds <= 0 || !std::isfinite(resistance) || resistance <= 0)
            throw std::invalid_argument("Buck segment requires positive finite duration and load");

        conductance_ = 1 / resistance;
        const double alpha = conductance_ / (2 * C);
        const double omega2 = 1 / (L * C) - alpha * alpha;
        if (omega2 <= 0) throw std::invalid_argument("Buck reference requires an underdamped load");
        const double omega = std::sqrt(omega2);
        const double phase = omega * seconds;
        if (!std::isfinite(phase)) throw std::overflow_error("Buck reference phase overflow");

        // x' = A(x - equilibrium). Write exp(At) - I = delta*I + k*A
        // without subtracting two nearly equal numbers for short tick intervals.
        const double decay = std::exp(-alpha * seconds);
        const double k = decay * std::sin(phase) / omega;
        const double half_sine = std::sin(phase / 2);
        delta_ = std::expm1(-alpha * seconds) + alpha * k - 2 * decay * half_sine * half_sine;
        k_over_l_ = k / L;
        k_over_c_ = k / C;
        drive_ = high ? 24.0 : 0.0;
        equilibrium_current_ = drive_ * conductance_;
    }

    ReferenceState advance(ReferenceState start) const {
        const auto [i, v] = start;
        if (!std::isfinite(i) || !std::isfinite(v))
            throw std::invalid_argument("non-finite Buck reference state");

        // L di/dt = drive - v, C dv/dt = i - v/R. Reverse current is allowed.
        const double di = delta_ * (i - equilibrium_current_) + k_over_l_ * (drive_ - v);
        const double dv = delta_ * (v - drive_) + k_over_c_ * (i - conductance_ * v);
        const ReferenceState end{i + di, v + dv};
        if (!std::isfinite(end.current) || !std::isfinite(end.voltage))
            throw std::overflow_error("Buck reference state overflow");
        return end;
    }

private:
    double conductance_, drive_, equilibrium_current_;
    double delta_, k_over_l_, k_over_c_;
};

} // namespace g1
