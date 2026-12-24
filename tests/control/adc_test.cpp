#include "check.hpp"
#include <ddea/control/adc.hpp>

#include <cmath>
#include <limits>
#include <stdexcept>

using namespace ddea::control;

namespace {

constexpr AdcConfig hardware{false, 10, 20, 0, 25.5, 8};

void timing() {
    // V03 at 10 ns/tick. A second trigger is legal on the completion tick.
    Adc adc(hardware);
    for (Tick t = 0; t <= 60; ++t) {
        const bool busy_trigger = t == 5 || t == 10 || t == 29;
        const double left = t == 10 ? 12.04 : t == 40 ? 30 : 3;
        const auto f = adc.step(t, t == 0 || t == 30 || busy_trigger, left, 1);
        CHECK(f.tick == t && f.microstep == 0);
        CHECK(f.accepted == (t == 0 || t == 30));
        CHECK(f.dropped == busy_trigger && f.busy == (t < 60));
        CHECK(f.latched == (t == 10 || t == 40));
        if (f.latched) CHECK(f.sample == left);
        CHECK(f.ready == (t == 30 || t == 60));
        CHECK(f.code == (t < 30 ? 0u : t < 60 ? 120u : 255u));
        CHECK(std::abs(f.value - (t < 30 ? 0 : t < 60 ? 12 : 25.5)) < 1e-13);
        CHECK(f.saturated == (t == 60));
    }
}

void ideal_and_sides() {
    auto config = hardware;
    config.ideal = true;
    config.side = AdcSide::right;
    Adc ideal(config);
    const auto f = ideal.step(0, true, 0, -1.234);
    CHECK(f.accepted && f.latched && f.ready && !f.busy && f.microstep == 1);
    CHECK(f.sample == -1.234 && f.value == f.sample && !f.saturated);
    const auto held = ideal.step(1, false, 1, 2);
    CHECK(!held.latched && !held.ready && held.value == f.value);

    Adc right({false, 1, 0, 0, 15, 4, AdcSide::right});
    CHECK(!right.step(0, true, 2, 3).latched);
    const auto done = right.step(1, false, 5, 7);
    CHECK(done.latched && done.ready && done.sample == 7 && done.code == 7);
}

void quantization() {
    Adc nearest({false, 0, 0, -2, 1, 2});
    Adc down({false, 0, 0, -2, 1, 2, AdcSide::left, AdcRounding::floor});
    const auto half = nearest.step(0, true, -0.5, 0);
    CHECK(half.latched && half.ready && half.code == 2 && std::abs(half.value) < 1e-14);
    CHECK(down.step(0, true, -0.5, 0).code == 1);
    CHECK(!nearest.step(1, true, -2, 0).saturated);
    CHECK(!nearest.step(2, true, 1, 0).saturated);
    const auto low = nearest.step(3, true, -3, 0);
    CHECK(low.saturated && low.code == 0 && low.value == -2);
    CHECK(nearest.step(4, false, 0, 0).saturated);

    Adc wide({false, 0, 0, 0, 1, 32});
    CHECK(wide.step(0, true, 1, 0).code == 0xffff'ffffu);
    CHECK(wide.step(1, true, 0.5, 0).code == 0x8000'0000u);
}

template<class Error = std::invalid_argument>
void rejects(auto operation) {
    try {
        operation();
    } catch (const Error&) {
        return;
    }
    CHECK(false);
}

void invalid_inputs() {
    constexpr auto max = std::numeric_limits<Tick>::max();
    constexpr auto inf = std::numeric_limits<double>::infinity();
    rejects([] { Adc({false, 0, 1, 0, 1, 0}); });
    rejects([] { Adc({false, 0, 1, 0, 1, 33}); });
    rejects([] { Adc({false, 0, 1, 1, 1, 8}); });
    rejects([] { Adc({false, 0, 1, 0, inf, 8}); });
    rejects([] { Adc({false, 0, 1, 0, 1, 8, static_cast<AdcSide>(2)}); });
    rejects([] { Adc({false, 0, 1, 0, 1, 8, AdcSide::left, static_cast<AdcRounding>(2)}); });
    rejects<std::overflow_error>([] { Adc({false, max, 1, 0, 1, 8}); });
    Adc late({false, max - 1, 1, 0, 1, 8});
    late.step(0, false, 0, 0);
    rejects<std::overflow_error>([&] { late.step(1, true, 0, 0); });
    CHECK(!late.step(1, false, 0, 0).busy);

    Adc adc({false, 0, 1, 0, 15, 4});
    rejects([&] { adc.step(1, true, 0, 0); });
    CHECK(adc.step(0, true, 4, 0).latched);
    rejects([&] { adc.step(0, true, 1, 0); });
    rejects([&] { adc.step(2, true, 1, 0); });
    rejects([&] { adc.step(1, true, inf, 0); });
    rejects([&] { adc.step(1, true, std::numeric_limits<double>::quiet_NaN(), 0); });
    // Retrying a rejected latch still publishes the old result exactly once.
    const auto retry = adc.step(1, true, 7, 0);
    CHECK(retry.ready && retry.code == 4 && retry.latched && retry.sample == 7);
    CHECK(adc.step(2, false, 0, 0).code == 7);
}

} // namespace

int main() {
    timing();
    ideal_and_sides();
    quantization();
    invalid_inputs();
}
