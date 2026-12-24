#pragma once

#include "circuit.hpp"
#include <map>

namespace ddea::kernel {

// DC freezes independent sources at time. For transient startup supply one
// oriented voltage per capacitor and one oriented current per inductor by ID.
State operating_point(const CircuitPlan& plan, double time = 0);
State from_storage(const CircuitPlan& plan, const std::map<std::string, double>& values,
                   double time = 0);

// Process-local, numerical state only. Does not capture coefficients, solver
// caches, external callback state, event queues or firmware.
class Snapshot {
public:
    Snapshot(const CircuitPlan& plan, State state);
    State restore(const CircuitPlan& plan) const;

private:
    std::shared_ptr<const CircuitPlan::Identity> identity_;
    State state_;
};

} // namespace ddea::kernel
