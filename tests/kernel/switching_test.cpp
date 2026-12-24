#include "check.hpp"
#include <ddea/kernel/switching.hpp>

#include <cmath>
#include <iostream>

namespace {
using namespace ddea::kernel;

const Network rc{{{Kind::R, "R", "a", "0", 1000}, {Kind::C, "C", "a", "0", 1e-6},
                  {Kind::R, "load", "a", "b", 1000}},
                 {{DeviceKind::Switch, "S", "b", "0", 0, 0, 0, "gate"}}, {{"C", 1}}};

void retries_and_delivery() {
    const GateEdge edge{1000, "on", "gate", true};
    SwitchOptions options{.tick_seconds = 1e-6, .max_step = 1e-3};
    std::size_t count = 0, triggers = 0;
    const auto stats = run_switching(rc, {edge, edge}, 1000, [&](const Frame& frame) {
        CHECK(frame.sequence == ++count);
        CHECK(frame.time <= 1e-3);
        if (frame.edges.empty()) {
            CHECK(!frame.left && frame.time < 1e-3);
            return;
        }
        ++triggers;
        CHECK(frame.edges.size() == 1 && frame.time == 1e-3);
        CHECK(frame.left && frame.left->voltages.at("b") > 0.36);
        CHECK(frame.right.voltages.at("b") == 0);
        CHECK(std::abs(frame.left->storage.at("C") - frame.right.storage.at("C")) < 1e-12);
    }, options);
    CHECK(stats.frames == count && stats.retries > 0 && stats.edges == 1 && triggers == 1);

    options.step.max_retries = 0;
    count = 0;
    try {
        run_switching(rc, {edge}, 1000, [&](const Frame&) { ++count; }, options);
        CHECK(false);
    } catch (const std::runtime_error& e) {
        CHECK(std::string(e.what()).find("retry limit") != std::string::npos);
        CHECK(count == 1); // only initialization, no speculative frames
    }
}

void same_time() {
    const std::vector<GateEdge> table{{1, "a", "gate", false, 1}, {1, "z", "gate", true, 0}};
    const auto stats = run_switching(rc, table, 1, [](const Frame& f) {
        if (f.sequence == 1) return;
        CHECK(f.edges.size() == 2 && f.edges[0].id == "z" && f.edges[1].id == "a");
        CHECK(f.microsteps.size() == 2 && f.microsteps[0][0] == Mode::Channel);
        CHECK(f.right.modes[0] == Mode::Off && f.left->modes[0] == Mode::Off);
    });
    CHECK(stats.frames == 2 && stats.edges == 2);
    std::size_t frames = 0;
    for (const auto& bad : std::vector<std::vector<GateEdge>>{
             {{1, "x", "gate", false}, {1, "x", "gate", true}}, {{1, "x", "unknown", true}},
             {{2, "x", "gate", true}}}) {
        try {
            run_switching(rc, bad, 1, [&](const Frame&) { ++frames; });
            CHECK(false);
        } catch (const std::invalid_argument&) { CHECK(frames == 0); }
    }
    const Network shorted{{{Kind::Voltage, "V", "x", "0", 24}},
                          {{DeviceKind::Switch, "Q", "x", "0", 0, 0, 0, "gate"}}, {}};
    try {
        run_switching(shorted, {{1, "on", "gate", true}}, 1, [&](const Frame&) { ++frames; });
        CHECK(false);
    } catch (const std::runtime_error& e) {
        CHECK(std::string(e.what()).find("mode") != std::string::npos && frames == 1);
    }
}
} // namespace

int main() try {
    retries_and_delivery();
    same_time();
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
