#include "check.hpp"
#include <ddea/control/clock.hpp>

#include <algorithm>
#include <limits>
#include <vector>

using namespace ddea::control;

namespace {

template<class Error>
void expect_error(auto operation, const std::string& detail = {}) {
    try {
        operation();
    } catch (const Error& error) {
        CHECK(std::string(error.what()).find(detail) != std::string::npos);
        return;
    }
    CHECK(false);
}

void periodic() {
    const PeriodicClock clock(10, 3);
    CHECK(clock.period() == 10);
    CHECK(clock.at(0) == 3);
    CHECK(clock.at(1'000'000'000'000'001) == 10'000'000'000'000'013);
    CHECK(clock.at(1) == 13);
    constexpr auto max = std::numeric_limits<Tick>::max();
    CHECK(PeriodicClock(1).at(max) == max);
    CHECK(PeriodicClock(2, 1).at(max / 2) == max);
    expect_error<std::invalid_argument>([] { PeriodicClock(0); });
    expect_error<std::overflow_error>([&] { PeriodicClock(2).at(max / 2 + 1); });
    expect_error<std::overflow_error>([&] { PeriodicClock(1, 1).at(max); });
}

void replay_order() {
    const std::vector<Event> expected{
        {3, 2, 1, "b", 7}, {4, 0, 1, "b", 7}, {4, 1, 0, "b", 7},
        {4, 1, 1, "a", 7}, {4, 1, 1, "b", 0}, {4, 1, 1, "b", 1},
    };
    std::vector<Event> events(expected.rbegin(), expected.rend());
    std::sort(events.begin(), events.end());
    CHECK(events == expected);
}

void edges() {
    EdgeTrigger rising("u/pi/gate", Edge::rising, false);
    CHECK(!rising.sample(0, false));
    const auto first = rising.sample(3, true, 1, 2);
    CHECK(first && first->direction == Edge::rising);
    CHECK(first->event == Event{3, 1, 2, "u/pi/gate", 0});
    expect_error<std::invalid_argument>([&] { rising.sample(3, false, 0); }, "backwards");
    CHECK(!rising.sample(4, true));
    CHECK(!rising.sample(5, false));
    expect_error<std::invalid_argument>([&] { rising.sample(4, true); }, "backwards");
    const auto next = rising.sample(14, true);
    CHECK(next && next->event.sequence == 1);
    TriggerHistory history;
    CHECK(history.accept(first->event, 0) == 0);
    CHECK(history.accept(next->event, 0) == 11);

    EdgeTrigger falling("fall", Edge::falling, false);
    CHECK(!falling.sample(1, true));
    const auto fall = falling.sample(2, false);
    CHECK(fall && fall->direction == Edge::falling && fall->event.sequence == 0);

    EdgeTrigger both("both", Edge::both, true);
    const auto low = both.sample(7, false);
    const auto high = both.sample(7, true, 1);
    CHECK(low && low->direction == Edge::falling && low->event.sequence == 0);
    CHECK(high && high->direction == Edge::rising && high->event.sequence == 1);
}

void history() {
    TriggerHistory history;
    const auto reject = [&](Event event, const std::string& detail) {
        expect_error<std::invalid_argument>([&] { history.accept(event, 10); }, detail);
    };
    reject({3, 0, 0, "a", 1}, "missing sequence 0");
    CHECK(history.accept({3, 2, 0, "a", 0}, 10) == 10);
    CHECK(history.accept({4, 0, 0, "b", 0}, 0) == 0);
    reject({5, 0, 0, "a", 0}, "duplicate");
    reject({6, 0, 0, "a", 2}, "missing sequence 1");
    reject({2, 3, 0, "a", 1}, "backwards");
    reject({3, 1, 0, "a", 1}, "backwards");
    CHECK(history.accept({13, 0, 0, "a", 1}, 10) == 10);
    CHECK(history.accept({13, 1, 0, "a", 2}, 10) == 0);
    CHECK(history.accept({14, 0, 0, "b", 1}, 0) == 10);
}

} // namespace

int main() {
    periodic();
    replay_order();
    edges();
    history();
}
