#pragma once

#include <ddea/control/types.hpp>

#include <optional>

namespace ddea::control {

enum class CounterAlignment { edge, center };

struct CounterFrame {
    Tick tick, count;
    Tick active, shadow;
    bool down; // Direction leaving this count: up at zero, down at the peak.
    bool load, compare, sample;
};

class Counter {
public:
    // Full period in ticks. Edge counts 0..period-1; center counts 0..period/2..1
    // and requires an even period. Sampling is once per period at the given phase.
    Counter(Tick period, Tick initial_compare, Tick sample_tick = 0,
            CounterAlignment alignment = CounterAlignment::edge);

    // Feed consecutive ticks starting at zero. Frames show post-write shadow;
    // zero loads the previous shadow before matching or accepting this write.
    CounterFrame step(Tick tick, std::optional<Tick> write = std::nullopt);

private:
    Tick period_, sample_tick_, peak_;
    CounterAlignment alignment_;
    Tick active_, shadow_;
    std::optional<Tick> last_tick_;
};

} // namespace ddea::control
