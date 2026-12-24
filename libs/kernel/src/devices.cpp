#include <ddea/kernel/devices.hpp>

#include <cmath>
#include <stdexcept>
#include <unordered_set>
#include <utility>

namespace ddea::kernel {
namespace {

void validate(const Device& d, Mode mode) {
    const bool valid = (d.kind == DeviceKind::Switch && (mode == Mode::Off || mode == Mode::Channel)) ||
                       (d.kind == DeviceKind::Diode && (mode == Mode::Off || mode == Mode::Diode)) ||
                       (d.kind == DeviceKind::Mosfet && (mode == Mode::Off || mode == Mode::Channel ||
                                                         mode == Mode::Diode));
    if (!valid) throw std::invalid_argument(d.id + ": invalid device kind or mode");
    for (double value : {d.on_resistance, d.off_conductance, d.forward_voltage, d.body_resistance}) {
        if (!std::isfinite(value) || value < 0) throw std::invalid_argument(d.id + ": invalid device parameter");
    }
}

double voltage(const CircuitPlan& plan, const State& state, const std::string& node) {
    const auto index = plan.node(node);
    return index < 0 ? 0.0 : state.x[index];
}

void check_state(const CircuitPlan& plan, const State& state) {
    if (state.x.size() != plan.G().rows() || !state.x.allFinite() || !std::isfinite(state.time))
        throw std::invalid_argument("invalid device state size or values");
}

} // namespace

CircuitPlan assemble(const Network& network, const Modes& modes) {
    if (modes.size() != network.devices.size()) throw std::invalid_argument("device mode count mismatch");
    auto elements = network.linear;
    // Keep private series nodes and sources distinct from all public names,
    // including controls declared before their referenced branch.
    std::unordered_set<std::string> names;
    for (const auto& e : elements) names.insert({e.id, e.p, e.n, e.control_p, e.control_n, e.control_branch});
    for (const auto& d : network.devices) names.insert({d.id, d.p, d.n});

    for (std::size_t i = 0; i < modes.size(); ++i) {
        const auto& d = network.devices[i];
        const auto mode = modes[i];
        validate(d, mode);
        if (mode == Mode::Off) {
            // Zero transconductance retains both terminals without a parasitic path.
            elements.push_back({Kind::VCCS, d.id, d.p, d.n, d.off_conductance, d.p, d.n});
            continue;
        }

        const bool body = mode == Mode::Diode && d.kind == DeviceKind::Mosfet;
        const double resistance = body ? d.body_resistance : d.on_resistance;
        const double drop = mode == Mode::Channel ? 0.0 : (body ? -d.forward_voltage : d.forward_voltage);
        if (resistance == 0) {
            elements.push_back({Kind::Voltage, d.id, d.p, d.n, drop});
            continue;
        }
        // A self-controlled CCVS stamps v - R*i = 0 directly. Keep i as an
        // unknown rather than subtracting large Norton currents near release.
        std::string end = d.n;
        if (drop != 0) {
            end = d.id + ":Vf";
            while (!names.insert(end).second) end += '_';
            elements.push_back({Kind::Voltage, end, end, d.n, drop});
        }
        elements.push_back({Kind::CCVS, d.id, d.p, end, resistance, {}, {}, d.id});
    }
    return CircuitPlan(std::move(elements));
}

Observation observe(const CircuitPlan& plan, const State& state, const Device& d, Mode mode) {
    validate(d, mode);
    check_state(plan, state);
    const double sign = d.kind == DeviceKind::Mosfet ? -1.0 : 1.0;
    Observation result;
    if (mode == Mode::Off) {
        const double v = voltage(plan, state, d.p) - voltage(plan, state, d.n);
        result.current = d.off_conductance * v;
        if (d.kind != DeviceKind::Switch) result.margin = sign * v - d.forward_voltage;
    } else {
        result.current = state.x[plan.branch(d.id)];
        if (mode == Mode::Diode) result.margin = -sign * result.current;
    }
    if (!std::isfinite(result.current) || !std::isfinite(result.margin))
        throw std::runtime_error(d.id + ": non-finite device observation");
    return result;
}

Storage storage_at(const CircuitPlan& plan, const State& state) {
    check_state(plan, state);
    Storage values;
    for (const auto& e : plan.elements()) {
        if (e.kind == Kind::L) values.emplace(e.id, state.x[plan.branch(e.id)]);
        if (e.kind == Kind::C) {
            const double v = voltage(plan, state, e.p) - voltage(plan, state, e.n);
            if (!std::isfinite(v)) throw std::runtime_error(e.id + ": non-finite capacitor voltage");
            values.emplace(e.id, v);
        }
    }
    return values;
}

} // namespace ddea::kernel
