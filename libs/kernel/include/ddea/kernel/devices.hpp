#pragma once

#include "circuit.hpp"
#include <map>

namespace ddea::kernel {

enum class DeviceKind { Switch, Mosfet, Diode };
enum class Mode { Off, Channel, Diode };

// Channel and standalone diode: p -> n. MOSFET body diode: n -> p.
// Zero on resistance or off conductance denotes an ideal branch.
struct Device {
    DeviceKind kind;
    std::string id, p, n;
    double on_resistance{}, off_conductance{}, forward_voltage{};
    std::string drive{};
    double body_resistance{};
};

using Storage = std::map<std::string, double>;
using Gates = std::map<std::string, bool>; // keyed by drive, absent = low
using Modes = std::vector<Mode>;           // same order as devices

struct Network {
    std::vector<Element> linear;
    std::vector<Device> devices;
    Storage initial;
};

struct Observation {
    double current{};   // signed p -> n, includes off leakage
    double margin{};    // off: forward voltage - Vf; diode: -forward current
};

CircuitPlan assemble(const Network&, const Modes&);
Observation observe(const CircuitPlan&, const State&, const Device&, Mode);
Storage storage_at(const CircuitPlan&, const State&);

struct ModeOptions {
    double voltage_tolerance = 1e-9;
    double current_tolerance = 1e-10;
    std::size_t max_iterations = 32;
};

struct Resolved {
    CircuitPlan plan;
    State state;
    Modes modes;
    std::vector<Modes> trace;
};

// Seed the active set with previous modes, toggled at any located roots.
// Gates have priority. Return a consistent right limit at the same time.
Resolved resolve(const Network&, const Storage&, double time, const Gates&,
                 Modes seed = {}, ModeOptions options = {});

} // namespace ddea::kernel
