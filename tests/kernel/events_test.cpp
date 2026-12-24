#include <ddea/kernel/events.hpp>
#include <ddea/kernel/initial.hpp>
#include "check.hpp"

#include <cmath>
#include <iostream>
#include <limits>
#include <stdexcept>
#include <string>
#include <vector>

namespace {
using namespace ddea::kernel;
using Eigen::VectorXd;

template<class Error, class F>
void expect_error(F action) {
    try {
        action();
    } catch (const Error&) {
        return;
    }
    throw std::logic_error("expected event location failure");
}

void illinois() {
    const auto stiff = [](double t) {
        CHECK(t >= 0 && t <= 1);
        return std::pow(t, 30) - 0.1;
    };
    const Bracket b{0, 1, stiff(0), stiff(1)};
    CHECK(std::abs(refine_root(stiff, b) - std::pow(0.1, 1.0 / 30)) < 1e-13);
    const auto linear = [](double t) { return 120000 * (8e-6 - t); };
    const double lo = 8e-6 - 1e-14, hi = 8e-6 + 7e-14;
    CHECK(std::abs(linear(refine_root(linear, {lo, hi, linear(lo), linear(hi)}))) < 1e-11);
    CHECK(refine_root(linear, {0, 8e-6, linear(0), 0}) == 8e-6);
    expect_error<std::invalid_argument>([&] { refine_root(stiff, {0, 1, -1, -2}); });
    expect_error<std::runtime_error>([&] { refine_root(stiff, b, {.max_iterations = 1}); });
    expect_error<std::runtime_error>([&] {
        refine_root([](double) { return std::numeric_limits<double>::infinity(); }, b);
    });
}

void buck_freewheel() {
    // With the diode conducting the inductor sees a constant -12 V.
    CircuitPlan plan({{Kind::Voltage, "V", "out", "0", 12}, {Kind::L, "L", "0", "out", 100e-6}});
    const auto l = plan.branch("L");
    State start{4e-6, VectorXd::Zero(plan.G().rows())};
    start.x[plan.node("out")] = 12;
    start.x[plan.branch("V")] = start.x[l] = 0.48;
    LinearSolver solver;
    const Stepper stepper(plan, solver);
    const Indicator diode{"D", [=](const State& s) { return -s.x[l]; }, Direction::Rising};
    for (double boundary : {10e-6, 8e-6}) {
        const auto step = locate_step(stepper, start, clip_step(start.time, 7e-6, boundary), {diode});
        const auto& end = step.trial.second_half.end;
        CHECK(step.roots == std::vector<std::string>{"D"});
        CHECK(end.time <= boundary && std::abs(end.time - 8e-6) < 1e-15);
        if (boundary == 8e-6) CHECK(end.time == boundary);
        CHECK(std::abs(end.x[l]) <= 1e-11 && step.trial.error <= 1 && step.retries == 0);
        const auto replay = stepper.trial(start, step.trial.step);
        CHECK(end.x == replay.second_half.end.x && step.trial.full.end.x == replay.full.end.x);
        CHECK(start.x[l] == 0.48);
    }
    const auto bidirectional = locate_step(stepper, start, 6e-6, {});
    CHECK(bidirectional.roots.empty() && std::abs(bidirectional.trial.second_half.end.x[l] + 0.24) < 1e-11);
}

void earliest_and_release() {
    CircuitPlan plan({{Kind::R, "R", "a", "0", 1}});
    LinearSolver solver;
    const Stepper stepper(plan, solver);
    const State start{2, VectorXd::Zero(1)};
    const Indicator late{"late", [](const State& s) { return s.time - 2.7; }};
    const Indicator early{"z", [](const State& s) { return (s.time - 2.321) * (s.time - 2.32101); },
                          Direction::Falling};
    const Indicator same{"a", [](const State& s) { return s.time - 2.321; }};
    const Indicator touch{"touch", [](const State& s) { return -(s.time - 2.125) * (s.time - 2.125); }};
    const auto step = locate_step(stepper, start, 1, {late, early, same, touch});
    CHECK((step.roots == std::vector<std::string>{"a", "z"}));
    CHECK(std::abs(step.trial.second_half.end.time - 2.321) < 1e-13);
    const Indicator noise{"noise", [](const State& s) { return (s.time - 2) - 1e-16; }};
    const Indicator again{"again", [](const State& s) { return (s.time - 2) * (s.time - 2.45); }};
    const auto rearmed = locate_step(stepper, start, 1, {noise, again});
    CHECK(rearmed.roots == std::vector<std::string>{"again"});
    CHECK(std::abs(rearmed.trial.second_half.end.time - 2.45) < 1e-13);
    const auto tiny = locate_step(stepper, start, 1e-12, {noise}, {.min_step = 1e-12});
    CHECK(tiny.roots.empty() && tiny.retries == 0 && tiny.trial.step == 1e-12);
    expect_error<std::invalid_argument>([&] { locate_step(stepper, start, 1, {late, late}); });
}

void curved_state_and_residual() {
    CircuitPlan plan({{Kind::C, "C", "a", "0", 1}, {Kind::R, "R", "a", "0", 1}});
    LinearSolver solver;
    const Stepper stepper(plan, solver);
    const State start{0, VectorXd::Ones(1)};
    const StepOptions loose{.rtol = 0.1};
    // Locate a nonlinear trajectory's discrete two-half endpoint, not the
    // analytic solution or a stage/interpolated state from a longer step.
    const auto expected = stepper.trial(start, 0.3749, loose);
    const double threshold = expected.second_half.end.x[0];
    const Indicator crossing{"rc", [=](const State& s) { return threshold - s.x[0]; }};
    const auto step = locate_step(stepper, start, 1, {crossing}, loose);
    CHECK(step.roots == std::vector<std::string>{"rc"});
    CHECK(std::abs(step.trial.step - expected.step) < 1e-13);
    CHECK(std::abs(step.trial.second_half.end.x[0] - threshold) < 1e-13);

    // A discontinuity can bracket zero without ever satisfying the residual.
    const Indicator jump{"jump", [](const State& s) { return s.time < 0.45 ? -1.0 : 1.0; }};
    const auto retry = locate_step(stepper, start, 1, {jump}, loose);
    CHECK(retry.roots.empty() && retry.retries == 1 && retry.trial.step < 0.45);
    expect_error<std::runtime_error>([&] {
        locate_step(stepper, start, 1, {jump}, {.rtol = 0.1, .max_retries = 0});
    });
}

void dense_prediction() {
    // A cubic capacitor voltage is reproduced exactly. The source and its
    // branch current must instead be re-solved at the requested time.
    Element current{Kind::Current, "I", "0", "c", 0};
    current.signal = [](double t) { return 3 * t * t; };
    Element voltage{Kind::Voltage, "V", "x", "0", 0};
    voltage.signal = [](double t) { return t * t * t * t; };
    CircuitPlan plan({current, {Kind::C, "C", "c", "0", 1}, voltage, {Kind::R, "R", "x", "0", 2}});
    LinearSolver solver;
    const Stepper stepper(plan, solver);
    const auto left = from_storage(plan, {{"C", 0}}, 0);
    const auto right = from_storage(plan, {{"C", 1}}, 1);
    const auto mid = stepper.interpolate(left, right, 0.5);
    CHECK(std::abs(mid.x[plan.node("c")] - 0.125) < 1e-14);
    CHECK(mid.x[plan.node("x")] == 0.0625 && mid.x[plan.branch("V")] == -0.03125);
    expect_error<std::invalid_argument>([&] { stepper.interpolate(left, right, -1); });
    // A parallel ideal source constrains C to a quartic, not a cubic.
    CircuitPlan pinned({voltage, {Kind::C, "Cp", "x", "0", 1}});
    const Stepper constrained(pinned, solver);
    // Both v(0) and C dv/dt(0) are zero. N1 does not infer derivatives of
    // arbitrary time-dependent sources in the extended initialization path.
    const State start{0, VectorXd::Zero(pinned.G().rows())};
    const auto end = constrained.trial(start, 1).second_half.end;
    expect_error<std::runtime_error>([&] { constrained.interpolate(start, end, 0.5); });
    const Indicator event{"clamp", [&](const State& s) { return s.x[pinned.node("x")] - 0.08; }};
    const auto located = locate_step(constrained, start, 1, {event});
    CHECK(located.roots == std::vector<std::string>{"clamp"});
    CHECK(std::abs(located.trial.step - std::pow(0.08, 0.25)) < 1e-12);
}

void rejected_reintegration() {
    // A compact pulse misses all original stages, but the root lands on its
    // peak. Only the root trial detects excessive LTE and has to shrink.
    Element source{Kind::Current, "I", "0", "a", 0};
    source.signal = [](double t) {
        const double u = (t - 0.25) / 0.01;
        return std::abs(u) < 1 ? (1 - u * u) * (1 - u * u) : 0.0;
    };
    CircuitPlan plan({source, {Kind::C, "C", "a", "0", 1}});
    LinearSolver solver;
    const Stepper stepper(plan, solver);
    const State start{0, VectorXd::Zero(1)};
    const Indicator at_peak{"peak", [](const State& s) { return s.time - 0.25; }};
    CHECK(stepper.trial(start, 1).retries == 0);
    const auto cut = locate_step(stepper, start, 1, {at_peak});
    CHECK(cut.retries == 1 && cut.trial.step < 0.25 && cut.roots.empty());
    CHECK(cut.trial.error <= 1 && cut.trial.second_half.end.x[0] == 0);
    expect_error<std::runtime_error>([&] { locate_step(stepper, start, 1, {at_peak}, {.max_retries = 0}); });
    const auto smooth = locate_step(stepper, start, 0.25, {at_peak});
    CHECK(smooth.retries == 1 && smooth.trial.step < 0.25 && smooth.roots.empty());

    // A later pulse would reject the whole interval. A root before the pulse
    // must win even when no rejected macro steps are permitted.
    const Indicator before{"before", [](const State& s) { return s.time - 0.125; }};
    const StepOptions strict{.max_retries = 0};
    expect_error<std::runtime_error>([&] { stepper.trial(start, 0.25, strict); });
    const auto early = locate_step(stepper, start, 0.25, {at_peak, before}, strict);
    CHECK(early.roots == std::vector<std::string>{"before"});
    CHECK(early.trial.step == 0.125 && early.trial.error == 0 && early.retries == 0);
    const Indicator later{"later", [](const State& s) { return s.time - 0.5; }};
    const auto no_root = locate_step(stepper, start, 0.25, {later});
    CHECK(no_root.roots.empty() && no_root.retries == 1 && no_root.trial.step == smooth.trial.step);
    const auto prior = solver.stats().requests;
    expect_error<std::invalid_argument>([&] { locate_step(stepper, start, 0.25, {before}, {.rtol = -1}); });
    expect_error<std::invalid_argument>([&] {
        locate_step(stepper, start, 0.25, {before}, {.voltage_atol = 0});
    });
    CHECK(solver.stats().requests == prior);
}
} // namespace

int main() try {
    illinois();
    buck_freewheel();
    earliest_and_release();
    curved_state_and_residual();
    dense_prediction();
    rejected_reintegration();
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
