#include <ddea/kernel/devices.hpp>
#include <ddea/kernel/initial.hpp>

#include <algorithm>
#include <cmath>
#include <deque>
#include <iomanip>
#include <sstream>
#include <stdexcept>
#include <utility>

namespace ddea::kernel {
namespace {

Mode toggle(Mode mode) {
    return mode == Mode::Off ? Mode::Diode : Mode::Off;
}

// Only unforced diodes participate in the complementarity check. A falling
// gate drops a previous channel; it does not assert the antiparallel diode.
std::vector<std::size_t> apply_gates(const Network& network, const Gates& gates, Modes& modes) {
    if (modes.empty()) modes.resize(network.devices.size(), Mode::Off);
    if (modes.size() != network.devices.size()) throw std::invalid_argument("seed mode count mismatch");
    std::vector<std::size_t> free;
    for (std::size_t i = 0; i < modes.size(); ++i) {
        const auto& d = network.devices[i];
        const auto gate = gates.find(d.drive);
        if (d.kind != DeviceKind::Diode && gate != gates.end() && gate->second) {
            modes[i] = Mode::Channel;
        } else if (d.kind == DeviceKind::Switch) {
            modes[i] = Mode::Off;
        } else {
            if (d.kind == DeviceKind::Mosfet && modes[i] == Mode::Channel) modes[i] = Mode::Off;
            free.push_back(i);
        }
    }
    return free;
}

void describe(std::ostream& out, const Network& network, const Modes& modes) {
    out << '[';
    for (std::size_t i = 0; i < modes.size(); ++i) {
        const auto mode = modes[i];
        out << (i ? ", " : "") << network.devices[i].id << '='
            << (mode == Mode::Channel ? "Channel" : mode == Mode::Diode ? "Diode" : "Off");
    }
    out << ']';
}

} // namespace

Resolved resolve(const Network& network, const Storage& storage, double time, const Gates& gates,
                 Modes seed, ModeOptions options) {
    if (!std::isfinite(options.voltage_tolerance) || options.voltage_tolerance < 0 ||
        !std::isfinite(options.current_tolerance) || options.current_tolerance < 0 ||
        options.max_iterations == 0) throw std::invalid_argument("invalid mode options");

    const auto free = apply_gates(network, gates, seed);
    std::vector<Modes> trace;
    std::deque<Modes> pending;
    pending.push_back(std::move(seed));
    std::ostringstream details;
    details << std::setprecision(17) << " at t=" << time << ", gates:";
    for (const auto& [drive, high] : gates) details << ' ' << drive << '=' << high;
    details << ", mode trace:";
    bool cycle = false;
    bool limited = false;
    auto tried = [&](const Modes& modes) {
        return std::find(trace.begin(), trace.end(), modes) != trace.end();
    };

    while (!pending.empty() && trace.size() < options.max_iterations) {
        trace.push_back(std::move(pending.front()));
        pending.pop_front();
        const auto& modes = trace.back();
        const auto plan = assemble(network, modes);
        State state;
        try {
            state = from_storage(plan, storage, time);
        } catch (const std::runtime_error& error) {
            details << ' ';
            describe(details, network, modes);
            details << " (" << error.what() << ')';
            // Opening both switches can leave an inductor with no path for
            // its specified current. No voltage margin exists in that state.
            // Explore adjacent diode sets without changing storage or gates.
            for (auto i : free) {
                Modes candidate = modes;
                candidate[i] = toggle(modes[i]);
                if (tried(candidate) || std::find(pending.begin(), pending.end(), candidate) != pending.end())
                    continue;
                if (pending.size() >= options.max_iterations - trace.size()) {
                    limited = true;
                    break;
                }
                pending.push_back(std::move(candidate));
            }
            continue;
        }

        Modes next = modes;
        for (auto i : free) {
            const auto& d = network.devices[i];
            const auto margin = observe(plan, state, d, modes[i]).margin;
            const auto tolerance = modes[i] == Mode::Off ? options.voltage_tolerance : options.current_tolerance;
            if (margin <= tolerance) continue;
            if (next == modes) {
                details << ' ';
                describe(details, network, modes);
            }
            details << " (trigger " << d.id << ", residual " << margin << ')';
            next[i] = toggle(modes[i]);
        }
        if (next == modes) return {plan, std::move(state), modes, std::move(trace)};
        if (tried(next)) {
            // A failed cutset trial may still have other independent paths.
            // Never solve the same combination twice under fixed gates.
            cycle = true;
            details << " -> repeated ";
            describe(details, network, next);
        } else {
            const auto queued = std::find(pending.begin(), pending.end(), next);
            if (queued != pending.end()) pending.erase(queued);
            pending.push_front(std::move(next));
        }
    }
    const char* reason = limited || !pending.empty() ? "mode iteration limit" :
                         cycle ? "mode cycle" : "no consistent mode";
    throw std::runtime_error(reason + details.str());
}

} // namespace ddea::kernel
