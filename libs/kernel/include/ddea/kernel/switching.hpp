#pragma once

#include "devices.hpp"
#include "events.hpp"
#include <cstdint>

namespace ddea::kernel {

// Fixed gate table, not an additional hardware clock. Repeated delivery of the
// same (tick,id) is idempotent. Smaller priorities precede larger priorities.
struct GateEdge {
    std::uint64_t tick;
    std::string id, drive;
    bool high;
    unsigned priority{};
    bool operator==(const GateEdge&) const = default;
};

struct SwitchOptions {
    double tick_seconds = 1e-9;
    double max_step = 1e-5;
    StepOptions step;
    RootOptions roots;
    ModeOptions modes;
    std::size_t cache_capacity = 4;
    std::size_t max_steps = 100000;
};

// Use stable IDs instead of leaking mode-dependent MNA row numbers.
struct Sample {
    Storage storage;
    std::map<std::string, double> voltages;
    std::map<std::string, Observation> devices;
    Modes modes;
};

struct Frame {
    std::uint64_t sequence;
    double time;
    std::optional<Sample> left; // only for transitions after initialization
    Sample right;
    std::vector<GateEdge> edges;
    std::vector<std::string> roots;
    std::vector<Modes> microsteps;
    std::size_t retries{};
};

struct RunStats {
    std::size_t frames{}, edges{}, roots{}, retries{};
    SolverStats solver;
};

// Emit only stable frames, including initialization at tick zero. A sink is
// never called during trial, root search or failed same-time resolution.
RunStats run_switching(const Network&, std::vector<GateEdge>, std::uint64_t stop_tick,
                       const std::function<void(const Frame&)>& sink,
                       SwitchOptions options = {});

} // namespace ddea::kernel
