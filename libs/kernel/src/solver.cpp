#include <ddea/kernel/solver.hpp>

#include <Eigen/LU>
#include <cmath>
#include <limits>
#include <list>
#include <sstream>
#include <stdexcept>
#include <utility>

namespace ddea::kernel {
namespace {

using Eigen::Index;
using Eigen::MatrixXd;
using Eigen::VectorXd;

[[noreturn]] void fail(Index row, const char* reason, double value) {
    std::ostringstream message;
    message << "LU: equation row " << row << ": " << reason << " = " << value;
    throw std::runtime_error(message.str());
}

void validate(const MatrixXd& matrix, const VectorXd& rhs, FactorKey key) {
    if (matrix.rows() == 0 || matrix.rows() != matrix.cols() || matrix.rows() != rhs.size()) {
        throw std::invalid_argument("LU requires a nonempty square matrix and matching RHS");
    }
    if (!matrix.allFinite() || !rhs.allFinite()) {
        throw std::invalid_argument("LU requires finite coefficients and RHS");
    }
    if (!std::isfinite(key.step) || key.step < 0 ||
        (key.method == FactorKey::Method::TrBdf2 && key.step == 0) ||
        (key.method != FactorKey::Method::Static && key.method != FactorKey::Method::TrBdf2)) {
        throw std::invalid_argument("LU: invalid integration method or step");
    }
}

struct Factor {
    FactorKey key;
    MatrixXd original;
    Eigen::PartialPivLU<MatrixXd> lu;
    VectorXd rows, columns;
    double min_pivot{}, rcond{}, matrix_norm{};

    void compute(const MatrixXd& matrix) {
        // Solve (R A C)y = R b, x = C y. Clamp before reciprocating so
        // subnormal coefficients and empty rows/columns cannot create infinities.
        constexpr double floor = std::numeric_limits<double>::min();
        rows = matrix.cwiseAbs().rowwise().maxCoeff().cwiseMax(floor).cwiseInverse();
        MatrixXd scaled = rows.asDiagonal() * matrix;
        columns = scaled.cwiseAbs().colwise().maxCoeff().transpose().cwiseMax(floor).cwiseInverse();
        scaled.array().rowwise() *= columns.transpose().array();
        lu.compute(scaled);

        Index pivot;
        min_pivot = lu.matrixLU().diagonal().cwiseAbs().minCoeff(&pivot);
        // P maps input equations to the rows of LU; report the original row.
        Index row = 0;
        while (lu.permutationP().indices()[row] != pivot) {
            ++row;
        }
        const double roundoff = static_cast<double>(matrix.rows()) * std::numeric_limits<double>::epsilon();
        if (!lu.matrixLU().allFinite() || min_pivot <= roundoff) {
            fail(row, "singular or unstable pivot", min_pivot);
        }
        rcond = lu.rcond();
        if (!std::isfinite(rcond) || rcond <= 16 * roundoff) {
            fail(row, "ill-conditioned scaled matrix, rcond", rcond);
        }
        matrix_norm = matrix.cwiseAbs().rowwise().sum().maxCoeff();
    }

    SolveResult solve(const MatrixXd& matrix, const VectorXd& rhs) const {
        const VectorXd scaled_rhs = rows.cwiseProduct(rhs);
        for (Index i = 0; i < rhs.size(); ++i) {
            if (!std::isfinite(scaled_rhs[i])) {
                fail(i, "nonfinite scaled RHS", scaled_rhs[i]);
            }
        }
        VectorXd x = lu.solve(scaled_rhs);
        x.array() *= columns.array();

        // Normwise relative backward error in the original equations, not LU coordinates.
        const VectorXd residual = matrix * x - rhs;
        for (Index i = 0; i < residual.size(); ++i) {
            if (!std::isfinite(residual[i])) {
                fail(i, "nonfinite residual", residual[i]);
            }
        }
        Index row;
        const double norm = residual.cwiseAbs().maxCoeff(&row);
        const double denominator = matrix_norm * x.lpNorm<Eigen::Infinity>() + rhs.lpNorm<Eigen::Infinity>();
        const double error = norm == 0 ? 0 : norm / denominator;
        const double tolerance = 64 * static_cast<double>(matrix.rows()) * std::numeric_limits<double>::epsilon();
        if (!std::isfinite(error) || (norm != 0 && !std::isfinite(denominator)) || error > tolerance) {
            fail(row, "invalid or excessive backward error", error);
        }
        return {std::move(x), error, rcond, min_pivot, rows, columns};
    }
};

} // namespace

struct LinearSolver::Impl {
    std::size_t capacity;
    std::list<Factor> cache; // most recently used first
};

LinearSolver::LinearSolver(std::size_t capacity) : impl_(std::make_unique<Impl>()) {
    impl_->capacity = capacity;
}

LinearSolver::~LinearSolver() = default;

SolveResult LinearSolver::solve(const MatrixXd& matrix, const VectorXd& rhs, FactorKey key) {
    validate(matrix, rhs, key);
    ++stats_.requests;
    auto& cache = impl_->cache;
    if (!cache.empty() && (cache.front().key.layout != key.layout ||
                           cache.front().original.rows() != matrix.rows())) {
        stats_.invalidations += cache.size();
        cache.clear();
    }
    auto hit = cache.begin();
    while (hit != cache.end() && hit->key != key) {
        ++hit;
    }
    if (hit != cache.end() && !(hit->original.array() == matrix.array()).all()) {
        cache.erase(hit);
        ++stats_.invalidations;
        hit = cache.end();
    }

    const auto rebuild = [&] {
        Factor factor;
        ++stats_.factorizations;
        factor.compute(matrix);
        SolveResult result = factor.solve(matrix, rhs);
        if (impl_->capacity != 0) {
            factor.key = key;
            factor.original = matrix;
            cache.push_front(std::move(factor));
            if (cache.size() > impl_->capacity) {
                cache.pop_back();
                ++stats_.invalidations;
            }
        }
        return result;
    };

    try {
        if (hit == cache.end()) {
            return rebuild();
        }
        ++stats_.hits;
        cache.splice(cache.begin(), cache, hit);
        return hit->solve(matrix, rhs);
    } catch (const std::runtime_error&) {
        // Once only: discard suspect factors and reconstruct R A C from the input.
        if (hit != cache.end()) {
            cache.erase(hit);
            ++stats_.invalidations;
        }
        return rebuild();
    }
}

} // namespace ddea::kernel
