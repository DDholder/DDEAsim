#pragma once

#include <ddea/control/clock.hpp>

#include <functional>
#include <optional>

namespace ddea::control {

// Coalescing keeps only the newest waiting request, not a FIFO.
enum class BusyPolicy { drop, coalesce };

struct IsrConfig {
    double tick_seconds;
    Tick first_dt; // Configured period, or zero for an edge trigger.
    Tick write_delay; // Busy from actual start until this offset, exclusive.
    BusyPolicy busy = BusyPolicy::drop;
};

struct IsrRequest {
    Event event;
    double sample;
    Tick deadline; // Absolute load tick; a write at this tick is already late.
};

struct IsrFrame {
    Tick tick{};
    bool started{};
    std::optional<IsrRequest> source; // May have been pending since an earlier tick.
    Tick dt{}; // Elapsed ticks between actual starts, not request arrivals.
    Tick scheduled_write{};
    bool missed_deadline{};
    // Published after the load microstep; may belong to an earlier invocation.
    std::optional<double> write;
};

struct IsrStats {
    // coalesced counts displaced requests; deadlines are checked at start.
    Tick started{}, dropped{}, coalesced{}, missed_deadlines{};
};

class Isr {
public:
    using Callback = std::function<double(double t, double dt, double sample)>;
    Isr(IsrConfig config, Callback callback);

    // Committed ticks only, starting at zero. Callback failure stops this run.
    IsrFrame step(Tick tick, std::optional<IsrRequest> request = std::nullopt);
    const IsrStats& stats() const noexcept { return stats_; }

private:
    IsrConfig config_;
    Callback callback_;
    TriggerHistory history_;
    IsrStats stats_;
    std::optional<Tick> last_tick_, last_start_;
    std::optional<IsrRequest> pending_;
    Tick write_tick_{};
    double staged_{};
    bool stopped_{};
};

} // namespace ddea::control
