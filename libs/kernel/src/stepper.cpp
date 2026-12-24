#include <ddea/kernel/stepper.hpp>
#include "constraints.hpp"

#include <algorithm>
#include <cmath>
#include <limits>
#include <numbers>
#include <sstream>
#include <stdexcept>
#include <utility>

namespace ddea::kernel {
namespace {

using Eigen::MatrixXd;
using Eigen::VectorXd;

constexpr double gamma = 2 - std::numbers::sqrt2;
constexpr double beta = 1 / (gamma * (2 - gamma));

void validate(const CircuitPlan& plan, const State& start, double h) {
    if (start.x.size() == 0 || start.x.size() != plan.G().rows() ||
        !start.x.allFinite() || !std::isfinite(start.time))
        throw std::invalid_argument("TR-BDF2: invalid state size, values or time");
    if (!(h > 0) || !std::isfinite(start.time + h))
        throw std::invalid_argument("TR-BDF2: invalid step or endpoint");
}

struct Segment {
    const CircuitPlan& plan;
    LinearSolver& solver;
    FactorKey key;
    const MatrixXd& projection;

    void check(const State& state, const VectorXd& rhs) const {
        if (projection.rows() == 0) return;
        // Check KCL/KVL independently of the small h multiplying G in the LU.
        // Projection sums the KCL rows of each floating capacitor island.
        const VectorXd residual = projection * (plan.G() * state.x - rhs);
        const VectorXd scale = projection * (plan.G().cwiseAbs() * state.x.cwiseAbs() + rhs.cwiseAbs());
        for (Eigen::Index i = 0; i < residual.size(); ++i) {
            const double error = std::abs(residual[i]) / (1 + scale[i]);
            if (std::isfinite(scale[i]) && error <= 1e-11) continue;
            std::ostringstream message;
            message << "algebraic residual " << error << " at t=" << state.time << ", equation rows:";
            for (Eigen::Index j = 0; j < projection.cols(); ++j) {
                if (projection(i, j) != 0) message << ' ' << j << ':' << plan.rows()[j].name;
            }
            throw std::runtime_error(message.str());
        }
    }

    FixedStep advance(const State& start, double h, double end) const {
        const double stage = start.time + gamma * h;
        const double ah = (gamma / 2) * h;
        if (!(start.time < stage && stage < end && ah > 0))
            throw std::runtime_error("TR-BDF2: step too small to resolve distinct stages");

        const VectorXd b0 = plan.rhs(start.time);
        check(start, b0);
        FactorKey actual = key;
        actual.method = FactorKey::Method::TrBdf2;
        actual.step = h;
        const MatrixXd matrix = plan.E() + ah * plan.G();
        const VectorXd bg = plan.rhs(stage);
        const VectorXd tr = plan.E() * start.x + ah * (b0 - plan.G() * start.x + bg);
        State intermediate{stage, solver.solve(matrix, tr, actual).x};
        check(intermediate, bg);

        const VectorXd b1 = plan.rhs(end);
        const VectorXd bdf = plan.E() * (intermediate.x + (beta - 1) * (intermediate.x - start.x)) + ah * b1;
        State result{end, solver.solve(matrix, bdf, actual).x};
        check(result, b1);
        return {std::move(intermediate), std::move(result)};
    }
};

double wrms(const MatrixXd& storage, const std::vector<Quantity>& units,
            const State& start, const Trial& trial, const StepOptions& options) {
    if (storage.rows() == 0) return 0;
    const VectorXd previous = storage * start.x;
    const VectorXd candidate = storage * trial.second_half.end.x;
    const VectorXd difference = storage * (trial.second_half.end.x - trial.full.end.x);
    double norm = 0;
    for (Eigen::Index i = 0; i < storage.rows(); ++i) {
        const double atol = units[i] == Quantity::Voltage ? options.voltage_atol : options.current_atol;
        const double scale = atol + options.rtol * std::max(std::abs(previous[i]), std::abs(candidate[i]));
        if (!std::isfinite(scale) || !std::isfinite(difference[i]))
            throw std::runtime_error("non-finite storage error or tolerance");
        norm = std::hypot(norm, (difference[i] / 3) / scale);
    }
    return norm / std::sqrt(static_cast<double>(storage.rows()));
}

[[noreturn]] void failed(double time, const Trial& trial, const char* reason) {
    std::ostringstream message;
    message << "TR-BDF2: " << reason << ", start=" << time << ", h=" << trial.step
            << ", retries=" << trial.retries << ", WRMS=" << trial.error;
    throw std::runtime_error(message.str());
}

} // namespace

Stepper::Stepper(const CircuitPlan& plan, LinearSolver& solver, FactorKey key)
    : plan_(plan), solver_(solver), key_(key) {
    detail::Constraints constraints(plan);
    algebraic_ = std::move(constraints.algebraic);
    storage_ = std::move(constraints.storage);
    storage_units_ = std::move(constraints.units);
}

FixedStep Stepper::fixed(const State& start, double h) const {
    validate(plan_, start, h);
    return Segment{plan_, solver_, key_, algebraic_}.advance(start, h, start.time + h);
}

Trial Stepper::trial(const State& start, double max_step, StepOptions options) const {
    validate(plan_, start, max_step);
    const auto positive = [](double x) { return std::isfinite(x) && x > 0; };
    if (!std::isfinite(options.rtol) || options.rtol < 0 || !positive(options.voltage_atol) ||
        !positive(options.current_atol) || !positive(options.min_step))
        throw std::invalid_argument("TR-BDF2: invalid tolerances or minimum step");

    const Segment segment{plan_, solver_, key_, algebraic_};
    Trial trial;
    trial.step = max_step;
    if (max_step < options.min_step) failed(start.time, trial, "below minimum step");
    for (;;) {
        const double h = trial.step;
        // Pin both paths to the same endpoint. (t + h/2) + h/2 could sample
        // beyond a scheduled boundary by one ulp, even with identical LU keys.
        const double end = start.time + h;
        try {
            trial.full = segment.advance(start, h, end);
            trial.first_half = segment.advance(start, h / 2, start.time + h / 2);
            trial.second_half = segment.advance(trial.first_half.end, h / 2, end);
            trial.error = wrms(storage_, storage_units_, start, trial, options);
        } catch (const std::runtime_error& error) {
            failed(start.time, trial, error.what());
        }

        // The local error is O(h^3). Limit changes for the next smooth segment.
        const double factor = trial.error == 0 ? 5 : std::clamp(0.9 / std::cbrt(trial.error), 0.2, 5.0);
        if (trial.error <= 1) {
            trial.suggested_step = std::clamp(h * factor, options.min_step, std::numeric_limits<double>::max());
            return trial;
        }
        if (trial.retries == options.max_retries) failed(start.time, trial, "retry limit");
        const double next = h * factor;
        if (next < options.min_step) failed(start.time, trial, "retry below minimum step");
        if (!(next < h)) failed(start.time, trial, "cannot reduce step");
        trial.step = next;
        ++trial.retries;
    }
}

} // namespace ddea::kernel
