#include <ddea/control/isr.hpp>

#include <cmath>
#include <limits>
#include <stdexcept>
#include <utility>

namespace ddea::control {

Isr::Isr(IsrConfig config, Callback callback)
    : config_(config), callback_(std::move(callback)) {
    if (!callback_ || !(config.tick_seconds > 0) || !std::isfinite(config.tick_seconds) ||
        (config.busy != BusyPolicy::drop && config.busy != BusyPolicy::coalesce))
        throw std::invalid_argument("invalid ISR configuration or callback");
}

IsrFrame Isr::step(Tick tick, std::optional<IsrRequest> request) {
    if (stopped_) throw std::logic_error("ISR failed or callback still running");
    if (last_tick_ ? tick <= *last_tick_ || tick - *last_tick_ != 1 : tick != 0)
        throw std::invalid_argument("ISR requires consecutive ticks from zero");
    if (request && (request->event.tick != tick || !std::isfinite(request->sample)))
        throw std::invalid_argument("invalid ISR sample or trigger time");

    IsrFrame frame;
    frame.tick = tick;
    if (last_start_ && tick == write_tick_) frame.write = staged_;
    frame.started = tick >= write_tick_ && (pending_ || request);
    double t = 0, dt = 0;
    if (frame.started) {
        if (config_.write_delay > std::numeric_limits<Tick>::max() - tick)
            throw std::overflow_error("ISR write tick overflow");
        frame.scheduled_write = tick + config_.write_delay;
        frame.dt = last_start_ ? tick - *last_start_ : config_.first_dt;
        t = static_cast<double>(tick) * config_.tick_seconds;
        dt = static_cast<double>(frame.dt) * config_.tick_seconds;
        if (!std::isfinite(t) || !std::isfinite(dt))
            throw std::overflow_error("ISR time overflows seconds");
    }

    // Number every arrival, including busy drops, independently of actual starts.
    if (request) history_.accept(request->event, 0);
    if (frame.started) {
        // A waiting request starts first. A simultaneous arrival takes its slot.
        frame.source = pending_ ? std::exchange(pending_, std::move(request)) : std::move(request);
        frame.missed_deadline = frame.scheduled_write >= frame.source->deadline;

        // External state cannot be rolled back. Leave the run stopped on any failure.
        stopped_ = true;
        staged_ = callback_(t, dt, frame.source->sample);
        if (!std::isfinite(staged_)) throw std::domain_error("non-finite ISR result");
        stopped_ = false;
        if (!config_.write_delay) frame.write = staged_;
        write_tick_ = frame.scheduled_write;
        last_start_ = tick;
        ++stats_.started;
        if (frame.missed_deadline) ++stats_.missed_deadlines;
    } else if (request) {
        if (config_.busy == BusyPolicy::drop) {
            ++stats_.dropped;
        } else {
            if (pending_) ++stats_.coalesced;
            pending_ = std::move(request);
        }
    }
    last_tick_ = tick;
    return frame;
}

} // namespace ddea::control
