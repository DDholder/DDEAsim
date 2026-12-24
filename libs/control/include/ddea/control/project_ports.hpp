#pragma once

#include <ddea/control/cblock.hpp>
#include <ddea/platform/project.hpp>

#include <set>
#include <string>

namespace ddea::control {

struct ProjectPorts {
    CBlockPorts ports;
    std::string clock_id;
    double period_seconds{};
};

// Single periodic task. Signal order within each direction is the ABI order.
// Trigger ports are events, not data fields. P1 represents booleans as uint8_t;
// only IDs explicitly selected by the binding use the 0/1 restriction.
ProjectPorts project_ports(const platform::Project& project,
                           std::set<std::string> boolean_ports = {});

} // namespace ddea::control
