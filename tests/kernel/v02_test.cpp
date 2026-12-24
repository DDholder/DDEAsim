#include "check.hpp"
#include <ddea/kernel/project.hpp>
#include <ddea/kernel/switching.hpp>
#include <ddea/kernel/transient.hpp>

#include <algorithm>
#include <cmath>
#include <iomanip>
#include <iostream>

namespace {
using namespace ddea::kernel;
namespace p = ddea::platform;
using Trace = std::vector<Frame>;

Trace run(const Network& net, const std::vector<GateEdge>& edges, std::uint64_t stop,
          SwitchOptions options) {
    Trace trace;
    const auto stats = run_switching(net, edges, stop, [&](const Frame& frame) {
        CHECK(frame.sequence == trace.size() + 1);
        CHECK(trace.empty() || trace.back().time < frame.time);
        if (frame.left) {
            CHECK(std::abs(frame.left->storage.at("L1") - frame.right.storage.at("L1")) < 1e-10);
            CHECK(!frame.microsteps.empty() && frame.microsteps.back() == frame.right.modes);
        }
        trace.push_back(frame);
    }, options);
    CHECK(stats.edges == edges.size() && stats.frames == trace.size());
    CHECK(trace.back().time == static_cast<double>(stop) * options.tick_seconds);

    // Replay only external appointments. In particular, never supply a root
    // or adaptive substep from the batch trace as input to the incremental run.
    Transient incremental(net, options);
    Gates gates;
    for (const auto& frame : trace) {
        if (frame.edges.empty() && frame.time != trace.back().time) continue;
        incremental.advance(frame.time, gates);
        for (const auto& edge : frame.edges) gates[edge.drive] = edge.high;
        if (!frame.edges.empty()) incremental.advance(frame.time, gates);
        const auto actual = incremental.sample();
        CHECK(actual.modes == frame.right.modes);
        for (const auto& [id, value] : frame.right.storage)
            CHECK(std::abs(actual.storage.at(id) - value) < 1e-10);
        for (const auto& [id, value] : frame.right.voltages)
            CHECK(std::abs(actual.voltages.at(id) - value) < 1e-9);
    }
    CHECK(incremental.stats().roots == stats.roots);
    CHECK(incremental.stats().retries == stats.retries);
    return trace;
}

void ideal(const Trace& trace, const p::Json& expected, double tick) {
    CHECK(trace.size() == expected.size());
    for (std::size_t i = 0; i < trace.size(); ++i) {
        const auto& f = trace[i];
        const auto& ref = expected.at(i);
        const auto t = ref.at("tick").get<std::uint64_t>();
        const auto v = f.right.voltages.at("sw"), current = f.right.storage.at("L1");
        std::cout << "  t=" << f.time * 1e6 << " us  I=" << current << " A  sw=" << v << " V\n";
        if (ref.contains("root")) {
            CHECK(f.roots == std::vector<std::string>{ref.at("root").get<std::string>()});
            CHECK(std::abs(f.time - t * tick) <= 1e-9);
            CHECK(f.edges.empty() && f.left && f.left->modes[1] == Mode::Diode && f.right.modes[1] == Mode::Off);
        } else {
            CHECK(f.time == t * tick && f.roots.empty());
        }
        for (const auto& edge : f.edges) CHECK(edge.tick == t);
        CHECK(std::abs(current - ref.at("L1").get<double>()) < 1e-10);
        CHECK(std::abs(v - ref.at("swRight").get<double>()) < 1e-9);
        CHECK(f.left.has_value() == ref.contains("swLeft"));
        if (f.left) CHECK(std::abs(f.left->voltages.at("sw") - ref.at("swLeft").get<double>()) < 1e-9);
    }
}

void finite(Network net, const std::vector<GateEdge>& edges, std::uint64_t stop,
            SwitchOptions options, bool synchronous) {
    // No off leakage in this comparison. Check its sign and size separately.
    constexpr double r = 0.01, vf = 0.7, l = 100e-6;
    for (auto& d : net.devices) d.on_resistance = r;
    net.devices[1].body_resistance = r;
    net.devices[1].forward_voltage = vf;
    const double peak = -12 / r * std::expm1(-r * 4e-6 / l);
    const double zero = 4e-6 + l / r * std::log1p(peak * r / (12 + vf));
    const double end = peak * std::exp(-r * 6e-6 / l) + 12 / r * std::expm1(-r * 6e-6 / l);
    const auto trace = run(net, edges, stop, options);
    CHECK(trace.size() == (synchronous ? 3 : 4));
    CHECK(std::abs(trace[1].right.storage.at("L1") - peak) < 1e-7);
    if (!synchronous) {
        CHECK(trace[2].roots == std::vector<std::string>{"QL"});
        CHECK(std::abs(trace[2].time - zero) < 1e-9);
    }
    CHECK(std::abs(trace.back().right.storage.at("L1") - (synchronous ? end : 0)) < 1e-7);
    std::cout << "  finite: peak=" << trace[1].right.storage.at("L1")
              << " A  t2=" << trace[2].time * 1e6 << " us  end=" << trace.back().right.storage.at("L1") << " A\n";
    net.devices[1].off_conductance = 1e-9;
    const auto on = resolve(net, net.initial, 0, {{"hi", true}});
    const double leakage = observe(on.plan, on.state, net.devices[1], Mode::Off).current;
    CHECK(std::abs(leakage - 24e-9 / (1 + r * 1e-9)) < 1e-18);
    std::cout << "  initial QL leakage=" << leakage << " A\n";
}

void same_tick(const Network& net, std::vector<GateEdge> edges, std::uint64_t stop, SwitchOptions o) {
    edges.push_back({8000, "low-on", "lo", true});
    const auto trace = run(net, edges, stop, o);
    CHECK(trace.size() == 4);
    const auto& f = trace[2];
    CHECK(f.time == 8000 * o.tick_seconds && f.edges == std::vector<GateEdge>{edges.back()});
    CHECK(f.roots == std::vector<std::string>{"QL"});
    CHECK(f.left && f.left->modes[1] == Mode::Diode && f.right.modes[1] == Mode::Channel);
    CHECK(std::abs(trace.back().right.storage.at("L1") + 0.24) < 1e-10);
}

void loaded_buck(const std::filesystem::path& dir) {
    p::Diagnostics errors;
    const auto frozen = p::prepare_project(dir / "buck.ddec", errors);
    CHECK(errors.empty());
    const auto net = network_from_snapshot(frozen, dir);
    const auto trace = run(net, {{0, "on", "duty", true}, {4000, "off", "duty", false}}, 10000, {});
    CHECK(trace.front().right.storage.at("L1") == 1);
    const auto& final = trace.back().right;
    CHECK(final.modes[1] == Mode::Diode);
    CHECK(std::abs(final.storage.at("C1") - 12) < 0.025);
    CHECK(std::abs(final.storage.at("L1") - 0.717) < 0.005);
    CHECK(std::abs(final.devices.at("Q1").current - (24 - final.voltages.at("sw")) * 1e-9) < 1e-17);
    std::cout << "P1 loaded Buck: I=" << final.storage.at("L1") << " A  V=" << final.storage.at("C1")
              << " V  Q1 leakage=" << final.devices.at("Q1").current << " A\n";
}
} // namespace

int main() try {
    const std::filesystem::path dir = DDEA_V02;
    p::Diagnostics errors;
    const auto vectors = p::read_json(dir / "v02-vectors.json", errors);
    CHECK(errors.empty());
    const auto snapshot = p::prepare_project(dir / vectors.at("project").get<std::string>(), errors);
    CHECK(errors.empty());
    const auto net = network_from_snapshot(snapshot, dir);
    const auto stop = vectors.at("stopTick").get<std::uint64_t>();
    std::cout << std::setprecision(12) << "V02 snapshot=" << snapshot.digest << '\n';
    for (const auto& test : vectors.at("cases")) {
        const bool sync = test.at("name") == "synchronous";
        std::cout << test.at("name") << '\n';
        std::vector<GateEdge> edges;
        for (const auto& e : test.at("edges")) {
            edges.push_back({e.at("tick").get<std::uint64_t>(), e.at("id").get<std::string>(),
                             e.at("drive").get<std::string>(), e.at("high").get<bool>()});
        }
        SwitchOptions options{.tick_seconds = vectors.at("tickSeconds").get<double>()};
        const auto trace = run(net, edges, stop, options);
        ideal(trace, test.at("samples"), options.tick_seconds);
        if (!sync) same_tick(net, edges, stop, options);
        finite(net, edges, stop, options, sync);
        options.cache_capacity = 0;
        const auto replay = run(net, edges, stop, options);
        CHECK(trace.size() == replay.size());
        for (std::size_t i = 0; i < trace.size(); ++i) {
            const auto& a = trace[i];
            const auto& b = replay[i];
            CHECK(a.time == b.time && a.edges == b.edges && a.roots == b.roots && a.microsteps == b.microsteps);
            CHECK(a.right.storage == b.right.storage && a.right.voltages == b.right.voltages);
        }
        // Repeating a 1 us step can leave an ulp-sized gap to a hardware tick.
        // A 1.3 us limit exercises an interior crossing after several smooth steps.
        for (double limit : {1e-6, 1.3e-6}) {
            options.max_step = limit;
            const auto split = run(net, edges, stop, options);
            std::size_t roots = 0;
            for (const auto& f : split) {
                roots += f.roots.size();
                if (!f.roots.empty()) CHECK(std::abs(f.time - 8e-6) < 1e-9);
                const double i = (f.time <= 4e-6 ? f.time : 8e-6 - f.time) * 120000;
                CHECK(std::abs(f.right.storage.at("L1") - (sync ? i : std::max(0.0, i))) < 1e-10);
            }
            CHECK(roots == (sync ? 0 : 1));
        }
    }
    loaded_buck(DDEA_FIXTURES);
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
