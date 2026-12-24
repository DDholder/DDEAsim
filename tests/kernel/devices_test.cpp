#include "check.hpp"
#include <ddea/kernel/devices.hpp>
#include <ddea/kernel/initial.hpp>

#include <cmath>
#include <limits>

using namespace ddea::kernel;

namespace {

void near(double actual, double expected) {
    CHECK(std::abs(actual - expected) < 1e-12);
}

template<class F>
void invalid(F run, const std::string& id) {
    try {
        run();
    } catch (const std::invalid_argument& error) {
        CHECK(std::string(error.what()).find(id) != std::string::npos);
        return;
    }
    CHECK(false);
}

void conducting(const Device& d, Mode mode, double current, double voltage, double margin) {
    // Reversing the excitation probes the mode even past its release bound.
    const Network network{{{Kind::Current, "I", "0", "x", current}}, {d}, {}};
    const auto plan = assemble(network, {mode});
    const auto state = from_storage(plan, {});
    const auto obs = observe(plan, state, d, mode);
    near(state.x[plan.node("x")], voltage);
    near(obs.current, current);
    near(obs.margin, margin);
}

void off(const Device& d, double voltage, double margin) {
    const Network network{{{Kind::Voltage, "V", "x", "0", voltage}}, {d}, {}};
    const auto plan = assemble(network, {Mode::Off});
    const auto state = operating_point(plan);
    const auto obs = observe(plan, state, d, Mode::Off);
    near(obs.current, voltage * d.off_conductance);
    near(state.x[plan.branch("V")], -obs.current);
    near(obs.margin, margin);
}

void directions() {
    const Device sw{DeviceKind::Switch, "S", "x", "0"};
    const Device q{DeviceKind::Mosfet, "Q", "x", "0", 0.02, 1e-7, 0.7, "g", 0.05};
    const Device diode{DeviceKind::Diode, "D", "x", "0", 0.1, 1e-8, 0.6};
    conducting(sw, Mode::Channel, -2, 0, 0);
    conducting(q, Mode::Channel, -2, -0.04, 0);
    conducting(q, Mode::Channel, 2, 0.04, 0);
    conducting(q, Mode::Diode, -2, -0.8, -2);
    conducting(q, Mode::Diode, 1, -0.65, 1);
    conducting(diode, Mode::Diode, 2, 0.8, -2);
    conducting(diode, Mode::Diode, -1, 0.5, 1);
    conducting({DeviceKind::Diode, "D", "x", "0"}, Mode::Diode, 1, 0, -1);
    conducting({DeviceKind::Mosfet, "Q", "x", "0", 0, 0, 0.7}, Mode::Diode, -1, -0.7, -1);
    conducting({DeviceKind::Diode, "D", "x", "0", 1e-9, 0, 0.7}, Mode::Diode, 1e-8, 0.7, -1e-8);
    off(sw, 12, 0);
    off(q, 12, -12.7);
    off(q, -1, 0.3);
    off(diode, 1, 0.4);
    off(diode, -1, -1.6);
}

void storage_and_private_names() {
    const Network network{{{Kind::Voltage, "D:Vf", "D:Vf", "0", 5},
                           {Kind::C, "C", "D:Vf", "cap", 1e-6},
                           {Kind::L, "L", "cap", "x", 1e-4}},
                          {{DeviceKind::Diode, "D", "x", "0", 0.1, 0, 0.6}},
                          {{"C", -2}, {"L", 2}}};
    const auto plan = assemble(network, {Mode::Diode});
    const auto state = from_storage(plan, network.initial);
    near(state.x[plan.node("cap")], 7);
    near(state.x[plan.node("x")], 0.8);
    CHECK(storage_at(plan, state) == network.initial);
    invalid([&] { storage_at(plan, {}); }, "state");
}

void errors() {
    Network net{{}, {{DeviceKind::Switch, "S", "a", "0"}}, {}};
    invalid([&] { assemble(net, {}); }, "count");
    invalid([&] { assemble(net, {Mode::Diode}); }, "S");
    auto& d = net.devices[0];
    d.kind = DeviceKind::Diode;
    invalid([&] { assemble(net, {Mode::Channel}); }, "S");
    d.on_resistance = -1;
    invalid([&] { assemble(net, {Mode::Off}); }, "S");
    d.on_resistance = 0;
    d.off_conductance = std::numeric_limits<double>::infinity();
    invalid([&] { assemble(net, {Mode::Diode}); }, "S");
    d.off_conductance = 0;
    net.linear.push_back({Kind::R, "S", "a", "0", 1});
    invalid([&] { assemble(net, {Mode::Off}); }, "S");
}

} // namespace

int main() {
    directions();
    storage_and_private_names();
    errors();
}
