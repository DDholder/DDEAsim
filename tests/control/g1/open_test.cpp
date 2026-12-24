#include "../check.hpp"
#include "buck.hpp"
#include "reference.hpp"

#include <algorithm>
#include <array>
#include <cmath>
#include <iostream>

using namespace g1;

int main() {
    constexpr double h = tick_seconds;
    const std::array<ReferenceStep, 4> exact{{{h, 12, false}, {h, 12, true},
                                              {h, 6, false}, {h, 6, true}}};
    Buck plant, refined;
    ReferenceState truth{1, 12};
    double error = 0, fine_error = 0;
    for (std::uint64_t t = 0; t < load_tick + 10'000; ++t) {
        const bool high = t % period < period / 2;
        truth = exact[2 * (t >= load_tick) + high].advance(truth);
        plant.advance(t, high);
        refined.advance(t, high, true);
        const auto max_error = [&](const Buck& p) {
            const double dv = std::abs(p.voltage() - truth.voltage);
            const double di = std::abs(p.current() - truth.current);
            CHECK(dv < 1e-5 && di < 1e-5);
            return std::max(dv, di);
        };
        error = std::max(error, max_error(plant));
        fine_error = std::max(fine_error, max_error(refined));
    }
    std::cout << "open-loop worst absolute error (V or A): " << error
              << ", h/2: " << fine_error << '\n';
    CHECK(fine_error < 0.4 * error);
}
