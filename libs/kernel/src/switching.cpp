#include "switching_detail.hpp"

#include <algorithm>
#include <cmath>
#include <limits>
#include <sstream>
#include <set>
#include <stdexcept>
#include <tuple>
#include <utility>

namespace ddea::kernel {
namespace detail {

std::set<std::string> validate_switching(const Network& net, const SwitchOptions& options) {
    const auto positive = [](double x) { return x > 0 && std::isfinite(x); };
    if (!positive(options.tick_seconds) || !positive(options.max_step) || !options.max_steps ||
        !positive(options.step.min_step) || !positive(options.step.voltage_atol) ||
        !positive(options.step.current_atol) || !std::isfinite(options.step.rtol) || options.step.rtol < 0 ||
        !positive(options.roots.time_tolerance) || !options.roots.subdivisions || !options.roots.max_iterations)
        throw std::invalid_argument("invalid switching options");
    std::set<std::string> drives;
    for (const auto& d : net.devices) {
        if (d.kind == DeviceKind::Diode) continue;
        if (d.drive.empty()) throw std::invalid_argument("missing drive: " + d.id);
        drives.insert(d.drive);
    }
    return drives;
}

void prepare(const Network& net, std::vector<GateEdge>& edges, std::uint64_t stop,
             const SwitchOptions& options) {
    const auto drives = validate_switching(net, options);
    std::map<std::pair<std::uint64_t, std::string>, GateEdge> seen;
    for (const auto& edge : edges) {
        if (edge.tick > stop || edge.id.empty() || !drives.contains(edge.drive))
            throw std::invalid_argument("invalid gate edge: " + edge.id + " on " + edge.drive);
        const auto [it, fresh] = seen.try_emplace(std::pair{edge.tick, edge.id}, edge);
        if (!fresh && it->second != edge) throw std::invalid_argument("conflicting trigger: " + edge.id);
    }
    std::sort(edges.begin(), edges.end(), [](const GateEdge& a, const GateEdge& b) {
        return std::tie(a.tick, a.priority, a.id) < std::tie(b.tick, b.priority, b.id);
    });
    edges.erase(std::unique(edges.begin(), edges.end()), edges.end());
    std::uint64_t last = 0;
    const auto check_tick = [&](std::uint64_t tick) {
        const double t = static_cast<double>(tick) * options.tick_seconds;
        if (!std::isfinite(t) || (tick > last && t <= static_cast<double>(last) * options.tick_seconds))
            throw std::invalid_argument("gate ticks cannot be resolved in seconds");
        last = tick;
    };
    for (const auto& edge : edges) check_tick(edge.tick);
    check_tick(stop);
}

Sample sample(const Network& net, const Resolved& point) {
    Sample result;
    result.storage = storage_at(point.plan, point.state);
    result.modes = point.modes;
    const auto node = [&](const std::string& name) {
        if (!name.empty() && name != "0") result.voltages[name] = point.state.x[point.plan.node(name)];
    };
    for (const auto& e : net.linear) {
        node(e.p);
        node(e.n);
        node(e.control_p);
        node(e.control_n);
    }
    for (std::size_t i = 0; i < net.devices.size(); ++i) {
        const auto& d = net.devices[i];
        node(d.p);
        node(d.n);
        result.devices.emplace(d.id, observe(point.plan, point.state, d, point.modes[i]));
    }
    return result;
}

std::vector<Indicator> monitors(const Network& net, const Resolved& point, const ModeOptions& options) {
    std::vector<Indicator> result;
    for (std::size_t i = 0; i < net.devices.size(); ++i) {
        const auto& device = net.devices[i];
        const Mode mode = point.modes[i];
        if (device.kind == DeviceKind::Switch || mode == Mode::Channel) continue;
        const double tolerance = mode == Mode::Diode ? options.current_tolerance : options.voltage_tolerance;
        result.push_back({device.id, [&point, &device, mode](const State& state) {
            return observe(point.plan, state, device, mode).margin;
        }, Direction::Rising, std::max(tolerance, 64 * std::numeric_limits<double>::epsilon())});
    }
    return result;
}

Modes root_seed(const Network& net, Modes seed, const std::vector<std::string>& roots) {
    for (std::size_t i = 0; i < net.devices.size(); ++i) {
        if (std::binary_search(roots.begin(), roots.end(), net.devices[i].id))
            seed[i] = seed[i] == Mode::Off ? Mode::Diode : Mode::Off;
    }
    return seed;
}

LocatedStep next_step(const Stepper& stepper, const State& start, double suggested, double boundary,
                      const std::vector<Indicator>& indicators, const SwitchOptions& options,
                      bool roots_excluded) {
    const double remaining = boundary - start.time;
    double limit = std::min(suggested, options.max_step);
    // Decimal tick products and a sum of equal substeps can disagree by
    // a few ulps. Target the tick *before* solving, never after a retry.
    if (limit < remaining && remaining - limit <= 4 * std::numeric_limits<double>::epsilon() * boundary)
        limit = remaining;
    const double h = clip_step(start.time, limit, boundary);
    const std::vector<Indicator> none;
    auto step = locate_step(stepper, start, h, roots_excluded ? none : indicators, options.step, options.roots);
    auto& endpoint = step.trial.second_half.end;
    // Only bridge roundoff in an actual boundary-limited step. Never merge
    // an earlier natural root or a shortened retry by a broad time epsilon.
    if (step.trial.step == h && limit >= remaining &&
        endpoint.time == std::nextafter(boundary, 0.0)) endpoint.time = boundary;
    for (const auto& indicator : indicators) {
        const double margin = indicator.value(endpoint);
        if (margin > indicator.value_tolerance) {
            std::ostringstream message;
            message.precision(17);
            message << "unresolved crossing before commit: " << indicator.id
                    << " at t=" << start.time << ".." << endpoint.time << ", margin="
                    << indicator.value(start) << ".." << margin << ", excluded=" << roots_excluded;
            throw std::runtime_error(message.str());
        }
    }
    return step;
}

} // namespace detail

RunStats run_switching(const Network& net, std::vector<GateEdge> edges, std::uint64_t stop_tick,
                       const std::function<void(const Frame&)>& sink, SwitchOptions options) {
    if (!sink) throw std::invalid_argument("missing frame sink");
    detail::prepare(net, edges, stop_tick, options);
    LinearSolver solver(options.cache_capacity);
    RunStats stats;
    Gates gates;
    std::size_t next = 0;
    std::uint64_t version = 0;
    const auto seconds = [&](std::uint64_t tick) { return static_cast<double>(tick) * options.tick_seconds; };
    const auto publish = [&](Frame& frame) {
        frame.sequence = ++stats.frames;
        stats.edges += frame.edges.size();
        stats.roots += frame.roots.size();
        stats.retries += frame.retries;
        sink(frame);
    };

    // Tick zero establishes the initial drive vector, not a fictitious left state.
    Frame initial{};
    while (next < edges.size() && edges[next].tick == 0) {
        const auto& e = edges[next++];
        gates[e.drive] = e.high;
        initial.edges.push_back(e);
    }
    std::optional<Resolved> point(resolve(net, net.initial, 0, gates, {}, options.modes));
    initial.right = detail::sample(net, *point);
    initial.microsteps = std::move(point->trace);
    publish(initial);

    double suggested = options.max_step;
    while (point->state.time < seconds(stop_tick)) {
        if (stats.frames > options.max_steps) throw std::runtime_error("switching step budget exhausted");
        const auto tick = next < edges.size() ? edges[next].tick : stop_tick;
        const double boundary = seconds(tick);
        auto step = detail::next_step(Stepper(point->plan, solver, {.mode = version}), point->state,
                                      suggested, boundary, detail::monitors(net, *point, options.modes), options);
        auto& endpoint = step.trial.second_half.end;
        Frame frame{};
        frame.time = endpoint.time;
        frame.retries = step.retries;
        frame.roots = std::move(step.roots);
        if (frame.time == boundary) {
            while (next < edges.size() && edges[next].tick == tick) frame.edges.push_back(edges[next++]);
        }
        point->state = std::move(endpoint);
        suggested = step.trial.suggested_step;
        if (!frame.edges.empty() || !frame.roots.empty()) {
            frame.left = detail::sample(net, *point);
            Modes seed = detail::root_seed(net, point->modes, frame.roots);
            const auto settle = [&] {
                point.emplace(resolve(net, frame.left->storage, frame.time, gates, seed, options.modes));
                seed = point->modes;
                frame.microsteps.insert(frame.microsteps.end(), point->trace.begin(), point->trace.end());
                ++version;
            };
            if (frame.edges.empty()) settle();
            for (const auto& edge : frame.edges) {
                gates[edge.drive] = edge.high;
                settle();
            }
        }
        frame.right = detail::sample(net, *point);
        publish(frame);
    }
    stats.solver = solver.stats();
    return stats;
}

} // namespace ddea::kernel
