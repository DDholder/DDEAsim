#include <ddea/control/adc.hpp>

#include <algorithm>
#include <cmath>
#include <limits>
#include <stdexcept>

namespace ddea::control {

Adc::Adc(AdcConfig config) : config_(config) {
    if (config.side != AdcSide::left && config.side != AdcSide::right)
        throw std::invalid_argument("invalid ADC sampling side");
    if (config.ideal) {
        config_.window = config_.conversion = 0;
        return;
    }
    if (config.bits == 0 || config.bits > 32 || !(config.lower < config.upper) ||
        !std::isfinite(config.upper - config.lower))
        throw std::invalid_argument("invalid ADC range or resolution");
    if (config.rounding != AdcRounding::nearest && config.rounding != AdcRounding::floor)
        throw std::invalid_argument("invalid ADC rounding mode");
    if (config.window > std::numeric_limits<Tick>::max() - config.conversion)
        throw std::overflow_error("ADC latency overflow");
}

Adc::Reading Adc::convert(double sample) const {
    if (config_.ideal) return {sample, 0, false};

    const double clipped = std::clamp(sample, config_.lower, config_.upper);
    const double max_code = static_cast<double>((std::uint64_t{1} << config_.bits) - 1);
    const double scaled = (clipped - config_.lower) / (config_.upper - config_.lower) * max_code;
    const double rounded = config_.rounding == AdcRounding::nearest ? std::round(scaled) : std::floor(scaled);
    return {std::lerp(config_.lower, config_.upper, rounded / max_code),
            static_cast<std::uint32_t>(rounded), clipped != sample};
}

AdcFrame Adc::step(Tick tick, bool trigger, double left, double right) {
    if (tick == 0 ? last_tick_.has_value() : last_tick_ != tick - 1)
        throw std::invalid_argument("ADC requires consecutive ticks from zero");

    // Stage both events locally so a rejected tick never consumes an earlier conversion.
    auto pending = pending_;
    auto result = result_;
    AdcFrame frame{};
    frame.tick = tick;
    const auto advance = [&] {
        if (!pending) return;
        if (tick == pending->ready - config_.conversion) {
            frame.sample = config_.side == AdcSide::left ? left : right;
            if (!std::isfinite(frame.sample)) throw std::invalid_argument("non-finite ADC sample");
            pending->sample = frame.sample;
            frame.latched = true;
        }
        if (tick == pending->ready) {
            result = convert(pending->sample);
            pending.reset();
            frame.ready = true;
            frame.microstep = config_.ideal ? 1 : 0;
        }
    };

    advance();
    if (trigger && pending) {
        frame.dropped = true;
    } else if (trigger) {
        const Tick latency = config_.window + config_.conversion;
        if (tick > std::numeric_limits<Tick>::max() - latency)
            throw std::overflow_error("ADC completion tick overflow");
        pending = Conversion{tick + latency, 0};
        frame.accepted = true;
        advance(); // A zero window latches immediately; zero total latency also publishes.
    }

    last_tick_ = tick;
    pending_ = pending;
    result_ = result;
    frame.busy = pending.has_value();
    frame.value = result.value;
    frame.code = result.code;
    frame.saturated = result.saturated;
    return frame;
}

} // namespace ddea::control
