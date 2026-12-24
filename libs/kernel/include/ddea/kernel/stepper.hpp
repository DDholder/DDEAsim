#pragma once

#include "circuit.hpp"
#include "solver.hpp"

namespace ddea::kernel {

struct StepOptions {
    double rtol = 1e-5;
    double voltage_atol = 1e-6;
    double current_atol = 1e-6;
    double min_step = 1e-15;
    std::size_t max_retries = 12;
};

struct FixedStep {
    State stage, end;
};

struct Trial {
    FixedStep full, first_half, second_half;
    double error{}, step{}, suggested_step{};
    std::size_t retries{};
    // The caller, not the stepper, decides when to commit second_half.end.
};

class Stepper {
public:
    // Both arguments must outlive this stepper. Use a separate solver per run.
    Stepper(const CircuitPlan& plan, LinearSolver& solver, FactorKey key = {});
    Stepper(const CircuitPlan&&, LinearSolver&, FactorKey = {}) = delete;
    FixedStep fixed(const State& start, double h) const;
    Trial trial(const State& start, double max_step, StepOptions options = {}) const;
    // Smooth, same-plan event prediction only. Never use as an accepted step.
    State interpolate(const State& left, const State& right, double time) const;

private:
    const CircuitPlan& plan_;
    LinearSolver& solver_;
    FactorKey key_;
    Eigen::MatrixXd algebraic_, storage_;
    std::vector<Quantity> storage_units_;
};

} // namespace ddea::kernel
