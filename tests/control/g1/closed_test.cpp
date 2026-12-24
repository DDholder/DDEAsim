#include "../check.hpp"
#include "buck.hpp"
#include "firmware.hpp"
#include "metrics.hpp"
#include "reference.hpp"

#include <ddea/control/channel.hpp>
#include <ddea/control/pi.hpp>

#include <cmath>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <limits>
#include <optional>
#include <string>
#include <string_view>

namespace {
using namespace g1;
using namespace ddea::control;

struct Record {
    double voltage, current, adc;
    Tick active, shadow;
    bool high, low, ready;
    std::optional<double> write;
    bool operator==(const Record&) const = default;
};

struct Run {
    std::vector<Record> records;
    Metrics full, steady;
};

// Reuse the same scheduler and feedback path for the independent plant.
class ExactBuck {
    std::array<ReferenceStep, 4> steps_{{{tick_seconds, 12, false}, {tick_seconds, 12, true},
                                         {tick_seconds, 6, false}, {tick_seconds, 6, true}}};
    ReferenceState state_{1, 12};
public:
    double voltage() const { return state_.voltage; }
    double current() const { return state_.current; }
    void advance(Tick tick, bool high, bool) {
        state_ = steps_[2 * (tick >= load_tick) + high].advance(state_);
    }
};

struct Builtin {
    DiscretePi pi{{0.01, 10, 0.5, 0.05, 0.95}};
    double step(double, double dt, double v) { return pi.step(12, v, dt).duty; }
};

template<class Controller, class Plant = Buck>
Run simulate(std::string_view label, bool ideal, bool refine = false, bool retry = false) {
    Plant plant;
    Controller controller;
    Tick calls = 0;
    const ChannelConfig config{"buck/pi/ready", tick_seconds, {ideal, 1, 2, 0, 24, 12},
                               period, period / 2, 0, 8};
    ControlChannel channel(config, [&](double t, double dt, double v) {
        CHECK(std::abs(dt - period * tick_seconds) < 1e-16);
        CHECK(t == (calls * period + (ideal ? 0 : 3)) * tick_seconds);
        ++calls;
        return controller.step(t, dt, v);
    });

    Run run{};
    run.records.reserve(end_tick);
    Meter full, steady;
    std::vector<std::pair<double, double>> samples;
    samples.reserve(end_tick + 1);
    for (Tick t = 0; t <= end_tick; ++t) {
        const double v = plant.voltage(), seconds = t * tick_seconds;
        full.add(seconds, v);
        samples.emplace_back(seconds, v);
        if (t >= end_tick - 100 * period) steady.add(seconds, v);
        if (t == end_tick) break; // Record 20 ms, but no trigger outside [0,20 ms).

        if (retry) {
            const auto before = calls;
            CHECK(!channel.step(t, {0, 0, true}, TimeDecision::rejected));
            CHECK(before == calls);
        }
        const auto frame = channel.step(t, {v, v}, TimeDecision::accepted).value();
        const auto& [adc, isr, pwm] = frame;
        CHECK(adc.latched == (t % period == (ideal ? 0 : 1)));
        CHECK(adc.ready == (t % period == (ideal ? 0 : 3)) && isr.started == adc.ready);
        CHECK(isr.write.has_value() == (t % period == (ideal ? 0 : 11)));
        CHECK(pwm.high != pwm.low && pwm.load == (t % period == 0));
        CHECK(pwm.active == (t == 0 ? period / 2 :
              pwm.load ? run.records.back().shadow : run.records.back().active));
        run.records.push_back({v, plant.current(), adc.value, pwm.active, pwm.shadow,
                               pwm.high, pwm.low, adc.ready, isr.write});
        plant.advance(t, pwm.high, refine);
    }
    CHECK(calls == end_tick / period && channel.stats().missed_deadlines == 0);
    run.full = full.result();
    run.steady = steady.result();
    const auto replay = recompute(samples);
    const double rms_error = std::abs(replay.rms / run.full.rms - 1);
    CHECK(rms_error <= 0.0001);
    CHECK(run.full.minimum < 11.9 && run.full.maximum > 12.1);
    CHECK(std::abs(run.steady.mean - 12) < 0.06);
    std::cout << std::setprecision(12) << label << ": calls=" << calls
              << " min=" << run.full.minimum << " max=" << run.full.maximum
              << " mean(last 1ms)=" << run.steady.mean << " RMS=" << run.full.rms
              << " RMS relative difference=" << rms_error << '\n';
    return run;
}

void compare_metrics(const Run& run, const Run& exact) {
    CHECK(std::abs(run.full.maximum / exact.full.maximum - 1) <= 0.005);
    CHECK(std::abs(run.full.minimum / exact.full.minimum - 1) <= 0.005);
    CHECK(std::abs(run.steady.mean / exact.steady.mean - 1) <= 0.005);
}

void identical(const Run& expected, const Run& actual) {
    CHECK(expected.records.size() == actual.records.size());
    for (std::size_t i = 0; i < expected.records.size(); ++i) {
        if (expected.records[i] != actual.records[i])
            throw std::runtime_error("first control/plant mismatch at tick " + std::to_string(i));
    }
    CHECK(expected.full.rms == actual.full.rms);
}

// Capture only transitions of the applied gate (never the requested duty).
// An N2 fixed-table replay must not be mistaken for another closed loop.
void gate_replay(const Run& run, const char* destination) {
    std::vector<std::pair<Tick, bool>> edges;
    for (Tick t = 0; t < run.records.size(); ++t) {
        const bool high = run.records[t].high;
        if (edges.empty() || edges.back().second != high) edges.emplace_back(t, high);
    }
    CHECK(edges.size() == 2 * end_tick / period);
    Buck uncached(0);
    std::size_t next = 0;
    bool gate = false;
    for (Tick t = 0; t < end_tick; ++t) {
        if (next < edges.size() && edges[next].first == t) gate = edges[next++].second;
        const auto& row = run.records[t];
        CHECK(gate == row.high && row.voltage == uncached.voltage() && row.current == uncached.current());
        uncached.advance(t, gate);
    }
    CHECK(next == edges.size());
    std::cout << "uncached open replay: " << edges.size() << " gate edges\n";
    if (!destination) return;

    const std::filesystem::path dir(destination);
    if (!std::filesystem::create_directory(dir)) throw std::runtime_error("trace directory already exists");
    std::ofstream table, samples;
    table.exceptions(std::ios::badbit | std::ios::failbit);
    samples.exceptions(std::ios::badbit | std::ios::failbit);
    table.open(dir / "gates.csv");
    samples.open(dir / "samples.csv");
    table << "tick,id,drive,high,priority\n";
    for (const auto& [tick, high] : edges) table << tick << ",buck.Q1,duty," << high << ",0\n";
    samples << "tick,vout_V,iL_A,adc_V,ready,write,active,shadow,high,low\n"
            << std::setprecision(std::numeric_limits<double>::max_digits10);
    for (Tick t = 0; t < run.records.size(); ++t) {
        const auto& r = run.records[t];
        samples << t << ',' << r.voltage << ',' << r.current << ',' << r.adc << ',' << r.ready << ',';
        if (r.write) samples << *r.write;
        samples << ',' << r.active << ',' << r.shadow << ',' << r.high << ',' << r.low << '\n';
    }
    table.close();
    samples.close();
}

} // namespace

int main(int argc, char** argv) {
    if (argc > 2) throw std::invalid_argument("expected at most one new trace directory");
    {
        const auto builtin = simulate<Builtin>("built-in PI", true);
        const auto exact = simulate<Builtin, ExactBuck>("exact plant", true);
        compare_metrics(builtin, exact);
        compare_metrics(simulate<Builtin>("half-step", true, true), exact);
        identical(builtin, simulate<Firmware>("C firmware", true));
    }
    const auto hardware = simulate<Firmware>("C + ADC", false);
    compare_metrics(hardware, simulate<Builtin, ExactBuck>("exact plant + ADC", false));
    identical(hardware, simulate<Firmware>("C + ADC + rejected trials", false, false, true));
    gate_replay(hardware, argc == 2 ? argv[1] : nullptr);
}
