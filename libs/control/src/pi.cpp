#include "ddea/control/pi.hpp"

#include <algorithm>
#include <cmath>
#include <stdexcept>

namespace ddea::control {

DiscretePi::DiscretePi(PiConfig config, double initial_integral)
    : config_(config), integral_(initial_integral) {
    if (!std::isfinite(config.kp) || !std::isfinite(config.ki) || !std::isfinite(config.bias) ||
        !std::isfinite(config.lower) || !std::isfinite(config.upper) || config.lower >= config.upper ||
        !std::isfinite(initial_integral)) {
        throw std::invalid_argument("PI requires finite parameters and lower < upper");
    }
}

PiResult DiscretePi::step(double reference, double measurement, double dt) {
    if (!std::isfinite(reference) || !std::isfinite(measurement) || !std::isfinite(dt) || dt < 0) {
        throw std::invalid_argument("PI requires finite inputs and nonnegative dt");
    }

    const double error = reference - measurement;
    const double delta = config_.ki * dt * error;
    const double base = config_.bias + config_.kp * error;
    const double trial = base + integral_ + delta;
    if (!std::isfinite(trial)) {
        throw std::overflow_error("Non-finite PI trial output");
    }

    const bool frozen = (trial > config_.upper && delta > 0) || (trial < config_.lower && delta < 0);
    const double next = frozen ? integral_ : integral_ + delta;
    const double unclamped = base + next;
    if (!std::isfinite(unclamped)) {
        throw std::overflow_error("Non-finite PI output");
    }
    integral_ = next;
    return {error, next, unclamped, std::clamp(unclamped, config_.lower, config_.upper), frozen};
}

} // namespace ddea::control
