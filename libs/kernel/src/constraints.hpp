#pragma once

#include <ddea/kernel/circuit.hpp>

namespace ddea::kernel::detail {

// storage*x gives capacitor voltages and inductor currents in element order.
// algebraic*E = 0, so algebraic*(G*x - b) must vanish even at nonzero x'.
struct Constraints {
    Eigen::MatrixXd storage, algebraic;
    std::vector<Quantity> units;
    std::vector<std::string> ids;
    explicit Constraints(const CircuitPlan& plan);
};

} // namespace ddea::kernel::detail
