#include <ddea/control/pwm.hpp>

#include "check.hpp"

using namespace ddea::control;

namespace {

void compare_counter(CounterAlignment alignment, Tick write_tick, Tick effective_tick) {
    Counter reference(100, 20, 0, alignment);
    Pwm pwm({100, 20, 0, alignment});
    for (Tick t = 0; t <= 200; ++t) {
        std::optional<Tick> write;
        if (t == write_tick) write = 40;
        const auto r = reference.step(t, write);
        const auto f = pwm.step(t, write);
        CHECK(f.tick == t && f.count == r.count && f.down == r.down);
        CHECK(f.load == r.load && f.compare == r.compare);
        CHECK(f.active == r.active && f.shadow == r.shadow);
        CHECK(f.active == (t < effective_tick ? 20 : 40));
        CHECK(f.high != f.low);
        if (f.compare) CHECK(f.high == f.down);
    }
}

void peak_reload() {
    Pwm pwm({8, 2, 0, CounterAlignment::center, PwmLoad::peak});
    constexpr Tick counts[] = {0, 1, 2, 3, 3, 2, 1, 0, 1, 2, 3};
    for (Tick t = 0; t <= 10; ++t) {
        const auto f = t == 3 ? pwm.step(t, 1, false, 6) :
                       t == 4 ? pwm.step(t, 3) : pwm.step(t);
        CHECK(f.count == counts[t]);
        CHECK(f.load == (t == 4 || t == 10));
        CHECK(f.active == (t < 4 ? 2 : t < 10 ? 1 : 3));
        CHECK(f.high == (t < 2 || t == 6 || t == 7 || t == 10));
    }
}

void replace_period() {
    // A period write coincident with zero cannot change that cycle. Once
    // loaded, the old zero at tick 12 must not re-arm the high side.
    Pwm edge({4, 2, 0});
    for (Tick t = 0; t <= 13; ++t) {
        const auto f = t == 4 ? edge.step(t, 3, false, 5) : edge.step(t);
        CHECK(f.load == (t == 0 || t == 4 || t == 8 || t == 13));
        CHECK(f.period == (t < 8 ? 4 : 5));
        CHECK(f.compare == (t == 2 || t == 6 || t == 11));
        CHECK(f.high == (t < 2 || t == 4 || t == 5 || (t >= 8 && t < 11) || t == 13));
    }

    // The old down-match requests high at tick 5, due at 8. A new timer
    // version at 8 invalidates that turn-on despite unchanged polarity.
    Pwm pwm({8, 3, 3, CounterAlignment::center});
    for (Tick t = 0; t <= 20; ++t) {
        const auto f = t == 7 ? pwm.step(t, 5, false, 12) : pwm.step(t);
        CHECK(f.version == (t < 8 ? 0 : 1));
        CHECK(f.period == (t < 8 ? 8 : 12));
        CHECK(f.shadow_period == (t < 7 ? 8 : 12));
        CHECK(f.load == (t == 0 || t == 8 || t == 20));
        CHECK(f.compare == (t == 3 || t == 5 || t == 13 || t == 15));
        CHECK(f.high == ((t >= 11 && t < 13) || t >= 18));
        CHECK(!f.low); // Both low windows are shorter than the dead time.
    }
}

void fault_priority() {
    Pwm pwm({12, 6, 2});
    for (Tick t = 0; t <= 14; ++t) {
        const bool fault = t == 2 || t == 9;
        const auto f = pwm.step(t, std::nullopt, fault);
        CHECK(f.blocked == fault);
        CHECK(f.high == (t == 5 || t == 14));
        CHECK(f.low == (t == 8)); // Trip while on; recovery canceled by wrap.
    }

    Pwm latched({10, 8, 1, CounterAlignment::edge, PwmLoad::zero, true});
    CHECK(latched.step(0, 3, true, std::nullopt, true).blocked);
    CHECK(latched.step(1).blocked);
    const auto clear = latched.step(2, std::nullopt, false, std::nullopt, true);
    CHECK(!clear.blocked && !clear.high && !clear.low && clear.shadow == 3);
    CHECK(latched.step(3).high);
}

void no_overlap() {
    for (Tick dead = 0; dead <= 8; ++dead) {
        Pwm pwm({8, 2, dead, CounterAlignment::center, PwmLoad::zero_and_peak});
        std::optional<Tick> last_high, last_low;
        for (Tick t = 0; t < 200; ++t) {
            const auto f = pwm.step(t, t % 5, t % 17 == 0);
            CHECK(f.load == (t % 4 == 0));
            CHECK(!(f.high && f.low));
            CHECK(!f.blocked || (!f.high && !f.low));
            if (f.high) {
                CHECK(!last_low || t - *last_low > dead);
                last_high = t;
            }
            if (f.low) {
                CHECK(!last_high || t - *last_high > dead);
                last_low = t;
            }
        }
    }
}

void rejects(auto action) {
    try { action(); }
    catch (const std::invalid_argument&) { return; }
    CHECK(false);
}

} // namespace

int main() {
    for (auto alignment : {CounterAlignment::edge, CounterAlignment::center}) {
        compare_counter(alignment, 99, 100);
        compare_counter(alignment, 100, 200);
        compare_counter(alignment, 101, 200);
    }
    peak_reload();
    replace_period();
    fault_priority();
    no_overlap();
    rejects([] { Pwm({0, 0, 0}); });
    rejects([] { Pwm({4, 1, 0, static_cast<CounterAlignment>(2)}); });
    rejects([] { Pwm({4, 1, 0, CounterAlignment::center, static_cast<PwmLoad>(3)}); });
    rejects([] { Pwm({4, 4, 0}); });
    rejects([] { Pwm({4, 1, 0, CounterAlignment::edge, PwmLoad::peak}); });
    Pwm pwm({8, 4, 0, CounterAlignment::center});
    rejects([&] { pwm.step(1); });
    rejects([&] { pwm.step(0, 1, false, 7); });
    rejects([&] { pwm.step(0, std::nullopt, false, 6); });
    CHECK(pwm.step(0, 3, false, 6).high);
    rejects([&] { pwm.step(0); });
}
