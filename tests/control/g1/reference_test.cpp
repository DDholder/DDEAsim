#include "reference.hpp"
#include "../check.hpp"

#include <cmath>
#include <initializer_list>
#include <limits>
#include <stdexcept>

namespace {

using g1::ReferenceState;
using g1::ReferenceStep;

void check_state(ReferenceState actual, ReferenceState expected) {
    CHECK(std::abs(actual.current - expected.current) < 1e-13);
    CHECK(std::abs(actual.voltage - expected.voltage) < 1e-13);
}

void equilibrium_and_composition() {
    for (double load : {12., 6.}) {
        for (bool high : {false, true}) {
            const ReferenceStep full(100e-6, load, high), half(50e-6, load, high);
            const double drive = high ? 24 : 0;
            const ReferenceState equilibrium{drive / load, drive};
            check_state(full.advance(equilibrium), equilibrium);

            const ReferenceState start{1, 12};
            check_state(half.advance(half.advance(start)), full.advance(start));
        }
    }
}

void switched_segments() {
    // Independent 60-digit Taylor series: first term h*f(x), next term h*A*term/(n+1).
    const auto on = ReferenceStep(5e-6, 12, true).advance({1, 12});
    check_state(on, {1.5998864238734483, 12.006813234299954});
    const auto off = ReferenceStep(5e-6, 6, false).advance(on);
    check_state(off, {0.9998870223114337, 11.990900107217281});

    const auto reverse = ReferenceStep(5e-6, 12, false).advance({0, 12});
    CHECK(reverse.current < 0 && reverse.voltage < 12);

    // From zero the voltage response starts at second order, well below an ulp of Vin.
    const auto tiny = ReferenceStep(1e-12, 12, true).advance({0, 0});
    CHECK(std::abs(tiny.current - 2.4e-7) < 1e-21);
    CHECK(std::abs(tiny.voltage - 5.454545453856749e-16) < 1e-23);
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
    using Limits = std::numeric_limits<double>;
    const ReferenceStep step(5e-6, 12, true);
    for (double bad : {0., -1., Limits::infinity(), Limits::quiet_NaN()}) {
        rejects([&] { ReferenceStep(bad, 12, true); });
        rejects([&] { ReferenceStep(1e-6, bad, false); });
    }
    rejects([] { ReferenceStep(1e-6, 0.1, false); });
    rejects([&] { step.advance({Limits::quiet_NaN(), 12}); });
    rejects([&] { step.advance({1, Limits::infinity()}); });
    rejects<std::overflow_error>([] { ReferenceStep(Limits::max(), 12, true); });
    rejects<std::overflow_error>([&] { step.advance({Limits::max(), -Limits::max()}); });
}

} // namespace

int main() {
    equilibrium_and_composition();
    switched_segments();
    invalid_inputs();
}
