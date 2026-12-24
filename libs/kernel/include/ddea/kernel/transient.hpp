#pragma once

#include "switching.hpp"
#include <memory>

namespace ddea::kernel {

// Incremental N2 simulation. Initially all drives are low. Samples are stable
// right limits, including at t=0 and immediately after a resistance change.
class Transient {
public:
    explicit Transient(Network, SwitchOptions options = {});
    ~Transient();
    Sample sample() const;
    void set_resistance(const std::string& id, double ohms);

    // Apply the complete drive vector now (omitted = low), then integrate to
    // the absolute appointment. Equal time permits a gate-only transition.
    // max_steps limits each call; failed calls leave the committed state intact.
    void advance(double absolute_end_seconds, const Gates& gates);

    // Cumulative: initial frame plus accepted steps, actual drive changes,
    // natural roots and retries. Solver work includes unsuccessful attempts.
    const RunStats& stats() const;

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

} // namespace ddea::kernel
