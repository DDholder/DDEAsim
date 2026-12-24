#include <ddea/control/pwm.hpp>

#include <stdexcept>

namespace ddea::control {

Pwm::Pwm(PwmConfig config)
    : config_(config), active_{config.period, config.initial_compare}, shadow_(active_) {
    if (config.alignment != CounterAlignment::edge && config.alignment != CounterAlignment::center)
        throw std::invalid_argument("invalid PWM alignment");
    if (config.load_point != PwmLoad::zero && config.load_point != PwmLoad::peak &&
        config.load_point != PwmLoad::zero_and_peak)
        throw std::invalid_argument("invalid PWM load point");
    if (config.alignment == CounterAlignment::edge && config.load_point != PwmLoad::zero)
        throw std::invalid_argument("peak load requires center alignment");
    validate(active_);
}

void Pwm::validate(Registers values) const {
    const bool center = config_.alignment == CounterAlignment::center;
    if (values.period == 0 || (center && values.period % 2 != 0))
        throw std::invalid_argument("invalid PWM period for alignment");
    if (values.compare > (center ? values.period / 2 : values.period - 1))
        throw std::invalid_argument("PWM compare out of range");
}

void Pwm::drive(Tick tick, Gate target) {
    if (blocked_) {
        gate_ = Gate::off;
        pending_.reset();
        return;
    }
    if (gate_ == target) return;

    // Turn off immediately. Only the still-requested edge of the current timer
    // version may turn on, even if an old edge would mature on this very tick.
    gate_ = Gate::off;
    if (!pending_ || pending_->gate != target || pending_->version != version_)
        pending_ = TurnOn{target, tick, version_};
    if (tick - pending_->start >= config_.dead_time) {
        gate_ = target;
        pending_.reset();
    }
}

PwmFrame Pwm::step(Tick tick, std::optional<Tick> write, bool fault,
                   std::optional<Tick> period_write, bool clear_fault) {
    if (tick == 0 ? last_tick_.has_value() : last_tick_ != tick - 1)
        throw std::invalid_argument("PWM requires consecutive ticks from zero");
    const Registers next{period_write.value_or(shadow_.period), write.value_or(shadow_.compare)};
    validate(next); // Reject an incompatible pair without consuming a tick.

    blocked_ = fault || (blocked_ && config_.latch_fault && !clear_fault);
    const bool center = config_.alignment == CounterAlignment::center;
    const bool peak = center && phase_ == active_.period / 2;
    const bool load = (phase_ == 0 && config_.load_point != PwmLoad::peak) ||
                      (peak && config_.load_point != PwmLoad::zero);
    if (load) {
        if (active_.period != shadow_.period) {
            ++version_;
            // A peak reload starts the new down-ramp at its own peak.
            if (peak) phase_ = shadow_.period / 2;
        }
        active_ = shadow_;
    }

    const bool down = center && phase_ >= active_.period / 2;
    const Tick count = down ? active_.period - phase_ : phase_;
    const bool compare = count == active_.compare;
    // Clear on the up-match, set on the down-match. A zero compare stays low.
    const bool request_high = count < active_.compare || (compare && down);
    drive(tick, request_high ? Gate::high : Gate::low);

    shadow_ = next;
    last_tick_ = tick;
    if (++phase_ == active_.period) phase_ = 0;
    return {tick, count, active_.compare, shadow_.compare, active_.period, shadow_.period,
            version_, down, load, compare, gate_ == Gate::high, gate_ == Gate::low, blocked_};
}

} // namespace ddea::control
