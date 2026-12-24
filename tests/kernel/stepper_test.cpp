#include <ddea/kernel/stepper.hpp>

#include "check.hpp"

#include <cmath>
#include <limits>
#include <numbers>
#include <stdexcept>
#include <string>
#include <vector>

namespace {

using namespace ddea::kernel;
using Eigen::VectorXd;

template<class Exception, class F>
std::string failure(F action) {
    try {
        action();
    } catch (const Exception& error) {
        return error.what();
    }
    throw std::logic_error("expected step failure");
}

void stages_and_source_samples() {
    std::vector<double> times;
    Element source{Kind::Current, "I", "0", "a", 0};
    source.signal = [&](double time) {
        times.push_back(time);
        return time * time;
    };
    CircuitPlan plan({{Kind::R, "R", "a", "0", 0.5}, {Kind::C, "C", "a", "0", 2}, source});
    const State start{0.5, VectorXd::Constant(1, 1.5)};
    constexpr double h = 0.25, g = 2 - std::numbers::sqrt2, ah = g * h / 2;
    constexpr double beta = 1 / (g * (2 - g));
    const double tg = start.time + g * h, t1 = start.time + h;
    const double xg = ((2 - 2 * ah) * 1.5 + ah * (0.25 + tg * tg)) / (2 + 2 * ah);
    const double x1 = (2 * (beta * xg + (1 - beta) * 1.5) + ah * t1 * t1) / (2 + 2 * ah);

    LinearSolver solver;
    Stepper stepper(plan, solver, {1, 2, 3, FactorKey::Method::Static, 42});
    const auto result = stepper.fixed(start, h);
    CHECK((times == std::vector<double>{start.time, tg, t1}));
    CHECK(result.stage.time == tg && result.end.time == t1);
    CHECK(std::abs(result.stage.x[0] - xg) < 1e-14);
    CHECK(std::abs(result.end.x[0] - x1) < 1e-14);
    CHECK(start.time == 0.5 && start.x[0] == 1.5);
    // The caller's stale method and nominal step must not enter the LU key.
    solver.solve(plan.E() + ah * plan.G(), VectorXd::Ones(1), {1, 2, 3, FactorKey::Method::TrBdf2, h});
    CHECK(solver.stats().factorizations == 1 && solver.stats().hits == 2);
}

void wrms_in_physical_units() {
    // Large common mode on a floating capacitor; only V(a)-V(b) and I(L)
    // enter WRMS, not either node separately or the voltage source current.
    CircuitPlan plan({{Kind::C, "C", "a", "b", 1}, {Kind::R, "R", "a", "b", 1},
                      {Kind::Voltage, "V", "b", "0", 100}, {Kind::L, "L", "c", "0", 1},
                      {Kind::R, "R2", "c", "0", 2}, {Kind::Current, "I", "0", "c", 3}});
    LinearSolver solver;
    Stepper stepper(plan, solver);
    const auto a = plan.node("a"), b = plan.node("b"), l = plan.branch("L");
    State start{0, VectorXd::Zero(plan.G().rows())};
    start.x[a] = 101;
    start.x[b] = 100;
    start.x[plan.node("c")] = 4;
    start.x[l] = 1;
    const auto trial = stepper.trial(start, 0.25, {.rtol = 0.01, .voltage_atol = 0.02, .current_atol = 0.005});
    const auto& full = trial.full.end.x;
    const auto& fine = trial.second_half.end.x;
    CHECK(trial.retries == 0 && trial.step == 0.25 && trial.first_half.end.time == 0.125);
    CHECK(fine[a] - fine[b] < 1 && fine[l] > 1);
    const double voltage = ((fine[a] - fine[b]) - (full[a] - full[b])) / (3 * (0.02 + 0.01));
    const double current = (fine[l] - full[l]) / (3 * (0.005 + 0.01 * fine[l]));
    CHECK(std::abs(trial.error - std::hypot(voltage, current) / std::numbers::sqrt2) < 1e-12);
    CHECK(solver.stats().requests == 6 && solver.stats().factorizations == 2);

    // Neither capacitor terminal has a zero E row. Their KCL sum still must
    // vanish, even with arbitrarily loose integration tolerances.
    start.x[plan.branch("V")] = 0.1;
    const auto error = failure<std::runtime_error>([&] { stepper.trial(start, 0.25, {.rtol = 1e6}); });
    CHECK(error.find("algebraic residual") != std::string::npos);
    CHECK(error.find(":a") != std::string::npos && error.find(":b") != std::string::npos);
    CHECK(solver.stats().requests == 6);
}

void bounded_sampling() {
    // Rounding the sum of two half steps would cross the bound by one ulp.
    constexpr double h = 7 * std::numeric_limits<double>::epsilon();
    constexpr double end = 1 + h;
    CHECK((1 + h / 2) + h / 2 > end);
    Element source{Kind::Current, "I", "0", "a", 0};
    source.signal = [&](double time) {
        CHECK(time >= 1 && time <= end);
        return time;
    };
    CircuitPlan plan({source, {Kind::R, "R", "a", "0", 1}});
    LinearSolver solver;
    const auto trial = Stepper(plan, solver).trial({1, VectorXd::Ones(1)}, h);
    CHECK(trial.step == h && trial.full.end.time == end && trial.second_half.end.time == end);
    CHECK(trial.error == 0 && trial.suggested_step > h); // purely algebraic
    CHECK(std::abs(trial.second_half.end.x[0] - end) < 1e-15);
}

void retry_from_committed_state() {
    CircuitPlan plan({{Kind::C, "C", "a", "0", 1}, {Kind::R, "R", "a", "0", 1}});
    LinearSolver solver;
    Stepper stepper(plan, solver);
    State start{2, VectorXd::Ones(1)};
    const auto limit = failure<std::runtime_error>([&] {
        stepper.trial(start, 1, {.rtol = 0, .voltage_atol = 1e-14, .max_retries = 1});
    });
    CHECK(limit.find("retries=1") != std::string::npos && limit.find("WRMS=") != std::string::npos);
    CHECK(solver.stats().requests == 12 && start.time == 2 && start.x[0] == 1);
    const auto minimum = failure<std::runtime_error>([&] { stepper.trial(start, 1, {.min_step = 0.9}); });
    CHECK(minimum.find("minimum step") != std::string::npos && minimum.find("retries=0") != std::string::npos);
    CHECK(solver.stats().requests == 18);

    const auto accepted = stepper.trial(start, 1);
    CHECK(accepted.retries > 0 && accepted.step < 1 && accepted.error <= 1);
    CHECK(accepted.suggested_step > 0 && std::isfinite(accepted.suggested_step));
    CHECK(solver.stats().requests == 18 + 6 * (accepted.retries + 1));
    CHECK(start.time == 2 && start.x[0] == 1);
    LinearSolver baseline(0);
    const auto replay = Stepper(plan, baseline).trial(start, accepted.step, {.max_retries = 0});
    CHECK(replay.full.end.x == accepted.full.end.x && replay.first_half.end.x == accepted.first_half.end.x);
    CHECK(replay.second_half.end.x == accepted.second_half.end.x && replay.error == accepted.error);
    CHECK(accepted.second_half.end.time == start.time + accepted.step);
}

void invalid_inputs() {
    CircuitPlan plan({{Kind::C, "C", "a", "0", 1}});
    LinearSolver solver;
    Stepper stepper(plan, solver);
    const State start{1, VectorXd::Ones(1)};
    constexpr double inf = std::numeric_limits<double>::infinity();
    constexpr double nan = std::numeric_limits<double>::quiet_NaN();
    for (double h : {0.0, -1.0, inf, nan}) {
        failure<std::invalid_argument>([&] { stepper.fixed(start, h); });
        failure<std::invalid_argument>([&] { stepper.trial(start, h); });
    }
    failure<std::invalid_argument>([&] { stepper.fixed({0, VectorXd::Zero(2)}, 1); });
    failure<std::invalid_argument>([&] { stepper.fixed({nan, start.x}, 1); });
    failure<std::invalid_argument>([&] { stepper.fixed({0, VectorXd::Constant(1, inf)}, 1); });
    failure<std::invalid_argument>([&] { stepper.trial(start, 1, {.rtol = -1}); });
    failure<std::invalid_argument>([&] { stepper.trial(start, 1, {.voltage_atol = 0}); });
    failure<std::invalid_argument>([&] { stepper.trial(start, 1, {.current_atol = inf}); });
    failure<std::invalid_argument>([&] { stepper.trial(start, 1, {.min_step = nan}); });
    failure<std::runtime_error>([&] { stepper.trial(start, 1, {.min_step = 2}); });
    failure<std::runtime_error>([&] { stepper.fixed(start, 1e-30); });
    CHECK(solver.stats().requests == 0);
}

} // namespace

int main() {
    stages_and_source_samples();
    wrms_in_physical_units();
    bounded_sampling();
    retry_from_committed_state();
    invalid_inputs();
}
