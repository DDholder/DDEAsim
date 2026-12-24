#include "ddea/control/pi.hpp"
#include "check.hpp"

#include <cmath>
#include <initializer_list>
#include <limits>
#include <stdexcept>

using namespace ddea::control;

namespace {

constexpr PiConfig v05{0.01, 10, 0.5, 0.05, 0.95};
constexpr double period = 10e-6;

void check(PiResult actual, PiResult expected) {
    CHECK(actual.error == expected.error);
    CHECK(std::abs(actual.integral - expected.integral) < 1e-14);
    CHECK(std::abs(actual.unclamped - expected.unclamped) < 1e-14);
    CHECK(std::abs(actual.duty - expected.duty) < 1e-14);
    CHECK(actual.frozen == expected.frozen);
}

void v05_vectors() {
    DiscretePi nominal(v05), high(v05, 0.45), low(v05, -0.45);
    check(nominal.step(12, 12, period), {0, 0, 0.5, 0.5, false});
    check(nominal.step(12, 11, period), {1, 0.0001, 0.5101, 0.5101, false});
    check(high.step(12, 11, period), {1, 0.45, 0.96, 0.95, true});
    check(low.step(12, 13, period), {-1, -0.45, 0.04, 0.05, true});
    check(high.step(12, 13, period), {-1, 0.4499, 0.9399, 0.9399, false});
    check(low.step(12, 11, period), {1, -0.4499, 0.0601, 0.0601, false});
    check(nominal.step(12, 11, 2 * period), {1, 0.0003, 0.5103, 0.5103, false});
}

void boundaries() {
    // Exactly representable limits: reaching a limit is not crossing it.
    DiscretePi pi({0, 1, 0.5, 0.25, 0.75});
    check(pi.step(1, 0, 0.5), {1, 0, 0.5, 0.5, true});
    check(pi.step(1, 0, 0.25), {1, 0.25, 0.75, 0.75, false});
    check(pi.step(0, 1, 0.5), {-1, -0.25, 0.25, 0.25, false});

    // Freeze by increment direction, not error sign. Allow recovery while still clipped.
    DiscretePi reverse({0, -1, 0.5, 0, 1}, 1);
    check(reverse.step(0, 1, 0), {-1, 1, 1.5, 1, false});
    check(reverse.step(0, 1, 0.25), {-1, 1, 1.5, 1, true});
    check(reverse.step(1, 0, 0.25), {1, 0.75, 1.25, 1, false});
}

template<class Exception = std::invalid_argument>
void rejects(auto operation) {
    try {
        operation();
    } catch (const Exception&) {
        return;
    }
    CHECK(false);
}

void invalid_inputs() {
    rejects([] { DiscretePi({1, 1, 0, 1, 1}); });
    rejects([] { DiscretePi({1, 1, 0, 1, 0}); });
    DiscretePi pi(v05);
    pi.step(12, 11, period);
    rejects([&] { pi.step(12, 11, -period); });
    using Limits = std::numeric_limits<double>;
    for (double bad : {Limits::quiet_NaN(), Limits::infinity(), -Limits::infinity()}) {
        for (auto field : {&PiConfig::kp, &PiConfig::ki, &PiConfig::bias, &PiConfig::lower, &PiConfig::upper}) {
            auto config = v05;
            config.*field = bad;
            rejects([&] { DiscretePi{config}; });
        }
        rejects([&] { DiscretePi(v05, bad); });
        rejects([&] { pi.step(bad, 11, period); });
        rejects([&] { pi.step(12, bad, period); });
        rejects([&] { pi.step(12, 11, bad); });
    }
    rejects<std::overflow_error>([&] { pi.step(Limits::max(), -Limits::max(), period); });
    rejects<std::overflow_error>([&] { pi.step(12, 11, Limits::max()); });
    check(pi.step(12, 11, period), {1, 0.0002, 0.5102, 0.5102, false});

    // The proportional term can cancel the old integral and hide overflow in the trial.
    constexpr double max = Limits::max();
    DiscretePi large({-max, max, 0, 0, max}, max);
    rejects<std::overflow_error>([&] { large.step(1, 0, 1); });
    check(large.step(1, 0, 0), {1, max, 0, 0, false});
}

} // namespace

int main() {
    v05_vectors();
    boundaries();
    invalid_inputs();
}
