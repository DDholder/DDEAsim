#include "buck.hpp"
#include "control/controller.hpp"
#include <ddea/kernel/project.hpp>
#include <ddea/kernel/transient.hpp>
#include <ddea/platform/trust.hpp>

#include <algorithm>
#include <cmath>
#include <stdexcept>

namespace ddea::g1 {
namespace {
using platform::Json;
using Tick = std::uint64_t;
constexpr double tick_seconds = 1e-7;
constexpr Tick period = 100, load_tick = 50000, end_tick = 200000;
constexpr Tick commits = end_tick / period + 1;

// This profile is a fixed topology, not a generic controller binding language.
// Reject substitutions rather than silently applying feedback to the wrong net.
void check_profile(const Json& model, const kernel::Network& net) {
    const auto& exp = model.at("experiment");
    const auto& clocks = model.at("clocks");
    const auto& step = exp.at("step");
    if (exp.at("workload").at("kind") != "buck-g1" || exp.at("endTime") != 0.02 ||
        exp.at("switchFrequency") != 100000 || clocks.size() != 1 || clocks.at(0).at("period") != 1e-5 ||
        step.at("component") != "load" || step.at("time") != 0.005 || step.at("value") != 6)
        throw std::invalid_argument("Expected G1 clock, end time and load step");
    const auto port = [&](const char* id, const char* direction, const char* unit) {
        return std::ranges::any_of(model.at("ports"), [&](const Json& p) {
            return p.at("portId") == id && p.at("direction") == direction && p.at("unit") == unit &&
                   p.at("kind") == "signal" && p.at("dtype") == "double" && p.at("width") == 1 &&
                   p.at("clockId") == clocks.at(0).at("clockId");
        });
    };
    const auto part = [&](const char* id, kernel::Kind kind, const char* p, const char* n, double value) {
        return std::ranges::any_of(net.linear, [&](const auto& e) {
            return e.id == id && e.kind == kind && e.p == p && e.n == n && e.value == value;
        });
    };
    if (!port("duty", "input", "1") || !port("vout", "output", "V") || net.linear.size() != 4 ||
        !part("Vin", kernel::Kind::Voltage, "in", "0", 24) || !part("L1", kernel::Kind::L, "sw", "out", 1e-4) ||
        !part("C1", kernel::Kind::C, "out", "0", 220e-6) || !part("load", kernel::Kind::R, "out", "0", 12) ||
        net.initial.at("L1") != 1 || net.initial.at("C1") != 12 || net.devices.size() != 2 ||
        !std::ranges::any_of(net.devices, [](const auto& d) {
            return d.kind == kernel::DeviceKind::Switch && d.p == "in" && d.n == "sw" && d.drive == "duty";
        }) || !std::ranges::any_of(net.devices, [](const auto& d) {
            return d.kind == kernel::DeviceKind::Diode && d.p == "0" && d.n == "sw";
        })) throw std::invalid_argument("Expected G1 Buck topology, ports and initial state");
}

kernel::SwitchOptions solver_options(RunOptions run) {
    kernel::SwitchOptions options;
    options.tick_seconds = tick_seconds;
    options.max_step = run.refine ? tick_seconds / 2 : tick_seconds;
    options.cache_capacity = run.cache ? 16 : 0;
    if (run.refine) options.step = {.rtol=1e-8, .voltage_atol=1e-9, .current_atol=1e-9};
    return options;
}
} // namespace

struct BuckRun::State {
    kernel::Transient plant;
    std::unique_ptr<Controller> controller;
    ControlOutput output{false, true, 0.5, 50, 50, false, false, false};
    Tick sequence{}, tick{};
    double voltage{}, current{}, square_sum{};

    State(kernel::Network net, const std::string& mode, RunOptions opts)
        : plant(std::move(net), solver_options(opts)) {
        if (mode != "open") {
            const bool hardware = mode == "hardware" || mode == "native-hardware";
            const bool native = mode == "native" || mode == "native-hardware";
            if (!hardware && !native && mode != "pi") throw std::invalid_argument("Unknown G1 mode");
            controller = std::make_unique<Controller>(hardware, native, opts.inject_rejected);
        }
    }

    void sample(Json& trace, Json& events) {
        const auto event = [&](const char* source, double left, double right) {
            events.push_back({{"tick", tick}, {"source", source}, {"left", left}, {"right", right}});
        };
        const auto previous = voltage;
        if (tick == load_tick) {
            plant.set_resistance("load", 6);
            event("load", 12, 6);
        }
        const auto point = plant.sample();
        voltage = point.voltages.at("out");
        current = point.storage.at("L1");
        if (!std::isfinite(voltage) || !std::isfinite(current)) throw std::runtime_error("Invalid Buck state");
        if (tick) square_sum += (previous * previous + previous * voltage + voltage * voltage) / 3;

        // Continuous storage is sampled at the boundary; the newly accepted
        // output drives the next interval. Never start an ISR at the end point.
        if (tick < end_tick) {
            const auto old = output;
            if (controller) output = controller->step(tick, voltage);
            else output.high = tick % period < period / 2;
            if (tick % period == 0) event("pwm.load", static_cast<double>(old.active), static_cast<double>(output.active));
            if (output.latched) event("adc.latch", voltage, voltage);
            if (output.ready) event("adc.ready", 0, 1);
            if (output.written) event("isr.write", old.duty, output.duty);
            if (old.high != output.high) event("gate", old.high, output.high);
        }
        trace.push_back(Json::array({tick * tick_seconds, voltage, current, int(output.high)}));
    }

    Json next() {
        if (sequence >= commits) throw std::logic_error("Buck workload exhausted");
        Json trace = Json::array(), events = Json::array();
        if (!sequence) sample(trace, events);
        else for (Tick i = 0; i < period; ++i) {
            plant.advance((tick + 1) * tick_seconds, {{"duty", output.high}});
            ++tick;
            sample(trace, events);
        }
        Json values{{"vout", voltage}, {"iL", current}, {"gate", int(output.high)}, {"duty", output.duty},
                    {"active", output.active}, {"shadow", output.shadow}, {"calls", controller ? controller->calls() : 0}};
        Json units{{"vout", "V"}, {"iL", "A"}, {"gate", "1"}, {"duty", "1"}, {"active", "1"}, {"shadow", "1"}, {"calls", "1"}};
        Json frame{{"s", ++sequence}, {"time", tick * tick_seconds}, {"microstep", 0},
                   {"units", std::move(units)}, {"values", std::move(values)}};
        frame["events"] = std::move(events);
        frame["trace"] = std::move(trace);
        if (tick == end_tick) frame["onlineVoutRms"] = std::sqrt(square_sum / end_tick);
        return frame;
    }
};

BuckRun::BuckRun(RunOptions opts) : options_(opts) {}
BuckRun::~BuckRun() = default;

Json BuckRun::start(const Json& stored, const std::filesystem::path& root) {
    if (state_) throw std::logic_error("Buck workload already started");
    platform::Diagnostics errors;
    const auto snapshot = platform::verify_snapshot(stored, root, errors);
    if (!platform::authorize_builtin(snapshot, errors)) throw std::invalid_argument(errors.front().message);
    auto network = kernel::network_from_snapshot(snapshot, root);
    check_profile(snapshot.model, network);
    const auto mode = snapshot.model.at("experiment").at("workload").at("mode").get<std::string>();
    state_ = std::make_unique<State>(std::move(network), mode, options_);
    return {{"steps", commits}, {"workload", "buck-g1"}, {"mode", mode}};
}

Json BuckRun::step() {
    if (!state_) throw std::logic_error("Missing Buck workload");
    return state_->next();
}

Json BuckRun::boundary(const std::string& command) const {
    if (!state_ || (command == "finish" && state_->sequence != commits))
        throw std::logic_error("Invalid Buck boundary");
    return {{"s", state_->sequence}};
}
} // namespace ddea::g1
