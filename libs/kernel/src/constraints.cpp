#include "constraints.hpp"

#include <algorithm>
#include <numeric>

namespace ddea::kernel::detail {

Constraints::Constraints(const CircuitPlan& plan) {
    const auto n = plan.E().rows();
    const auto& elements = plan.elements();
    const auto count = std::count_if(elements.begin(), elements.end(), [](const Element& e) {
        return e.kind == Kind::C || e.kind == Kind::L;
    });
    storage = Eigen::MatrixXd::Zero(count, n);

    // Sum KCL over each capacitor-connected island not touching ground. This
    // cancels internal displacement currents without a numerical rank cutoff.
    // Ground is group n. Inductor rows have their own derivatives, so omit them.
    std::vector<Eigen::Index> group(n);
    std::iota(group.begin(), group.end(), Eigen::Index{0});
    Eigen::Index row = 0;
    for (const auto& e : elements) {
        if (e.kind == Kind::C) {
            const auto p = plan.node(e.p), m = plan.node(e.n);
            if (p >= 0) storage(row, p) += 1;
            if (m >= 0) storage(row, m) -= 1;
            const auto a = p < 0 ? n : group[p];
            const auto b = m < 0 ? n : group[m];
            std::replace(group.begin(), group.end(), std::min(a, b), std::max(a, b));
            units.push_back(Quantity::Voltage);
        } else if (e.kind == Kind::L) {
            const auto i = plan.branch(e.id);
            storage(row, i) = 1;
            group[i] = n;
            units.push_back(Quantity::Current);
        } else {
            continue;
        }
        ids.push_back(e.id);
        ++row;
    }

    std::vector<Eigen::Index> output(n, -1);
    Eigen::Index rows = 0;
    for (auto g : group) {
        if (g != n && output[g] < 0) output[g] = rows++;
    }
    algebraic = Eigen::MatrixXd::Zero(rows, n);
    for (Eigen::Index i = 0; i < n; ++i) {
        if (group[i] != n) algebraic(output[group[i]], i) = 1;
    }
}

} // namespace ddea::kernel::detail
