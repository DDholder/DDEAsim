#include <ddea/control/counter.hpp>

#include <stdexcept>

namespace ddea::control {

Counter::Counter(Tick period, Tick initial_compare, Tick sample_tick, CounterAlignment alignment)
    : period_(period), sample_tick_(sample_tick), alignment_(alignment),
      active_(initial_compare), shadow_(initial_compare) {
    if (period == 0 || (alignment == CounterAlignment::center && period % 2 != 0))
        throw std::invalid_argument("invalid counter period for alignment");
    peak_ = alignment == CounterAlignment::center ? period / 2 : period - 1;
    if (sample_tick >= period || initial_compare > peak_)
        throw std::invalid_argument("counter sample phase or compare out of range");
}

CounterFrame Counter::step(Tick tick, std::optional<Tick> write) {
    if (tick == 0 ? last_tick_.has_value() : last_tick_ != tick - 1)
        throw std::invalid_argument("counter requires consecutive ticks from zero");
    if (write && *write > peak_)
        throw std::invalid_argument("counter compare out of range");

    const Tick phase = tick % period_;
    const bool down = alignment_ == CounterAlignment::center && phase >= peak_;
    const Tick count = down ? period_ - phase : phase;
    const bool load = phase == 0;
    if (load) active_ = shadow_;
    if (write) shadow_ = *write;
    last_tick_ = tick;
    return {tick, count, active_, shadow_, down, load, count == active_, phase == sample_tick_};
}

} // namespace ddea::control
