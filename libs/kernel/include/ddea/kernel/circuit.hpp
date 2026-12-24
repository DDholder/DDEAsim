#pragma once

#include <Eigen/Core>
#include <functional>
#include <memory>
#include <string>
#include <vector>

namespace ddea::kernel {

struct State {
    double time{};
    Eigen::VectorXd x;
};

enum class Kind { R, L, C, Voltage, Current, VCVS, VCCS, CCVS, CCCS };

// SI units. Current is positive from p to n; "0" is the reference node.
struct Element {
    Kind kind;
    std::string id, p, n;
    double value; // passive value, constant source or gain
    std::string control_p{}, control_n{}; // voltage control
    std::string control_branch{}; // current control: ID of a branch unknown
    std::function<double(double)> signal{}; // pure source function, replaces value
};

enum class Quantity { Voltage, Current };

struct Row {
    Quantity quantity;
    std::string name; // node name or branch ID
    std::vector<std::string> elements; // contributing element IDs
};

// Compiled MNA layout, E x' + G x = rhs(t). Rows and columns correspond.
class CircuitPlan {
public:
    explicit CircuitPlan(std::vector<Element> elements);
    CircuitPlan(const CircuitPlan&) = default;
    CircuitPlan& operator=(const CircuitPlan&) = delete;
    const Eigen::MatrixXd& E() const noexcept { return e_; }
    const Eigen::MatrixXd& G() const noexcept { return g_; }
    const std::vector<Row>& rows() const noexcept { return rows_; }
    const std::vector<Element>& elements() const noexcept { return elements_; }
    Eigen::VectorXd rhs(double time) const;
    Eigen::Index node(const std::string& name) const; // -1 for ground
    Eigen::Index branch(const std::string& id) const;

private:
    friend class Snapshot;
    // Copies of an unchanged plan share an identity; recompilation invalidates it.
    struct Identity {};
    std::shared_ptr<const Identity> identity_ = std::make_shared<const Identity>();
    struct SourceSlot { std::size_t element; Eigen::Index row; double sign; };
    std::vector<Element> elements_;
    std::vector<Row> rows_;
    std::vector<SourceSlot> sources_;
    Eigen::MatrixXd e_, g_;
};

} // namespace ddea::kernel
