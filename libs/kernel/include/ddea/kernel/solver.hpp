#pragma once

#include <Eigen/Core>
#include <cstdint>
#include <memory>

namespace ddea::kernel {

struct FactorKey {
    std::uint64_t layout{}, mode{}, coefficients{};
    enum class Method { Static, TrBdf2 } method = Method::Static;
    double step{};
    bool operator==(const FactorKey&) const = default;
};

struct SolverStats {
    std::size_t requests{}, hits{}, invalidations{}, factorizations{};
};

struct SolveResult {
    Eigen::VectorXd x;
    double backward_error{}, rcond{}, min_abs_pivot{};
    Eigen::VectorXd row_scale, column_scale;
};

// One cache per run; a matching key never replaces a matrix equality check.
class LinearSolver {
public:
    explicit LinearSolver(std::size_t capacity = 4); // 0 disables caching
    ~LinearSolver();
    SolveResult solve(const Eigen::MatrixXd& matrix, const Eigen::VectorXd& rhs,
                      FactorKey key = {});
    const SolverStats& stats() const noexcept { return stats_; }

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
    SolverStats stats_;
};

} // namespace ddea::kernel
