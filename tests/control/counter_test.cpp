#include <ddea/control/counter.hpp>

#include "check.hpp"

using namespace ddea::control;

namespace {

void edge_trace() {
    Counter counter(4, 2, 1);
    auto zero = counter.step(0, 0);
    CHECK(zero.load && !zero.compare && !zero.sample && !zero.down);
    CHECK(zero.active == 2 && zero.shadow == 0);
    auto one = counter.step(1);
    CHECK(one.count == 1 && one.sample && !one.compare && !one.load);
    auto two = counter.step(2);
    CHECK(two.count == 2 && two.compare && !two.sample && !two.load);
    auto three = counter.step(3);
    CHECK(three.count == 3 && !three.down && !three.compare && !three.load);
    auto next = counter.step(4, 3);
    CHECK(next.tick == 4 && next.count == 0 && next.load && next.compare);
    CHECK(next.active == 0 && next.shadow == 3);
}

void center_trace() {
    Counter counter(6, 1, 5, CounterAlignment::center);
    constexpr Tick counts[] = {0, 1, 2, 3, 2, 1, 0, 1, 2, 3, 2, 1};
    for (Tick t = 0; t < 12; ++t) {
        const auto f = t == 3 ? counter.step(t, 3) : counter.step(t);
        CHECK(f.count == counts[t]);
        CHECK(f.down == ((3 <= t && t <= 5) || t >= 9));
        CHECK(f.load == (t == 0 || t == 6));
        CHECK(f.sample == (t == 5 || t == 11));
        CHECK(f.compare == (t == 1 || t == 5 || t == 9));
    }
}

// V03: 0.1 us/tick, 100 kHz. Each write runs against a fresh reference.
void load_boundary(Tick write_tick, Tick effective_tick) {
    Counter counter(100, 20);
    for (Tick t = 0; t <= 200; ++t) {
        const auto f = t == write_tick ? counter.step(t, 40) : counter.step(t);
        CHECK(f.load == (t == 0 || t == 100 || t == 200));
        CHECK(f.sample == f.load);
        CHECK(f.active == (t < effective_tick ? 20 : 40));
        CHECK(f.shadow == (t < write_tick ? 20 : 40));
    }
}

void rejects(auto action) {
    try { action(); }
    catch (const std::invalid_argument&) { return; }
    CHECK(false);
}

} // namespace

int main() {
    edge_trace();
    center_trace();
    load_boundary(99, 100);
    load_boundary(100, 200);
    load_boundary(101, 200);

    rejects([] { Counter(0, 0); });
    rejects([] { Counter(4, 4); });
    rejects([] { Counter(4, 1, 4); });
    rejects([] { Counter(5, 1, 0, CounterAlignment::center); });
    Counter counter(1, 0);
    rejects([&] { counter.step(1); });
    CHECK(counter.step(0).compare);
    rejects([&] { counter.step(0); });
    rejects([&] { counter.step(2); });
    rejects([&] { counter.step(1, 1); });
    CHECK(counter.step(1).load);
}
