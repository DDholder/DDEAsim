#include "check.hpp"
#include <ddea/kernel/devices.hpp>

#include <cmath>
#include <limits>

using namespace ddea::kernel;

namespace {

void near(double actual, double expected) {
    CHECK(std::abs(actual - expected) < 1e-11);
}

void rejects(auto operation, std::initializer_list<const char*> fragments) {
    try {
        operation();
    } catch (const std::exception& e) {
        for (const auto* text : fragments) CHECK(std::string(e.what()).find(text) != std::string::npos);
        return;
    }
    CHECK(false);
}

Network buck() {
    return {{{Kind::Voltage, "Vin", "in", "0", 24},
             {Kind::Voltage, "Vout", "out", "0", 12},
             {Kind::L, "L", "sw", "out", 100e-6}},
            {{DeviceKind::Mosfet, "QH", "in", "sw", 0, 0, 0, "high"},
             {DeviceKind::Mosfet, "QL", "sw", "0", 0, 0, 0, "low"}},
            {{"L", 0}}};
}

void ideal_commutation() {
    const auto net = buck();
    const Modes off{Mode::Off, Mode::Off};
    const Modes freewheel{Mode::Off, Mode::Diode};
    const Storage peak{{"L", 0.48}};
    const auto left = resolve(net, peak, 4e-6, {{"high", true}});
    near(left.state.x[left.plan.node("sw")], 24);
    const auto right = resolve(net, storage_at(left.plan, left.state), left.state.time, {}, left.modes);
    CHECK(right.state.time == left.state.time);
    CHECK(right.trace.front() == off && right.trace.back() == freewheel);
    CHECK(right.modes == freewheel);
    near(right.state.x[right.plan.node("sw")], 0);
    near(right.state.x[right.plan.branch("QL")], -0.48);
    near(storage_at(right.plan, right.state).at("L"), 0.48);

    // Root toggled by the caller: at zero the ideal open cutset has a
    // consistent derivative and must not be forced back into conduction.
    const auto zero = resolve(net, net.initial, 8e-6, {}, off);
    CHECK(zero.trace.size() == 1 && zero.modes == off);
    near(zero.state.x[zero.plan.node("sw")], 12);
    near(zero.state.x[zero.plan.branch("L")], 0);
    const auto reverse = resolve(net, {{"L", -0.24}}, 10e-6, {{"low", true}}, freewheel);
    CHECK(reverse.modes[1] == Mode::Channel);
    near(reverse.state.x[reverse.plan.branch("QL")], 0.24);
    const auto recovered = resolve(net, {{"L", -0.24}}, 10e-6, {}, reverse.modes);
    CHECK(recovered.modes == Modes({Mode::Diode, Mode::Off}));
    near(recovered.state.x[recovered.plan.node("sw")], 24);
}

void finite_commutation() {
    auto net = buck();
    for (auto& d : net.devices) {
        d.on_resistance = 0.02;
        d.off_conductance = 1e-7;
        d.body_resistance = 0.04;
        d.forward_voltage = 0.7;
    }
    const auto r = resolve(net, {{"L", 0.48}}, 4e-6, {});
    CHECK(r.modes == Modes({Mode::Off, Mode::Diode}));
    const double sw = (-0.7 + 0.04 * (24 * 1e-7 - 0.48)) / (1 + 0.04 * 1e-7);
    near(r.state.x[r.plan.node("sw")], sw);
    near(r.state.x[r.plan.branch("QL")], (24 - sw) * 1e-7 - 0.48);
    const auto sync = resolve(net, {{"L", 0.48}}, r.state.time, {{"low", true}}, r.modes);
    CHECK(sync.trace.size() == 1 && sync.modes[1] == Mode::Channel);
    near(sync.state.x[sync.plan.node("sw")], 0.02 * (24 * 1e-7 - 0.48) / (1 + 0.02 * 1e-7));
}

void continuity_and_seed() {
    const Network net{{{Kind::C, "C", "a", "0", 1e-6}, {Kind::R, "R", "a", "b", 2}},
                      {{DeviceKind::Switch, "S", "b", "0", 0, 0, 0, "gate"}}, {{"C", 4}}};
    const auto left = resolve(net, net.initial, 1, {});
    const auto right = resolve(net, storage_at(left.plan, left.state), 1, {{"gate", true}}, left.modes);
    near(left.state.x[left.plan.node("b")], 4);
    near(right.state.x[right.plan.node("b")], 0);
    near(right.state.x[right.plan.branch("S")], 2);
    near(storage_at(right.plan, right.state).at("C"), 4);

    Network diode{{{Kind::Current, "I", "0", "a", 0}, {Kind::R, "R", "a", "0", 1}},
                  {{DeviceKind::Diode, "D", "a", "0"}}, {}};
    CHECK(resolve(diode, {}, 0, {}, {Mode::Diode}).modes[0] == Mode::Diode);
    CHECK(resolve(diode, {}, 0, {}).modes[0] == Mode::Off);
    diode.linear[0].value = 5e-10;
    CHECK(resolve(diode, {}, 0, {}).modes[0] == Mode::Off);
    CHECK(resolve(diode, {}, 0, {}, {}, {0, 0, 2}).modes[0] == Mode::Diode);
    diode.linear[0].value = -5e-10;
    CHECK(resolve(diode, {}, 0, {}, {Mode::Diode}).modes[0] == Mode::Off);
}

void bounded_failures() {
    // Negative transconductance: off implies positive forward voltage;
    // clamping it implies negative diode current. Neither mode can hold.
    const Network cycle{{{Kind::VCCS, "G", "x", "0", -1, "x", "0"},
                         {Kind::Current, "I", "x", "0", 1}},
                        {{DeviceKind::Diode, "D1", "x", "0"}}, {}};
    rejects([&] { resolve(cycle, {}, 3, {}); },
            {"cycle", "trace", "D1=Off", "D1=Diode", "residual", "t=3"});
    rejects([&] { resolve(cycle, {}, 3, {}, {}, {0, 0, 1}); }, {"limit", "trace", "D1"});
    const auto net = buck();
    rejects([&] { resolve(net, net.initial, 0, {{"high", true}, {"low", true}}); },
            {"no consistent mode", "trace", "high", "QH", "QL", "Vin", "residual"});
    rejects([&] { resolve(net, {{"L", 1}}, 0, {}, {}, {0, 0, 1}); }, {"limit", "L", "QH", "QL"});
    rejects([&] { resolve(net, {}, 0, {}); }, {"missing", "L"});
    rejects([&] { resolve(net, net.initial, 0, {}, {Mode::Off}); }, {"count"});
    rejects([&] { resolve(net, net.initial, 0, {}, {}, {0, 0, 0}); }, {"options"});
    rejects([&] { resolve(net, net.initial, 0, {}, {}, {0, std::numeric_limits<double>::quiet_NaN(), 3}); },
            {"options"});
}

} // namespace

int main() {
    ideal_commutation();
    finite_commutation();
    continuity_and_seed();
    bounded_failures();
}
