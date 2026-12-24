#pragma once

#include <ddea/control/types.hpp>

#include <compare>
#include <map>
#include <optional>
#include <string>

namespace ddea::control {

class PeriodicClock {
public:
    explicit PeriodicClock(Tick period, Tick phase = 0);
    Tick period() const noexcept { return period_; }
    Tick at(std::uint64_t sequence) const;

private:
    Tick period_, phase_;
};

// Declaration order is the replay order. Lower priority numbers run first.
struct Event {
    Tick tick;
    std::uint32_t microstep;
    std::uint32_t priority;
    std::string id; // Stable instance/task/source key.
    std::uint64_t sequence;

    auto operator<=>(const Event&) const = default;
};

enum class Edge { rising, falling, both };

struct EdgeHit {
    Event event;
    Edge direction;
};

class EdgeTrigger {
public:
    EdgeTrigger(std::string id, Edge filter, bool initial_level);
    // Feed only committed levels. Ignored transitions do not consume a sequence.
    std::optional<EdgeHit> sample(Tick tick, bool level, std::uint32_t microstep = 0,
                                  std::uint32_t priority = 0);

private:
    std::string id_;
    Edge filter_;
    bool level_;
    Tick last_tick_{};
    std::uint32_t last_microstep_{};
    std::optional<std::uint64_t> last_sequence_;
};

class TriggerHistory {
public:
    // first_dt is the configured period for periodic tasks, zero for edges.
    Tick accept(const Event& event, Tick first_dt);

private:
    struct Stamp {
        Tick tick;
        std::uint32_t microstep;
        std::uint64_t sequence;
    };
    std::map<std::string, Stamp> last_;
};

} // namespace ddea::control
