#include <ddea/control/channel.hpp>

#include <cmath>
#include <limits>
#include <stdexcept>
#include <utility>

namespace ddea::control {

ControlChannel::ControlChannel(ChannelConfig config, Isr::Callback duty)
    : config_(std::move(config)), adc_(config_.adc),
      isr_({config_.tick_seconds, config_.period, config_.adc.ideal ? 0 : config_.write_delay,
            config_.busy}, std::move(duty)),
      pwm_({config_.period, config_.initial_compare, config_.dead_time,
            CounterAlignment::edge, PwmLoad::zero, config_.latch_fault}) {
    if (config_.trigger_id.empty()) throw std::invalid_argument("missing channel trigger ID");
    if (config_.period > (Tick{1} << 53))
        throw std::invalid_argument("period exceeds exact double integer range");
}

std::optional<ChannelFrame> ControlChannel::step(Tick tick, ChannelInput input, TimeDecision decision) {
    if (stopped_) throw std::logic_error("control channel stopped");
    if (decision == TimeDecision::rejected) return std::nullopt;
    if (decision != TimeDecision::accepted) throw std::invalid_argument("invalid time decision");

    const Tick period = config_.period;
    const auto adc = adc_.step(tick, tick % period == 0, input.left, input.right);
    // Once a peripheral has committed, a failure is terminal. In particular a
    // callback may have external side effects and cannot safely be replayed.
    stopped_ = true;
    std::optional<IsrRequest> request;
    if (adc.ready) {
        const auto& cfg = config_.adc;
        const Tick sampled_at = cfg.ideal ? tick : tick - cfg.conversion - cfg.window;
        if (sampled_at > std::numeric_limits<Tick>::max() - period)
            throw std::overflow_error("next load tick overflows");
        request = IsrRequest{{tick, adc.microstep, 0, config_.trigger_id, sequence_++},
                             adc.value, sampled_at + period};
    }
    auto isr = isr_.step(tick, std::move(request));
    std::optional<Tick> compare;
    if (isr.write) {
        const double command = *isr.write;
        const double count = std::round(command * static_cast<double>(period));
        if (!(command >= 0 && count < static_cast<double>(period)))
            throw std::out_of_range("duty outside representable PWM range");
        compare = static_cast<Tick>(count);
    }
    // PWM loads the old shadow before applying a write from this tick.
    const auto pwm = pwm_.step(tick, compare, input.fault, std::nullopt, input.clear_fault);
    stopped_ = false;
    return ChannelFrame{adc, std::move(isr), pwm};
}

} // namespace ddea::control
