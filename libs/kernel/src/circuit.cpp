#include <ddea/kernel/circuit.hpp>

#include <cmath>
#include <stdexcept>
#include <unordered_map>
#include <unordered_set>
#include <utility>

namespace ddea::kernel {
namespace {

using Eigen::Index;

[[noreturn]] void invalid(const Element& e, const std::string& reason) {
    throw std::invalid_argument((e.id.empty() ? "<empty ID>" : e.id) + ": " + reason);
}

bool has_branch(Kind k) {
    return k == Kind::L || k == Kind::Voltage || k == Kind::VCVS || k == Kind::CCVS;
}

bool voltage_controlled(Kind k) {
    return k == Kind::VCVS || k == Kind::VCCS;
}

void validate(const Element& e) {
    if (e.id.empty()) invalid(e, "element ID required");
    if (e.p.empty() || e.n.empty()) invalid(e, "missing output terminal");
    if (!std::isfinite(e.value)) invalid(e, "non-finite value");
    if (e.kind == Kind::R || e.kind == Kind::L || e.kind == Kind::C) {
        if (e.value <= 0) invalid(e, "passive value must be positive");
        if (e.kind == Kind::R && !std::isfinite(1.0 / e.value)) invalid(e, "conductance overflow");
    }
    if (e.signal && e.kind != Kind::Voltage && e.kind != Kind::Current) {
        invalid(e, "only independent sources accept a signal");
    }
    if (voltage_controlled(e.kind)) {
        if (e.control_p.empty() || e.control_n.empty()) invalid(e, "missing control terminal");
    } else if (!e.control_p.empty() || !e.control_n.empty()) {
        invalid(e, "unexpected voltage control");
    }
    if (e.kind == Kind::CCVS || e.kind == Kind::CCCS) {
        if (e.control_branch.empty()) invalid(e, "missing control branch");
    } else if (!e.control_branch.empty()) {
        invalid(e, "unexpected control branch");
    }
}

// Nonzero entries of the oriented incidence vector. Coalesce tied terminals
// before stamping so even a large cancelling pair cannot erase another stamp.
struct Port {
    Index p, n;

    template<class F>
    void each(F fn) const {
        if (p == n) return;
        if (p >= 0) fn(p, 1.0);
        if (n >= 0) fn(n, -1.0);
    }
};

void add(double& entry, double increment, const Element& e) {
    entry += increment;
    if (!std::isfinite(entry)) invalid(e, "non-finite assembled entry");
}

Index find_row(const std::vector<Row>& rows, Quantity quantity, const std::string& name) {
    for (std::size_t i = 0; i < rows.size(); ++i) {
        if (rows[i].quantity == quantity && rows[i].name == name) return static_cast<Index>(i);
    }
    throw std::invalid_argument((quantity == Quantity::Voltage ? "unknown node: " : "unknown branch: ") + name);
}

} // namespace

CircuitPlan::CircuitPlan(std::vector<Element> elements) : elements_(std::move(elements)) {
    std::unordered_map<std::string, Index> nodes{{"0", -1}}, branches;
    std::unordered_set<std::string> ids;
    auto register_node = [&](const std::string& name) {
        if (nodes.emplace(name, static_cast<Index>(rows_.size())).second) {
            rows_.push_back({Quantity::Voltage, name, {}});
        }
    };
    for (const auto& e : elements_) {
        validate(e);
        if (!ids.insert(e.id).second) invalid(e, "duplicate element ID");
        register_node(e.p);
        register_node(e.n);
        if (voltage_controlled(e.kind)) {
            register_node(e.control_p);
            register_node(e.control_n);
        }
    }
    // Resolve references only after numbering all branch currents, including
    // those declared after the device that senses them.
    for (const auto& e : elements_) {
        if (has_branch(e.kind)) {
            branches.emplace(e.id, static_cast<Index>(rows_.size()));
            rows_.push_back({Quantity::Current, e.id, {e.id}});
        }
    }

    const auto size = static_cast<Index>(rows_.size());
    e_.setZero(size, size);
    g_.setZero(size, size);
    for (std::size_t i = 0; i < elements_.size(); ++i) {
        const auto& e = elements_[i];
        const Port out{nodes.at(e.p), nodes.at(e.n)};
        const Index b = has_branch(e.kind) ? branches.at(e.id) : -1;
        out.each([&](Index r, double sign) {
            rows_[static_cast<std::size_t>(r)].elements.push_back(e.id);
            if (b >= 0) {
                // Earlier current controls may already use this branch column.
                add(g_(r, b), sign, e);
                add(g_(b, r), e.kind == Kind::L ? -sign : sign, e);
            }
        });

        auto outer = [&](Eigen::MatrixXd& matrix, Port input, double scale) {
            out.each([&](Index r, double sr) {
                input.each([&](Index c, double sc) { add(matrix(r, c), scale * sr * sc, e); });
            });
        };
        switch (e.kind) {
        case Kind::R:
            outer(g_, out, 1.0 / e.value);
            break;
        case Kind::C:
            outer(e_, out, e.value);
            break;
        case Kind::L:
            e_(b, b) = e.value;
            break;
        case Kind::Voltage:
            sources_.push_back({i, b, 1.0});
            break;
        case Kind::Current:
            out.each([&](Index r, double sign) { sources_.push_back({i, r, -sign}); });
            // A shorted source still samples and validates its signal.
            if (out.p == out.n && e.signal) sources_.push_back({i, -1, 0.0});
            break;
        case Kind::VCVS:
        case Kind::VCCS:
        case Kind::CCVS:
        case Kind::CCCS: {
            Port control;
            if (voltage_controlled(e.kind)) {
                control = {nodes.at(e.control_p), nodes.at(e.control_n)};
            } else {
                const auto it = branches.find(e.control_branch);
                if (it == branches.end()) invalid(e, "unknown control branch: " + e.control_branch);
                control = {it->second, -1}; // one controlling current, no return column
            }
            if (b >= 0) {
                control.each([&](Index c, double sign) { add(g_(b, c), -e.value * sign, e); });
            } else {
                outer(g_, control, e.value);
            }
            break;
        }
        default:
            invalid(e, "unknown element kind");
        }
    }
}

Eigen::VectorXd CircuitPlan::rhs(double time) const {
    if (!std::isfinite(time)) throw std::invalid_argument("non-finite source time");
    Eigen::VectorXd result = Eigen::VectorXd::Zero(g_.rows());
    // Slots of a two-terminal source are adjacent. Sample once per call, not
    // once per terminal, and keep no mutable state between stages or trials.
    std::size_t previous = elements_.size();
    double value = 0.0;
    for (const auto& slot : sources_) {
        const auto& e = elements_[slot.element];
        if (slot.element != previous) {
            value = e.signal ? e.signal(time) : e.value;
            if (!std::isfinite(value)) invalid(e, "non-finite source signal");
            previous = slot.element;
        }
        if (slot.row >= 0) add(result(slot.row), slot.sign * value, e);
    }
    return result;
}

Eigen::Index CircuitPlan::node(const std::string& name) const {
    return name == "0" ? -1 : find_row(rows_, Quantity::Voltage, name);
}

Eigen::Index CircuitPlan::branch(const std::string& id) const {
    return find_row(rows_, Quantity::Current, id);
}

} // namespace ddea::kernel
