#include "check.hpp"
#include <ddea/control/isr.hpp>

#include <cmath>
#include <limits>
#include <vector>

using namespace ddea::control;

namespace {

template<class Error = std::invalid_argument>
void rejects(auto operation) {
    try {
        operation();
    } catch (const Error&) {
        return;
    }
    CHECK(false);
}

IsrRequest adc(Tick tick, Tick sequence, double sample, Tick deadline = 100) {
    return {{tick, 0, 1, "u/isr/adc", sequence}, sample, deadline};
}

void reference_timing() {
    int calls = 0;
    Isr isr({1e-7, 100, 8}, [&](double t, double dt, double sample) {
        ++calls;
        CHECK(std::abs(t - 0.3e-6) < 1e-18);
        CHECK(std::abs(dt - 10e-6) < 1e-18);
        return sample + 1;
    });
    // Trial/aborted steps never enter the committed-tick interface.
    for (Tick i = 0; i <= 100; ++i) {
        const auto frame = i == 3 ? isr.step(i, adc(i, 0, 7)) : isr.step(i);
        CHECK(frame.tick == i && frame.started == (i == 3));
        CHECK(calls == (i >= 3));
        if (frame.started) {
            CHECK(frame.source && frame.source->event == adc(3, 0, 7).event);
            CHECK(frame.dt == 100 && frame.scheduled_write == 11 && !frame.missed_deadline);
        }
        CHECK(frame.write.has_value() == (i == 11));
        if (frame.write) CHECK(*frame.write == 8);
    }
}

void load_boundary() {
    for (Tick write : {99, 100, 101}) {
        Isr isr({1e-7, 100, write - 3}, [](double, double, double x) { return x; });
        double shadow = 0, active = 0;
        for (Tick i = 0; i <= 200; ++i) {
            if (i % 100 == 0) active = shadow;
            const auto frame = i == 3 ? isr.step(i, adc(i, 0, 42)) : isr.step(i);
            if (frame.started) CHECK(frame.missed_deadline == (write >= 100));
            if (frame.write) shadow = *frame.write;
            if (i == 100) CHECK(active == (write < 100 ? 42 : 0));
        }
        CHECK(active == 42 && isr.stats().missed_deadlines == (write >= 100));
    }
}

void busy_drop_and_retry() {
    std::vector<double> intervals;
    Isr isr({0.5, 0, 3}, [&](double, double dt, double x) {
        intervals.push_back(dt);
        return x;
    });
    rejects([&] { isr.step(1, adc(1, 0, 1)); });
    rejects([&] { isr.step(0, adc(1, 0, 1)); });
    rejects([&] { isr.step(0, adc(0, 1, 1)); });
    CHECK(intervals.empty());
    CHECK(isr.step(0, adc(0, 0, 1)).started);
    rejects([&] { isr.step(0, adc(0, 0, 1)); });
    rejects([&] { isr.step(1, adc(1, 0, 2)); });
    CHECK(!isr.step(1, adc(1, 1, 2)).started);
    CHECK(!isr.step(2, adc(2, 2, 3)).started);
    rejects([&] { isr.step(3, adc(3, 4, 4)); });
    const auto next = isr.step(3, adc(3, 3, 4));
    CHECK(next.started && next.write == 1 && next.dt == 3);
    CHECK(isr.stats().started == 2 && isr.stats().dropped == 2);
    CHECK(intervals == std::vector<double>{0, 1.5});
}

void busy_coalesce() {
    Isr isr({0.5, 2, 3, BusyPolicy::coalesce}, [](double t, double dt, double x) {
        CHECK(dt == (t == 0 ? 1 : 1.5));
        return x;
    });
    CHECK(isr.step(0, adc(0, 0, 10)).started);
    CHECK(!isr.step(1, adc(1, 1, 20)).started);
    CHECK(!isr.step(2, adc(2, 2, 30, 6)).started);
    const auto a = isr.step(3, adc(3, 3, 40));
    CHECK(a.write == 10 && a.started && a.source && a.source->event.tick == 2);
    CHECK(a.missed_deadline && a.scheduled_write == 6);
    isr.step(4);
    isr.step(5);
    const auto b = isr.step(6);
    CHECK(b.write == 30 && b.started && b.source && b.source->sample == 40);
    isr.step(7);
    isr.step(8);
    CHECK(isr.step(9).write == 40);
    CHECK(isr.stats().started == 3 && isr.stats().coalesced == 1);
    CHECK(isr.stats().dropped == 0 && isr.stats().missed_deadlines == 1);
}

void immediate_and_failures() {
    int calls = 0;
    auto echo = [&](double, double, double x) { ++calls; return x; };
    rejects([&] { Isr({0, 0, 0}, echo); });
    rejects([] { Isr({1, 0, 0}, {}); });
    Isr late({1, 0, std::numeric_limits<Tick>::max()}, echo);
    late.step(0);
    rejects<std::overflow_error>([&] { late.step(1, adc(1, 0, 0)); });
    Isr huge({std::numeric_limits<double>::max(), 2, 0}, echo);
    rejects<std::overflow_error>([&] { huge.step(0, adc(0, 0, 0)); });
    Isr instant({1, 0, 0}, echo);
    rejects([&] { instant.step(0, adc(0, 0, std::nan(""))); });
    CHECK(calls == 0);
    const auto now = instant.step(0, adc(0, 0, 5, 0));
    CHECK(now.started && now.write == 5 && now.missed_deadline);
    CHECK(!instant.step(1).write && calls == 1);

    for (bool throws : {false, true}) {
        Isr bad({1, 0, 0}, [&](double, double, double) {
            ++calls;
            if (throws) throw std::runtime_error("firmware error");
            return std::nan("");
        });
        const int before = calls;
        rejects<std::exception>([&] { bad.step(0, adc(0, 0, 1)); });
        rejects<std::logic_error>([&] { bad.step(0, adc(0, 0, 1)); });
        rejects<std::logic_error>([&] { bad.step(1, adc(1, 1, 1)); });
        CHECK(calls == before + 1);
    }
}

} // namespace

int main() {
    reference_timing();
    load_boundary();
    busy_drop_and_retry();
    busy_coalesce();
    immediate_and_failures();
}
