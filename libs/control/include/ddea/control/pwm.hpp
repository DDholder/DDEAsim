#pragma once

#include <ddea/control/counter.hpp>

#include <optional>

namespace ddea::control {

enum class PwmLoad { zero, peak, zero_and_peak }; // Peak requires center alignment.

struct PwmConfig {
    Tick period, initial_compare, dead_time;
    CounterAlignment alignment = CounterAlignment::edge;
    PwmLoad load_point = PwmLoad::zero;
    bool latch_fault = false; // Otherwise automatically re-arm when fault goes low.
};

struct PwmFrame {
    Tick tick, count, active, shadow;
    Tick period, shadow_period, version;
    bool down, load, compare;
    bool high, low, blocked;
};

class Pwm {
public:
    explicit Pwm(PwmConfig config);

    // Consecutive accepted ticks from zero. Period and compare follow Counter's
    // ranges and load together, before this tick's writes. A changed period
    // increments version at load. A fault beats clear and any turn-on; startup
    // and re-arm both wait a full dead_time before conduction.
    PwmFrame step(Tick tick, std::optional<Tick> write = std::nullopt, bool fault = false,
                  std::optional<Tick> period_write = std::nullopt, bool clear_fault = false);

private:
    struct Registers { Tick period, compare; };
    enum class Gate { off, high, low };
    struct TurnOn { Gate gate; Tick start, version; };

    void validate(Registers values) const;
    void drive(Tick tick, Gate target);

    PwmConfig config_;
    Registers active_, shadow_;
    std::optional<Tick> last_tick_;
    Tick phase_{}, version_{};
    bool blocked_{};
    Gate gate_ = Gate::off;
    std::optional<TurnOn> pending_;
};

} // namespace ddea::control
