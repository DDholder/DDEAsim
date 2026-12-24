#include "check.hpp"
#include <ddea/control/counter.hpp>
#include <ddea/control/plan.hpp>

#include <cmath>
#include <iostream>
#include <limits>
#include <stdexcept>
#include <vector>

using namespace ddea::control;

namespace {

constexpr PiConfig v05{0.01, 10, 0.5, 0.05, 0.95};
const PiBlock buck{"pi.duty", "ref.v", "adc.v", v05};

template<class Error = std::invalid_argument>
void rejects(auto action) {
    try { action(); }
    catch (const Error&) { return; }
    CHECK(false);
}

// Synthetic V03 timing, not an ADC model. The fixture owns the accepted ticks.
std::vector<Event> trace() {
    constexpr Tick period = 1000; // 10 ns/tick
    const PeriodicClock latch(period, 10), result(period, 30), write(period, 110);
    const ControlPlan plan({"buck/pi/ready", 1e-8, result}, {"ref.v", "adc.v"}, {buck});
    auto run = plan.start();
    Counter counter(period, 500);
    constexpr double volts[]{11, 13, 12};
    constexpr double expected_duty[]{0.5101, 0.49, 0.5};
    constexpr Tick active[]{500, 510, 490, 500};
    std::vector<Event> events;
    double sample = 0;
    std::optional<Tick> pending;
    for (Tick tick = 0; tick <= 3 * period; ++tick) {
        const auto n = tick / period;
        const bool publish = tick == write.at(n);
        if (publish) CHECK(pending.has_value());
        const auto f = counter.step(tick, publish ? pending : std::nullopt);
        const auto expected_shadow = tick < write.at(n) ? active[n] : active[n + 1];
        if (f.active != active[n] || f.shadow != expected_shadow) {
            std::cerr << "tick " << tick << ": expected active/shadow " << active[n] << '/'
                      << expected_shadow << ", got " << f.active << '/' << f.shadow << '\n';
            throw std::runtime_error("register mismatch");
        }
        if (f.load) events.push_back({tick, 0, 1, "load", n});
        if (f.compare) events.push_back({tick, 0, 2, "compare", n});
        if (f.sample) events.push_back({tick, 0, 3, "sample", n});
        if (tick == latch.at(n)) {
            sample = volts[n];
            events.push_back({tick, 0, 4, "latch", n});
        }
        if (tick == result.at(n)) {
            const auto frame = run.accept({tick, 1, 0, plan.trigger().id, n},
                                          {{"ref.v", 12}, {"adc.v", sample}});
            events.push_back(frame.event);
            const auto pi = frame.pi.at("pi.duty");
            CHECK(std::abs(frame.dt - 1e-5) < 1e-18);
            CHECK(std::abs(pi.duty - expected_duty[n]) < 1e-14);
            pending = static_cast<Tick>(std::llround(pi.duty * period));
            std::cout << "PI tick=" << tick << " error=" << pi.error << " I=" << pi.integral
                      << " duty=" << pi.duty << " write=" << write.at(n) << '\n';
        }
        if (publish) {
            events.push_back({tick, 0, 5, "write", n});
            pending.reset();
        }
    }
    return events;
}

void replay() {
    const auto events = trace();
    CHECK(events == trace());
    std::vector<Event> expected;
    for (Tick n = 0; n < 3; ++n) {
        const Tick t = 1000 * n;
        constexpr Tick compares[]{500, 1510, 2490};
        expected.insert(expected.end(), {{t, 0, 1, "load", n}, {t, 0, 3, "sample", n},
            {t + 10, 0, 4, "latch", n}, {t + 30, 1, 0, "buck/pi/ready", n},
            {t + 110, 0, 5, "write", n}, {compares[n], 0, 2, "compare", n}});
    }
    expected.push_back({3000, 0, 1, "load", 3});
    expected.push_back({3000, 0, 3, "sample", 3});
    CHECK(events.size() == expected.size());
    for (std::size_t i = 0; i < events.size(); ++i) {
        const auto& e = events[i];
        std::cout << "event " << i << ": " << e.tick << ' ' << e.microstep << ' '
                  << e.priority << ' ' << e.id << ' ' << e.sequence << '\n';
        CHECK(e == expected[i]);
    }
}

void delay_feedback() {
    const Trigger edge{"buck/pi/edge", 1e-6, std::nullopt};
    const PiBlock pi{"pi.out", "src.ref", "delay.old", {1, 0, 0, -2, 2}};
    rejects([&] { ControlPlan(edge, {"src.ref"}, {pi}, {{"delay.old", "absent.y"}}); });
    rejects([&] { ControlPlan(edge, {"src.ref"}, {pi, {"delay.old", "pi.out", "src.ref", v05}}); });
    const ControlPlan plan(edge, {"src.ref"}, {pi}, {{"delay.old", "pi.out", 0.25}});
    CHECK(plan.order().front().id == "delay.old" && plan.order().back().id == "pi.out");
    auto run = plan.start();
    EdgeTrigger trigger(edge.id, Edge::both, false);
    const Signals input{{"src.ref", 1}};
    const auto first = run.accept(trigger.sample(5, true).value().event, input);
    CHECK(first.dt == 0 && first.values.at("pi.out") == 0.75);
    const auto second = run.accept(trigger.sample(18, false).value().event, input);
    CHECK(second.dt == 13 * edge.tick_seconds && second.values.at("pi.out") == 0.25);
}

void failed_step_is_atomic() {
    // Deliberately list the downstream block first. Overflow only after PI ran.
    const PiBlock downstream{"out.y", "pi.duty", "bad.x", {2, 0, 0, -5, 5}};
    const ControlPlan plan({"tick", 1e-6, PeriodicClock(10)}, {"ref.v", "adc.v", "bad.x"},
                           {downstream, buck});
    auto run = plan.start();
    const Event first{0, 0, 0, "tick", 0};
    Signals inputs{{"ref.v", 12}, {"adc.v", 11}, {"bad.x", 0}};
    rejects([&] { run.accept({1, 0, 0, "tick", 0}, inputs); });
    rejects([&] { run.accept({0, 0, 0, "other", 0}, inputs); });
    rejects([&] { run.accept(first, {}); });
    inputs["bad.x"] = std::numeric_limits<double>::max();
    rejects<std::overflow_error>([&] { run.accept(first, inputs); });
    inputs["bad.x"] = 0;
    const auto frame = run.accept(first, inputs);
    CHECK(std::abs(frame.values.at("out.y") - 1.0202) < 1e-14);
    rejects([&] { run.accept(first, inputs); });
    CHECK(plan.start().accept(first, inputs).values == frame.values);
    const auto next = run.accept({10, 0, 0, "tick", 1}, inputs);
    CHECK(std::abs(next.values.at("pi.duty") - 0.5102) < 1e-14);
}

} // namespace

int main() {
    replay();
    delay_feedback();
    failed_step_is_atomic();
}
