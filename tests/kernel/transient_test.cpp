#include "check.hpp"
#include <ddea/kernel/transient.hpp>

#include <cmath>
#include <iostream>
#include <limits>

namespace {
using namespace ddea::kernel;

// V02: 24 V input, 12 V clamp. The 8 us zero is not an appointment.
void clamped(bool sync) {
    const Network net{{{Kind::Voltage, "Vin", "in", "0", 24}, {Kind::Voltage, "Vo", "out", "0", 12},
                       {Kind::L, "L", "sw", "out", 100e-6}},
                      {{DeviceKind::Switch, "QH", "in", "sw", 0, 0, 0, "hi"},
                       {DeviceKind::Mosfet, "QL", "sw", "0", 0, 0, 0, "lo"}}, {{"L", 0}}};
    Transient sim(net);
    CHECK(sim.sample().storage.at("L") == 0 && sim.sample().voltages.at("sw") == 12);
    sim.advance(4e-6, {{"hi", true}});
    CHECK(std::abs(sim.sample().storage.at("L") - 0.48) < 1e-10);
    CHECK(sim.sample().voltages.at("sw") == 24);
    sim.advance(4e-6, {{"lo", sync}});
    CHECK(sim.sample().modes[1] == (sync ? Mode::Channel : Mode::Diode));
    CHECK(sim.sample().voltages.at("sw") == 0);
    sim.advance(10e-6, {{"lo", sync}});
    CHECK(sim.stats().roots == (sync ? 0 : 1));
    CHECK(sim.stats().edges == (sync ? 3 : 2));
    CHECK(std::abs(sim.sample().storage.at("L") - (sync ? -0.24 : 0)) < 1e-10);
    CHECK(std::abs(sim.sample().voltages.at("sw") - (sync ? 0 : 12)) < 1e-9);
}

const Network loaded{{{Kind::Voltage, "Vin", "in", "0", 24}, {Kind::L, "L", "sw", "out", 100e-6},
                      {Kind::C, "C", "out", "0", 220e-6}, {Kind::R, "load", "out", "0", 12}},
                     {{DeviceKind::Switch, "Q", "in", "sw", 0.01, 1e-9, 0, "gate"},
                      {DeviceKind::Diode, "D", "0", "sw", 0.01, 0, 0.7}}, {{"L", 1}, {"C", 12}}};

void natural_roots() {
    // Both endpoints are reverse-biased; an interior pulse must conduct and
    // release again. Time-varying sources cannot use constant-source bounds.
    Network pulse{{{Kind::Voltage, "V", "in", "0", 0}, {Kind::R, "R", "in", "a", 10}},
                  {{DeviceKind::Diode, "D", "a", "0"}}, {}};
    pulse.linear.front().signal = [](double t) {
        const double x = t / 1e-6 - 5;
        return 4 - x * x;
    };
    Transient sim(pulse);
    sim.advance(10e-6, {});
    CHECK(sim.stats().roots == 2 && sim.sample().modes.front() == Mode::Off);

    Transient decay(loaded);
    for (int i = 1; i <= 100; ++i) decay.advance(i * 1e-7, {});
    CHECK(decay.stats().roots == 1 && decay.sample().modes[1] == Mode::Off);
    CHECK(std::abs(decay.sample().storage.at("L")) < 1e-7);

    // Repeated discontinuous conduction. A tiny current residual on the
    // wrong side of the root becomes a forward voltage after division by
    // 1 nS leakage, which would incorrectly re-enable the diode.
    for (int i = 100; i < 300; i += 10) {
        decay.advance((i + 1) * 1e-7, {{"gate", true}});
        CHECK(decay.sample().modes[0] == Mode::Channel);
        CHECK(decay.sample().storage.at("L") > 0.01);
        decay.advance((i + 1) * 1e-7, {});
        CHECK(decay.sample().modes[1] == Mode::Diode);
        decay.advance((i + 10) * 1e-7, {});
        CHECK(decay.sample().modes[1] == Mode::Off);
        CHECK(std::abs(decay.sample().storage.at("L")) < 1e-7);
    }
    CHECK(decay.stats().roots == 21);
}

Sample ticks(std::size_t count, std::size_t cache) {
    Transient sim(loaded, {.cache_capacity = cache, .max_steps = 2});
    CHECK(sim.sample().modes[1] == Mode::Diode);
    const Gates on{{"gate", true}}, off;
    for (std::size_t i = 0; i < count; ++i) {
        const auto before = sim.sample();
        if (i == count / 4) {
            sim.set_resistance("load", 6);
            for (const auto& [id, value] : before.storage)
                CHECK(std::abs(sim.sample().storage.at(id) - value) < 1e-12);
        }
        sim.advance((i + 1) * 1e-7, i % 100 < 52 ? on : off);
    }
    const auto& stats = sim.stats();
    CHECK(stats.frames == count + 1 && stats.edges == count / 50 && stats.roots == 0);
    CHECK((stats.solver.hits > 0) == (cache > 0));
    CHECK(stats.solver.requests == 6 * count); // far from zero: no extra probe grid
    std::cout << count << " ticks, " << stats.solver.hits << " cache hits, "
              << stats.solver.factorizations << " factorizations\n";
    return sim.sample();
}

template<class Error = std::invalid_argument, class F>
void rejects(F fn) {
    try { fn(); } catch (const Error&) { return; }
    CHECK(false);
}

void rejection_and_load() {
    const Network rc{{{Kind::R, "R", "out", "0", 1000}, {Kind::C, "C", "out", "0", 1e-6}},
                     {}, {{"C", 1}}};
    SwitchOptions options{.max_step = 1e-3};
    options.step.rtol = 1e-8;
    options.step.voltage_atol = 1e-10;
    Transient sim(rc, options);
    sim.advance(1e-3, {});
    CHECK(sim.stats().retries > 0 && sim.stats().frames > 2);
    const auto before = sim.sample();
    CHECK(std::abs(before.storage.at("C") - std::exp(-1.0)) < 1e-6);
    rejects([&] { sim.advance(0, {}); });
    rejects([&] { sim.advance(std::numeric_limits<double>::infinity(), {}); });
    rejects([&] { sim.advance(2e-3, {{"missing", true}}); });
    rejects([&] { sim.set_resistance("C", 100); });
    rejects([&] { sim.set_resistance("R", 0); });
    rejects([&] { sim.set_resistance("R", std::numeric_limits<double>::quiet_NaN()); });
    sim.set_resistance("R", 500);
    CHECK(sim.sample().storage == before.storage);
    sim.advance(1.5e-3, {});
    CHECK(std::abs(sim.sample().storage.at("C") - std::exp(-2.0)) < 1e-6);

    options.step.max_retries = 0;
    Transient strict(rc, options);
    rejects<std::runtime_error>([&] { strict.advance(1e-3, {}); });
    CHECK(strict.stats().frames == 1 && strict.stats().solver.requests > 0);
    CHECK(strict.sample().storage == rc.initial);
    strict.advance(1e-6, {});
    CHECK(std::abs(strict.sample().storage.at("C") - std::exp(-0.001)) < 1e-9);

    // Roll back even the gate change and accepted first substep on failure.
    Transient limited(loaded, {.max_step = 1e-7, .max_steps = 1});
    const auto start = limited.sample();
    rejects<std::runtime_error>([&] { limited.advance(2e-7, {{"gate", true}}); });
    CHECK(limited.stats().frames == 1 && limited.stats().edges == 0);
    CHECK(limited.sample().storage == start.storage && limited.sample().modes == start.modes);
    limited.advance(1e-7, {});
    CHECK(limited.sample().storage.at("L") < 1);
}
} // namespace

int main(int argc, char** argv) try {
    clamped(false);
    clamped(true);
    natural_roots();
    rejection_and_load();
    const auto cached = ticks(400, 4);
    const auto uncached = ticks(400, 0);
    CHECK(cached.storage == uncached.storage && cached.voltages == uncached.voltages);
    if (argc == 2 && std::string(argv[1]) == "--long") ticks(200000, 4);
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
