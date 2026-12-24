#include "metrics.hpp"
#include "../check.hpp"

#include <limits>

namespace {

using Trace = std::vector<std::pair<double, double>>;

void verify(const Trace& samples, g1::Metrics expected) {
    g1::Meter meter;
    for (auto [t, v] : samples) meter.add(t, v);
    for (auto m : {meter.result(), g1::recompute(samples)}) {
        CHECK(m.minimum == expected.minimum && m.maximum == expected.maximum);
        CHECK(std::abs(m.mean - expected.mean) < 1e-12);
        CHECK(std::abs(m.rms - expected.rms) < 1e-12);
    }
}

void rejects(auto operation) {
    try {
        operation();
    } catch (const std::invalid_argument&) {
        return;
    }
    CHECK(false);
}

void invalid_samples() {
    const auto nan = std::numeric_limits<double>::quiet_NaN();
    const auto inf = std::numeric_limits<double>::infinity();
    g1::Meter meter;
    rejects([&] { meter.result(); });
    rejects([] { g1::recompute({}); });
    meter.add(1, 4);
    rejects([&] { meter.result(); });
    rejects([] { g1::recompute({{1, 4}, {1, 5}}); });
    for (auto [t, v] : Trace{{0, 2}, {nan, 2}, {inf, 2}, {2, nan}, {2, -inf}}) {
        rejects([&] { meter.add(t, v); });
        rejects([&] { g1::recompute({{1, 4}, {t, v}, {3, 4}}); });
    }
    meter.add(3, 4);
    CHECK(meter.result().minimum == 4 && meter.result().rms == 4);
}

void replay() {
    Trace samples;
    g1::Meter meter;
    for (int i = 0; i <= 2000; ++i) {
        const double t = i * 1e-5;
        const double v = 12 + 0.1 * std::sin(5000 * t);
        samples.emplace_back(t, v);
        meter.add(t, v);
        if (i == 2000) break;
        samples.emplace_back(t + 2e-6, v - 0.05);
        meter.add(t + 2e-6, v - 0.05);
    }
    const auto online = meter.result();
    const auto offline = g1::recompute(samples);
    CHECK(std::abs(offline.rms - online.rms) <= 1e-4 * online.rms); // V05: 0.01%
    CHECK(std::abs(offline.mean - online.mean) < 1e-11);
    CHECK(offline.minimum == online.minimum && offline.maximum == online.maximum);
}

} // namespace

int main() {
    verify({{1, 0}, {2, 6}, {5, 6}}, {0, 6, 5.25, std::sqrt(30.)});
    verify({{0, -2}, {2, 2}}, {-2, 2, 0, std::sqrt(4. / 3)});
    verify({{0, 2}, {1, 2}, {1, 10}, {1, -2}, {3, -2}}, {-2, 10, -2. / 3, 2});
    invalid_samples();
    replay();
}
