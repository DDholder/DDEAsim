#include <ddea/control/clock.hpp>

#include <limits>
#include <stdexcept>
#include <utility>

namespace ddea::control {

PeriodicClock::PeriodicClock(Tick period, Tick phase) : period_(period), phase_(phase) {
    if (!period_) throw std::invalid_argument("clock period must be positive");
}

Tick PeriodicClock::at(std::uint64_t sequence) const {
    if (sequence > (std::numeric_limits<Tick>::max() - phase_) / period_)
        throw std::overflow_error("periodic tick overflow");
    return phase_ + sequence * period_;
}

EdgeTrigger::EdgeTrigger(std::string id, Edge filter, bool initial_level)
    : id_(std::move(id)), filter_(filter), level_(initial_level) {
    if (id_.empty()) throw std::invalid_argument("empty edge trigger id");
}

std::optional<EdgeHit> EdgeTrigger::sample(Tick tick, bool level, std::uint32_t microstep,
                                           std::uint32_t priority) {
    // Even filtered transitions affect the next observed edge. Reject stale
    // levels before they can re-arm the detector or consume a sequence.
    if (tick < last_tick_ || (tick == last_tick_ && microstep < last_microstep_))
        throw std::invalid_argument(id_ + ": edge sample time moved backwards");
    std::optional<EdgeHit> hit;
    const Edge direction = level ? Edge::rising : Edge::falling;
    if (level != level_ && (filter_ == Edge::both || filter_ == direction)) {
        if (last_sequence_ == std::numeric_limits<std::uint64_t>::max())
            throw std::overflow_error(id_ + ": edge sequence overflow");
        const auto sequence = last_sequence_ ? *last_sequence_ + 1 : 0;
        hit = EdgeHit{{tick, microstep, priority, id_, sequence}, direction};
        last_sequence_ = sequence;
    }
    last_tick_ = tick;
    last_microstep_ = microstep;
    level_ = level;
    return hit;
}

Tick TriggerHistory::accept(const Event& event, Tick first_dt) {
    if (event.id.empty()) throw std::invalid_argument("empty trigger id");
    const auto error = [&](const std::string& reason) {
        return std::invalid_argument(event.id + ": sequence " + std::to_string(event.sequence)
                                     + " at tick " + std::to_string(event.tick) + ": " + reason);
    };
    const Stamp current{event.tick, event.microstep, event.sequence};
    const auto it = last_.find(event.id);
    if (it == last_.end()) {
        if (event.sequence != 0) throw error("missing sequence 0");
        last_.emplace(event.id, current);
        return first_dt;
    }
    auto& previous = it->second;
    if (event.sequence <= previous.sequence) throw error("duplicate trigger");
    if (event.sequence != previous.sequence + 1)
        throw error("missing sequence " + std::to_string(previous.sequence + 1));
    if (event.tick < previous.tick ||
        (event.tick == previous.tick && event.microstep < previous.microstep))
        throw error("trigger time moved backwards");
    const Tick dt = event.tick - previous.tick;
    previous = current;
    return dt;
}

} // namespace ddea::control
