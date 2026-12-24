#include "check.hpp"
#include <ddea/control/channel.hpp>
#include <ddea/control/pi.hpp>

#include <cmath>
#include <iostream>
#include <vector>

using namespace ddea::control;

namespace {

struct Row {
    Tick active, shadow;
    bool high, low, latched, ready, started;
    double reading;
    std::optional<double> write;
    bool operator==(const Row&) const = default;
};

std::vector<Row> replay(bool ideal, bool inject_rejections) {
    const ChannelConfig config{"buck/pi/ready", 1e-8, {ideal, 10, 20, 0, 25.5, 8},
                               1000, 500, 2, 80};
    DiscretePi pi({0.01, 10, 0.5, 0.05, 0.95});
    constexpr double volts[]{11, 13, 12, 12};
    constexpr double commands[]{0.5101, 0.49, 0.50, 0.50};
    constexpr Tick active[]{500, 510, 490, 500};
    constexpr Tick shadow[]{510, 490, 500, 500};
    const Tick ready = ideal ? 0 : 30;
    const Tick write = ideal ? 0 : 110;
    Tick calls = 0;
    ControlChannel channel(config, [&](double t, double dt, double value) {
        CHECK(calls < 4);
        CHECK(std::abs(t - (1000 * calls + ready) * 1e-8) < 1e-16);
        CHECK(std::abs(dt - 1e-5) < 1e-16);
        CHECK(std::abs(value - volts[calls]) < 1e-12);
        ++calls;
        return pi.step(12, value, dt).duty;
    });
    std::vector<Row> rows;
    for (Tick tick = 0; tick <= 3000; ++tick) {
        const Tick n = tick / 1000, offset = tick % 1000;
        if (inject_rejections) {
            const auto before = calls;
            CHECK(!channel.step(tick, {-1, -1, true}, TimeDecision::rejected));
            CHECK(calls == before);
        }
        // The selected side is correct only at the declared latch instant.
        const bool latch = offset == (ideal ? 0 : 10);
        const auto frame = channel.step(tick, {latch ? volts[n] : 3.0, 17, tick == 2},
                                        TimeDecision::accepted).value();
        const auto& [adc, isr, pwm] = frame;
        CHECK(adc.accepted == (offset == 0) && adc.latched == latch);
        CHECK(adc.ready == (offset == ready) && isr.started == adc.ready);
        if (isr.started) {
            CHECK(isr.source->event == Event{tick, ideal ? 1u : 0u, 0, config.trigger_id, n});
            CHECK(isr.scheduled_write == 1000 * n + write && !isr.missed_deadline);
        }
        CHECK(isr.write.has_value() == (offset == write));
        if (isr.write) CHECK(std::abs(*isr.write - commands[n]) < 1e-14);
        CHECK(pwm.active == active[n] && pwm.load == (offset == 0));
        CHECK(pwm.shadow == (offset < write ? active[n] : shadow[n]));
        CHECK(!(pwm.high && pwm.low));
        CHECK(pwm.blocked == (tick == 2));
        if (tick < 5) CHECK(!pwm.high && !pwm.low);
        if (tick == 5) CHECK(pwm.high);
        if (!inject_rejections && (pwm.load || adc.latched || adc.ready || isr.write)) {
            std::cout << (ideal ? "ideal" : "hardware") << " tick=" << tick
                      << " latch=" << adc.latched << " ready=" << adc.ready
                      << " write=" << isr.write.has_value() << " active=" << pwm.active
                      << " shadow=" << pwm.shadow << '\n';
        }
        rows.push_back({pwm.active, pwm.shadow, pwm.high, pwm.low, adc.latched,
                        adc.ready, isr.started, adc.value, isr.write});
    }
    CHECK(calls == (ideal ? 4u : 3u) && channel.stats().started == calls);
    return rows;
}

void deadlines() {
    // A conversion spanning an entire period must retain the original deadline.
    ControlChannel channel({"slow", 1e-6, {false, 0, 10, 0, 1, 8}, 10, 3, 0, 0},
                           [](double, double, double) { return 0.6; });
    for (Tick t = 0; t <= 20; ++t) {
        const auto frame = channel.step(t, {0, 0}, TimeDecision::accepted).value();
        if (t == 10) {
            CHECK(frame.isr.missed_deadline && frame.isr.source->deadline == 10);
            CHECK(frame.pwm.active == 3 && frame.pwm.shadow == 6);
        }
        if (t == 20) CHECK(frame.pwm.active == 6);
    }
    CHECK(channel.stats().missed_deadlines == 2);
}

void long_isr(BusyPolicy policy) {
    // One invocation occupies 2.5 periods. Tick 50 combines an old write, a
    // load, a fresh conversion, and (when coalescing) a pending request.
    const bool merge = policy == BusyPolicy::coalesce;
    ControlChannel channel({"busy", 1e-6, {false, 0, 0, 0, 15, 4}, 10, 5, 0, 25, policy},
                           [](double, double, double sample) { return sample / 10; });
    std::vector<Tick> starts, sources, intervals;
    for (Tick t = 0; t <= 50; ++t) {
        const auto frame = channel.step(t, {1.0 + t / 10, 0}, TimeDecision::accepted).value();
        if (frame.isr.started) {
            starts.push_back(t);
            sources.push_back(frame.isr.source->event.tick);
            intervals.push_back(frame.isr.dt);
        }
        CHECK(frame.pwm.active == (t < 30 ? 5u : 1u));
        if (t == 50) CHECK(frame.pwm.shadow == (merge ? 3u : 1u));
    }
    CHECK(channel.stats().missed_deadlines == starts.size());
    if (merge) {
        CHECK(starts == std::vector<Tick>{0, 25, 50});
        CHECK(sources == std::vector<Tick>{0, 20, 40});
        CHECK(intervals == std::vector<Tick>{10, 25, 25});
        CHECK(channel.stats().coalesced == 2 && channel.stats().dropped == 0);
    } else {
        CHECK(starts == std::vector<Tick>{0, 30} && starts == sources);
        CHECK(intervals == std::vector<Tick>{10, 30});
        CHECK(channel.stats().dropped == 4 && channel.stats().coalesced == 0);
    }
}

void terminal_failure() {
    int calls = 0;
    ControlChannel channel({"bad", 1e-6, {true, 0, 0, 0, 0, 0}, 10, 3, 0, 0},
                           [&](double, double, double) { ++calls; return 1.2; });
    try { channel.step(0, {0, 0}, static_cast<TimeDecision>(2)); CHECK(false); }
    catch (const std::invalid_argument&) {}
    CHECK(calls == 0);
    try { channel.step(0, {0, 0}, TimeDecision::accepted); CHECK(false); }
    catch (const std::out_of_range&) {}
    try { channel.step(0, {0, 0}, TimeDecision::accepted); CHECK(false); }
    catch (const std::logic_error&) {}
    CHECK(calls == 1);
}

} // namespace

int main() {
    for (bool ideal : {false, true}) CHECK(replay(ideal, false) == replay(ideal, true));
    deadlines();
    long_isr(BusyPolicy::drop);
    long_isr(BusyPolicy::coalesce);
    terminal_failure();
}
