#include <ddea/kernel/solver.hpp>

#include "check.hpp"

#include <cmath>
#include <limits>
#include <stdexcept>
#include <string>

namespace {

using ddea::kernel::FactorKey;
using ddea::kernel::LinearSolver;
using Eigen::MatrixXd;
using Eigen::VectorXd;

void hand_calculation() {
    LinearSolver solver;
    MatrixXd a(2, 2);
    a << 0, 2, 3, 1; // requires row interchange
    const auto result = solver.solve(a, Eigen::Vector2d(-4, 10));
    CHECK(result.x.isApprox(Eigen::Vector2d(4, -2), 1e-14));
    CHECK(result.backward_error >= 0 && result.backward_error < 1e-15);
    CHECK(result.rcond > 0.1 && result.rcond <= 1);
    CHECK(std::abs(result.min_abs_pivot - 1) < 1e-14);

    const auto zero = solver.solve(a, VectorXd::Zero(2));
    CHECK(zero.x.isZero() && zero.backward_error == 0);
    CHECK(solver.stats().requests == 2 && solver.stats().hits == 1);
    CHECK(solver.stats().factorizations == 1 && solver.stats().invalidations == 0);
}

void equilibration() {
    LinearSolver solver;
    MatrixXd a(2, 2);
    a << 1e-15, 1e-6, 2e3, -1e12;
    const Eigen::Vector2d b(3e-6, 0);
    const auto result = solver.solve(a, b);
    CHECK(std::abs(result.x[0] / 1e9 - 1) < 1e-14);
    CHECK(std::abs(result.x[1] - 2) < 1e-14);
    const MatrixXd scaled = result.row_scale.asDiagonal() * a * result.column_scale.asDiagonal();
    MatrixXd expected(2, 2);
    expected << 0.5, 1, 1, -1;
    CHECK(scaled.isApprox(expected, 1e-14));
    CHECK(result.rcond > 0.1);
    const double residual = (a * result.x - b).lpNorm<Eigen::Infinity>();
    const double denominator = (1e12 + 2e3) * std::abs(result.x[0]) + 3e-6;
    CHECK(std::abs(result.backward_error - residual / denominator) < 1e-28);
}

std::string numerical_failure(LinearSolver& solver, const MatrixXd& a, const VectorXd& b) {
    try {
        solver.solve(a, b);
    } catch (const std::runtime_error& error) {
        return error.what();
    }
    throw std::logic_error("expected numerical failure");
}

void diagnostics_and_rebuild() {
    LinearSolver solver;
    const VectorXd b = VectorXd::Ones(2);
    MatrixXd a(2, 2);
    a << 0, 0, 1, 1;
    const auto singular = numerical_failure(solver, a, b);
    CHECK(singular.find("equation row 0") != std::string::npos); // before pivoting
    CHECK(singular.find("pivot") != std::string::npos);
    CHECK(solver.stats().factorizations == 2 && solver.stats().requests == 1);

    a << 1, 1, 1, 1 + 1e-14;
    const auto ill = numerical_failure(solver, a, b);
    CHECK(ill.find("equation row 1") != std::string::npos);
    CHECK(ill.find("rcond") != std::string::npos);
    CHECK(solver.stats().factorizations == 4 && solver.stats().hits == 0);

    // Bad RHS scaling on a cache hit forces eviction and exactly one fresh LU.
    a << 1e-300, 0, 0, 1;
    solver.solve(a, b);
    const auto overflow = numerical_failure(solver, a, Eigen::Vector2d(1e300, 1));
    CHECK(overflow.find("equation row 0") != std::string::npos);
    CHECK(solver.stats().hits == 1 && solver.stats().invalidations == 1);
    CHECK(solver.stats().factorizations == 6);
    solver.solve(a, b);
    CHECK(solver.stats().factorizations == 7);
}

void invalid_inputs() {
    LinearSolver solver;
    const auto rejected = [&](const MatrixXd& a, const VectorXd& b, FactorKey key = {}) {
        try {
            solver.solve(a, b, key);
        } catch (const std::invalid_argument&) {
            return true;
        }
        return false;
    };
    const MatrixXd a = MatrixXd::Identity(2, 2);
    const VectorXd b = VectorXd::Ones(2);
    CHECK(rejected(MatrixXd(), VectorXd()));
    CHECK(rejected(MatrixXd::Zero(2, 3), b));
    CHECK(rejected(a, VectorXd::Zero(1)));
    CHECK(rejected(MatrixXd::Constant(2, 2, std::numeric_limits<double>::quiet_NaN()), b));
    CHECK(rejected(a, VectorXd::Constant(2, std::numeric_limits<double>::infinity())));
    CHECK(rejected(a, b, {.method = FactorKey::Method::TrBdf2, .step = 0}));
    CHECK(rejected(a, b, {.step = std::numeric_limits<double>::quiet_NaN()}));
    CHECK(solver.stats().requests == 0 && solver.stats().factorizations == 0);
}

void exact_matrix_and_key() {
    LinearSolver solver(8);
    MatrixXd a = MatrixXd::Identity(2, 2);
    const VectorXd b = VectorXd::Ones(2);
    FactorKey key{1, 2, 3, FactorKey::Method::TrBdf2, 0.1};
    solver.solve(a, b, key);
    a(0, 0) = 2;
    CHECK(solver.solve(a, b, key).x[0] == 0.5);
    a(0, 0) = std::nextafter(2.0, 3.0); // approximate equality would allow a wrong hit
    solver.solve(a, b, key);
    CHECK(solver.stats().invalidations == 2);
    key.step = std::nextafter(key.step, 0.0);
    solver.solve(a, b, key);
    ++key.mode;
    solver.solve(a, b, key);
    ++key.coefficients;
    solver.solve(a, b, key);
    key.method = FactorKey::Method::Static;
    solver.solve(a, b, key);
    ++key.layout;
    solver.solve(a, b, key);
    solver.solve(MatrixXd::Identity(1, 1), VectorXd::Ones(1), key);
    CHECK(solver.stats().requests == 9 && solver.stats().factorizations == 9);
    CHECK(solver.stats().hits == 0);
}

void bounded_and_disabled_cache() {
    LinearSolver cached(2), baseline(0);
    // Touch full before inserting the event step: it must evict half, not full.
    for (double step : {1.0, 0.5, 1.0, 0.2, 1.0, 0.5}) {
        const FactorKey key{1, 0, 0, FactorKey::Method::TrBdf2, step};
        MatrixXd a(2, 2);
        a << 1, step, -step, 1;
        const Eigen::Vector2d b(1, -step);
        const auto actual = cached.solve(a, b, key);
        const auto reference = baseline.solve(a, b, key);
        CHECK(actual.x.isApprox(Eigen::Vector2d(1, 0), 1e-14));
        CHECK(actual.x == reference.x);
    }
    CHECK(cached.stats().hits == 2 && cached.stats().factorizations == 4);
    CHECK(cached.stats().invalidations == 2);
    CHECK(baseline.stats().hits == 0 && baseline.stats().invalidations == 0);
    CHECK(baseline.stats().requests == 6 && baseline.stats().factorizations == 6);
}

} // namespace

int main() {
    hand_calculation();
    equilibration();
    diagnostics_and_rebuild();
    invalid_inputs();
    exact_matrix_and_key();
    bounded_and_disabled_cache();
}
