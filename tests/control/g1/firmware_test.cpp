#include "firmware.hpp"
#include "../check.hpp"

#include <cmath>
#include <utility>

using g1::Firmware;

static void abi_checks() {
    const auto actual = Firmware::descriptor();
    CHECK(actual.inputs.size == sizeof(G1Inputs));
    CHECK(actual.outputs.size == sizeof(G1Outputs));
    CHECK(actual.outputs.alignment == alignof(G1Outputs));
    CHECK(actual.outputs.fields.at(1).offset == offsetof(G1Outputs, integral));
    CHECK(actual.outputs.fields.at(2).offset == offsetof(G1Outputs, frozen));
    CHECK(actual.outputs.fields.at(2).size == sizeof(G1Outputs::frozen));

    auto mismatch = [](auto change) {
        auto ports = Firmware::ports();
        change(ports);
        try { Firmware invalid(ports); }
        catch (const std::invalid_argument&) { return; }
        CHECK(false);
    };
    mismatch([](auto& p) { std::swap(p.outputs[0], p.outputs[1]); });
    mismatch([](auto& p) { p.outputs[2].type = ddea::control::FieldType::boolean; });
    mismatch([](auto& p) { p.inputs[0].width = 2; });
}

static void vectors() {
    // Hand-calculated vectors. Long intervals exercise the difference between
    // rejecting an integral increment and merely clipping the command.
    const struct { double dt, voltage, duty, integral; bool frozen; } cases[] = {
        {1e-5, 12, 0.5, 0, false},
        {1e-5, 10, 0.5202, 0.0002, false},
        {2e-5, 13, 0.49, 0, false},
        {0, -100, 0.95, 0, false},
        {0.003, 2, 0.90, 0.30, false},
        {0.001, 2, 0.90, 0.30, true},
        {1e-5, -100, 0.95, 0.30, true},
        {0.001, 17, 0.70, 0.25, false},
        {0.0055, 22, 0.10, -0.30, false},
        {0.001, 22, 0.10, -0.30, true},
        {1e-5, 100, 0.05, -0.30, true},
        {0.001, 7, 0.30, -0.25, false},
    };
    Firmware firmware;
    double t = 0;
    for (const auto& v : cases) {
        t += v.dt;
        CHECK(std::abs(firmware.step(t, v.dt, v.voltage) - v.duty) < 1e-14);
        const auto y = firmware.outputs();
        CHECK(std::abs(y.at("integral")[0] - v.integral) < 1e-14);
        CHECK(y.at("frozen")[0] == (v.frozen ? 1.0 : 0.0));
    }
}

static void isolation() {
    Firmware a, b;
    const auto initial = a.outputs();
    CHECK(initial.at("duty")[0] == 0.5 && initial.at("integral")[0] == 0);
    const double first = a.step(0, 1e-5, 10);
    CHECK(std::abs(b.step(0, 1e-5, 15) - 0.4697) < 1e-14);
    CHECK(a.step(1e-5, 1e-5, 10) > first);
    a.reset();
    CHECK(a.outputs() == initial);
    CHECK(std::abs(b.step(1e-5, 1e-5, 12) - 0.4997) < 1e-14);
    CHECK(a.step(0, 1e-5, 10) == first);
}

int main() {
    abi_checks();
    vectors();
    isolation();
}
