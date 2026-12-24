#include <ddea/kernel/events.hpp>
#include "check.hpp"

#include <cmath>
#include <limits>
#include <stdexcept>

namespace {
using namespace ddea::kernel;

template<class Error, class F>
void expect_error(F action) {
    try {
        action();
    } catch (const Error&) {
        return;
    }
    throw std::logic_error("expected event search failure");
}

void appointments() {
    CHECK(clip_step(4e-6, 10e-6, 8e-6) == 4e-6);
    CHECK(clip_step(4e-6, 1e-6, 8e-6) == 1e-6);
    CHECK(clip_step(4e-6, 1e-6, 4e-6) == 0);
    CHECK(clip_step(4e-6, 1e-6, std::numeric_limits<double>::infinity()) == 1e-6);
    constexpr double eps = std::numeric_limits<double>::epsilon();
    constexpr double start = 1.5 * eps, boundary = 1 + 3 * eps;
    CHECK(start + (boundary - start) > boundary);
    CHECK(start + clip_step(start, 2, boundary) <= boundary);
    expect_error<std::invalid_argument>([] { clip_step(1, 1, 0); });
    expect_error<std::invalid_argument>([] { clip_step(1, 0, 2); });
    expect_error<std::runtime_error>([] { clip_step(1, 1e-30, 2); });
}

void double_crossing() {
    // Neither mesh point bounding this narrow dip is negative. Both
    // directions must still be found, and only actual probes may bracket.
    for (double center : {0.0123, 0.3641, 0.9834}) {
        const auto dip = [=](double t) {
            CHECK(0 <= t && t <= 1);
            return (t - center) * (t - center) - 1e-10;
        };
        const auto down = first_bracket(dip, 0, 1, Direction::Falling, {.subdivisions = 4});
        const auto up = first_bracket(dip, 0, 1, Direction::Rising, {.subdivisions = 4});
        CHECK(down && up && down->hi <= up->lo);
        CHECK(down->flo == dip(down->lo) && down->fhi == dip(down->hi));
        CHECK(down->flo > 0 && down->fhi <= 0 && up->flo < 0 && up->fhi >= 0);
        CHECK(down->lo < center - 1e-5 && down->hi >= center - 1e-5);
        CHECK(up->lo < center + 1e-5 && up->hi >= center + 1e-5);
    }
    const auto curved = [](double t) { return std::exp(t) * (t - 0.321) * (t - 0.32101); };
    CHECK(first_bracket(curved, 0, 1, Direction::Falling, {.subdivisions = 4}));
    const auto many = [](double t) { return (t - 0.125) * (t - 0.375) * (t - 0.75); };
    const auto first = first_bracket(many, 0, 1, Direction::Rising);
    CHECK(first && first->hi == 0.125 && first->fhi == 0);
}

void contacts() {
    for (double center : {0.5, 0.5034, 1.0}) {
        const auto touch = [=](double t) { return (t - center) * (t - center); };
        CHECK(!first_bracket(touch, 0, 1, Direction::Falling));
        CHECK(!first_bracket(touch, 0, 1, Direction::Rising));
    }
    CHECK(!first_bracket([](double t) { return t; }, 0, 1, Direction::Rising));
    CHECK(!first_bracket([](double) { return 0; }, 0, 1, Direction::Falling));
    const auto later = first_bracket([](double t) { return t * (t - 0.75); }, 0, 1, Direction::Rising);
    CHECK(later && later->hi == 0.75);
    const auto current = [](double t) {
        CHECK(t >= 4e-6 && t <= 8e-6);
        return (8e-6 - t) * 120000;
    };
    const auto terminal = first_bracket(current, 4e-6, 8e-6, Direction::Falling);
    CHECK(terminal && terminal->hi == 8e-6 && terminal->fhi == 0);
    CHECK(!first_bracket(current, 4e-6, 8e-6, Direction::Rising));
}

void invalid_search() {
    const auto f = [](double t) { return t; };
    expect_error<std::invalid_argument>([&] { first_bracket(f, 1, 0, Direction::Falling); });
    expect_error<std::invalid_argument>([&] {
        first_bracket(f, 0, 1, Direction::Rising, {.subdivisions = 0});
    });
    expect_error<std::runtime_error>([] {
        first_bracket([](double) { return std::numeric_limits<double>::quiet_NaN(); }, 0, 1, Direction::Rising);
    });
}
} // namespace

int main() {
    appointments();
    double_crossing();
    contacts();
    invalid_search();
}
