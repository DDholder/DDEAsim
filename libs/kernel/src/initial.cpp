#include <ddea/kernel/initial.hpp>
#include <ddea/kernel/solver.hpp>
#include "constraints.hpp"

#include <Eigen/LU>
#include <algorithm>
#include <cmath>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <utility>

namespace ddea::kernel {
namespace {

using Eigen::Index;
using Eigen::MatrixXd;
using Eigen::VectorXd;
using Labels = std::vector<std::string>;

std::string describe(const Row& row) {
    std::string result = row.name + "[";
    for (const auto& id : row.elements) result += id + " ";
    return result + "]";
}

// Full pivoting handles redundant but compatible constraints. The final block
// of columns, if present, represents derivatives which need not be unique.
std::optional<VectorXd> constrained(MatrixXd a, VectorXd b, const Labels& labels, Index n) {
    if (n == 0) throw std::invalid_argument("empty circuit");
    if (!a.allFinite() || !b.allFinite()) throw std::runtime_error("non-finite initial equations");
    for (Index i = 0; i < a.rows(); ++i) {
        const double scale = a.row(i).cwiseAbs().maxCoeff();
        if (scale > 0) {
            a.row(i) /= scale;
            b[i] /= scale;
        }
    }
    VectorXd scales = a.cwiseAbs().colwise().maxCoeff().transpose();
    for (Index j = 0; j < a.cols(); ++j) {
        if (scales[j] == 0) scales[j] = 1;
        a.col(j) /= scales[j];
    }

    const Eigen::FullPivLU<MatrixXd> lu(a);
    const VectorXd y = lu.solve(b);
    const VectorXd residual = a * y - b;
    const VectorXd magnitude = a.cwiseAbs() * y.cwiseAbs() + b.cwiseAbs();
    if (!residual.allFinite() || !magnitude.allFinite())
        throw std::runtime_error("non-finite initial residual");
    Index worst;
    const double error = (residual.cwiseAbs().array() / (1 + magnitude.array())).maxCoeff(&worst);
    if (error > 1e-11) {
        // A left null vector with nonzero dot product against b identifies
        // dependent equations whose requested values contradict each other.
        std::ostringstream msg;
        msg << "inconsistent initial constraints, scaled residual " << error << ": " << labels[worst];
        if (lu.rank() < a.rows()) {
            const MatrixXd dependencies = a.transpose().fullPivLu().kernel();
            Index conflict;
            (dependencies.transpose() * b).cwiseAbs().maxCoeff(&conflict);
            for (Index i = 0; i < a.rows(); ++i) {
                if (i != worst && dependencies(i, conflict) != 0) msg << " vs " << labels[i];
            }
        }
        throw std::runtime_error(msg.str());
    }
    const Index derivative_rank = a.cols() == n ? 0 : a.rightCols(a.cols() - n).fullPivLu().rank();
    if (lu.rank() < n + derivative_rank) return std::nullopt;
    const VectorXd x = y.head(n).cwiseQuotient(scales.head(n));
    if (!x.allFinite()) throw std::runtime_error("non-finite initial state");
    return x;
}

[[noreturn]] void singular(const CircuitPlan& plan, const MatrixXd& a) {
    const MatrixXd free_modes = a.fullPivLu().kernel();
    std::string message = "floating or underdetermined initial state (check source loops and cutsets):";
    for (Index i = 0; i < plan.G().rows(); ++i) {
        if (!free_modes.row(i).isZero()) message += " " + describe(plan.rows()[i]);
    }
    throw std::runtime_error(message);
}

void validate_state(const CircuitPlan& plan, const State& state) {
    if (state.x.size() != plan.G().rows() || !state.x.allFinite() || !std::isfinite(state.time))
        throw std::invalid_argument("invalid snapshot size or values");
    const detail::Constraints c(plan);
    const VectorXd stored = c.storage * state.x;
    std::map<std::string, double> values;
    for (Index i = 0; i < stored.size(); ++i) values.emplace(c.ids[i], stored[i]);
    const State expected = from_storage(plan, values, state.time);
    for (Index i = 0; i < state.x.size(); ++i) {
        if (std::abs(expected.x[i] - state.x[i]) > 1e-10 * (1 + std::abs(expected.x[i])))
            throw std::invalid_argument("inconsistent snapshot: " + describe(plan.rows()[i]));
    }
}

} // namespace

State operating_point(const CircuitPlan& plan, double time) {
    const auto b = plan.rhs(time);
    try {
        return {time, LinearSolver(0).solve(plan.G(), b).x};
    } catch (const std::runtime_error&) {
        Labels labels;
        for (const auto& row : plan.rows()) labels.push_back(describe(row));
        // Diagnose a rank failure; never override the solver's quality gate.
        if (!constrained(plan.G(), b, labels, b.size())) singular(plan, plan.G());
        throw;
    }
}

State from_storage(const CircuitPlan& plan, const std::map<std::string, double>& values, double time) {
    const detail::Constraints c(plan);
    const auto b = plan.rhs(time);
    const Index n = b.size(), k = c.algebraic.rows(), s = c.storage.rows();
    const MatrixXd algebraic = c.algebraic * plan.G();
    MatrixXd a(k + s, n);
    a.topRows(k) = algebraic;
    a.bottomRows(s) = c.storage;
    VectorXd rhs(k + s);
    rhs.head(k) = c.algebraic * b;
    Labels labels(k);
    for (Index i = 0; i < k; ++i) {
        for (Index j = 0; j < n; ++j) {
            if (c.algebraic(i, j) != 0) labels[i] += describe(plan.rows()[j]);
        }
    }
    for (Index i = 0; i < s; ++i) {
        const auto it = values.find(c.ids[i]);
        if (it == values.end() || !std::isfinite(it->second))
            throw std::invalid_argument("missing or invalid initial value: " + c.ids[i]);
        rhs[k + i] = it->second;
        labels.push_back(c.ids[i]);
    }
    if (values.size() != c.ids.size()) {
        for (const auto& [id, value] : values) {
            if (std::find(c.ids.begin(), c.ids.end(), id) == c.ids.end())
                throw std::invalid_argument("unexpected initial value: " + id);
        }
    }
    if (auto x = constrained(a, rhs, labels, n)) return {time, std::move(*x)};

    // A voltage source across C or current source in series with L can fix a
    // storage variable without fixing its conjugate current/voltage. Enforce
    // G*x + E*x' = b and differentiate only the algebraic constraints once.
    // Do not assume zero slope for an arbitrary time-dependent excitation.
    for (const auto& e : plan.elements()) {
        if (e.signal) throw std::runtime_error("source derivative required: " + e.id);
    }
    MatrixXd extended = MatrixXd::Zero(n + k + s, 2 * n);
    extended.topLeftCorner(n, n) = plan.G();
    extended.topRightCorner(n, n) = plan.E();
    extended.block(n, n, k, n) = algebraic;
    extended.bottomLeftCorner(s, n) = c.storage;
    VectorXd target = VectorXd::Zero(extended.rows());
    target.head(n) = b;
    target.tail(s) = rhs.tail(s);
    Labels extended_labels;
    for (const auto& row : plan.rows()) extended_labels.push_back(describe(row));
    extended_labels.insert(extended_labels.end(), labels.begin(), labels.end());
    if (auto x = constrained(extended, target, extended_labels, n)) return {time, std::move(*x)};
    singular(plan, a);
}

Snapshot::Snapshot(const CircuitPlan& plan, State state)
    : identity_(plan.identity_), state_(std::move(state)) {
    validate_state(plan, state_);
}

State Snapshot::restore(const CircuitPlan& plan) const {
    if (identity_ != plan.identity_) throw std::invalid_argument("snapshot plan mismatch");
    validate_state(plan, state_);
    return state_;
}

} // namespace ddea::kernel
