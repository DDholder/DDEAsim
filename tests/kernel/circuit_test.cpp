#include <ddea/kernel/circuit.hpp>
#include "check.hpp"

#include <initializer_list>
#include <limits>
#include <string>
#include <vector>

namespace {

using namespace ddea::kernel;
using Values = std::initializer_list<double>;

// All expected numbers in these hand-derived stamps are exactly representable.
void matrix(const Eigen::MatrixXd& actual, std::initializer_list<Values> expected) {
    CHECK(actual.rows() == static_cast<Eigen::Index>(expected.size()));
    Eigen::Index r = 0;
    for (const auto& row : expected) {
        CHECK(actual.cols() == static_cast<Eigen::Index>(row.size()));
        Eigen::Index c = 0;
        for (double value : row) {
            CHECK(actual(r, c) == value);
            ++c;
        }
        ++r;
    }
}

void rhs(const CircuitPlan& plan, double time, Values expected) {
    const auto actual = plan.rhs(time);
    CHECK(actual.size() == static_cast<Eigen::Index>(expected.size()));
    Eigen::Index i = 0;
    for (double value : expected) {
        CHECK(actual(i) == value);
        ++i;
    }
}

void row(const Row& actual, Quantity quantity, const std::string& name,
         const std::vector<std::string>& elements) {
    CHECK(actual.quantity == quantity);
    CHECK(actual.name == name);
    CHECK(actual.elements == elements);
}

template<class F>
void rejects(const std::string& id, F operation) {
    try {
        operation();
    } catch (const std::invalid_argument& error) {
        CHECK(std::string(error.what()).find(id) != std::string::npos);
        return;
    }
    CHECK(false);
}

void passives_and_sources() {
    const CircuitPlan plan({
        {Kind::R, "R", "z", "a", 2}, {Kind::C, "C", "z", "a", 3},
        {Kind::L, "L", "a", "z", 4}, {Kind::Voltage, "V", "z", "0", 11},
        {Kind::Current, "I", "z", "a", 2}, {Kind::Current, "in", "0", "z", 7},
        {Kind::Current, "load", "a", "0", 4},
    });
    CHECK(plan.node("0") == -1);
    CHECK(plan.node("z") == 0);
    CHECK(plan.node("a") == 1);
    CHECK(plan.branch("L") == 2);
    CHECK(plan.branch("V") == 3);
    CHECK(plan.rows().size() == 4);
    row(plan.rows()[0], Quantity::Voltage, "z", {"R", "C", "L", "V", "I", "in"});
    row(plan.rows()[1], Quantity::Voltage, "a", {"R", "C", "L", "I", "load"});
    row(plan.rows()[2], Quantity::Current, "L", {"L"});
    row(plan.rows()[3], Quantity::Current, "V", {"V"});
    CHECK(plan.elements()[2].p == "a" && plan.elements()[2].n == "z");
    matrix(plan.E(), {{3, -3, 0, 0}, {-3, 3, 0, 0}, {0, 0, 4, 0}, {0, 0, 0, 0}});
    matrix(plan.G(), {{0.5, -0.5, -1, 1}, {-0.5, 0.5, 1, 0}, {1, -1, 0, 0}, {1, 0, 0, 0}});
    rhs(plan, 0, {5, -2, 0, 11});

    const CircuitPlan reversed({
        {Kind::C, "C", "z", "a", 3}, {Kind::R, "R", "a", "z", 2},
        {Kind::L, "L", "z", "a", 4}, {Kind::Voltage, "V", "0", "z", 11},
        {Kind::Current, "I", "a", "z", 2},
    });
    CHECK(reversed.E() == plan.E());
    matrix(reversed.G(), {{0.5, -0.5, 1, -1}, {-0.5, 0.5, -1, 0}, {-1, 1, 0, 0}, {-1, 0, 0, 0}});
    rhs(reversed, 0, {2, -2, 0, 11});
}

void voltage_controls() {
    const CircuitPlan plan({
        {Kind::VCVS, "E", "out", "ret", 3, "hi", "lo"},
        {Kind::VCCS, "G", "out", "ret", 2, "lo", "hi"},
        {Kind::VCVS, "inv", "0", "lo", -4, "0", "out"},
    });
    CHECK(plan.node("hi") == 2 && plan.node("lo") == 3);
    CHECK(plan.branch("E") == 4 && plan.branch("inv") == 5);
    row(plan.rows()[0], Quantity::Voltage, "out", {"E", "G"});
    row(plan.rows()[2], Quantity::Voltage, "hi", {}); // sensed, not loaded
    row(plan.rows()[3], Quantity::Voltage, "lo", {"inv"});
    row(plan.rows()[4], Quantity::Current, "E", {"E"});
    CHECK(plan.E().isZero(0));
    matrix(plan.G(), {{0, 0, -2, 2, 1, 0},
                      {0, 0, 2, -2, -1, 0},
                      {0, 0, 0, 0, 0, 0},
                      {0, 0, 0, 0, 0, -1},
                      {1, -1, -3, 3, 0, 0},
                      {-4, 0, 0, -1, 0, 0}});
    rhs(plan, 1, {0, 0, 0, 0, 0, 0});
}

void current_controls() {
    // Forward references share entries with later KCL stamps. Node x and
    // branch x must remain distinct. F2 senses the dependent source itself.
    const CircuitPlan plan({
        {Kind::CCCS, "F", "x", "y", 2, {}, {}, "x"},
        {Kind::CCVS, "H", "y", "x", -3, {}, {}, "L"},
        {Kind::Voltage, "x", "x", "0", 9}, {Kind::L, "L", "0", "y", 5},
        {Kind::CCCS, "F2", "0", "x", 0.5, {}, {}, "H"},
    });
    CHECK(plan.node("x") == 0 && plan.branch("x") == 3);
    CHECK(plan.branch("H") == 2 && plan.branch("L") == 4);
    row(plan.rows()[0], Quantity::Voltage, "x", {"F", "H", "x", "F2"});
    row(plan.rows()[2], Quantity::Current, "H", {"H"});
    matrix(plan.G(), {{0, 0, -1.5, 3, 0},
                      {0, 0, 1, -2, -1},
                      {-1, 1, 0, 0, 3},
                      {1, 0, 0, 0, 0},
                      {0, 1, 0, 0, 0}});
    matrix(plan.E(), {{0, 0, 0, 0, 0}, {0, 0, 0, 0, 0}, {0, 0, 0, 0, 0},
                      {0, 0, 0, 0, 0}, {0, 0, 0, 0, 5}});
    rhs(plan, 0, {0, 0, 0, 9, 0});
}

void source_sampling() {
    int currents = 0, voltages = 0, shorted = 0;
    const CircuitPlan plan({
        {Kind::Current, "I", "p", "n", 99, {}, {}, {}, [&](double t) { ++currents; return t + 1; }},
        {Kind::Voltage, "V", "n", "0", 99, {}, {}, {}, [&](double t) { ++voltages; return -2 * t; }},
        {Kind::Current, "tie", "p", "p", 0, {}, {}, {}, [&](double) { ++shorted; return 1e30; }},
    });
    CHECK(currents == 0 && voltages == 0 && shorted == 0);
    rhs(plan, 0.5, {-1.5, 1.5, -1});
    rhs(plan, 2, {-3, 3, -4});
    CHECK(currents == 2 && voltages == 2 && shorted == 2);
}

void topology_is_not_a_compilation_error() {
    const CircuitPlan plan({
        {Kind::Voltage, "V1", "v", "0", 1}, {Kind::Voltage, "V2", "v", "0", 2},
        {Kind::C, "C", "v", "0", 1}, {Kind::C, "tie", "v", "v", 1e30},
        {Kind::R, "floating", "a", "b", 2},
    });
    CHECK(plan.E()(0, 0) == 1);
    row(plan.rows()[0], Quantity::Voltage, "v", {"V1", "V2", "C"});
    row(plan.rows()[1], Quantity::Voltage, "a", {"floating"});
    rhs(plan, 0, {0, 0, 0, 1, 2});
}

void invalid_inputs() {
    constexpr auto max_value = std::numeric_limits<double>::max();
    constexpr auto nan = std::numeric_limits<double>::quiet_NaN();
    for (Kind kind : {Kind::R, Kind::L, Kind::C}) {
        for (double value : {0.0, -1.0, nan}) {
            rejects("bad", [&] { CircuitPlan({{kind, "bad", "x", "0", value}}); });
        }
    }
    rejects("ID", [] { CircuitPlan({{Kind::R, "", "x", "0", 1}}); });
    rejects("duplicate", [] { CircuitPlan({{Kind::R, "duplicate", "x", "0", 1},
                                          {Kind::Voltage, "duplicate", "y", "0", 1}}); });
    rejects("missing", [] { CircuitPlan({{Kind::Current, "missing", "", "0", 1}}); });
    rejects("gain", [=] { CircuitPlan({{Kind::VCCS, "gain", "x", "0", nan, "x", "0"}}); });
    rejects("ctrl", [] { CircuitPlan({{Kind::VCVS, "ctrl", "x", "0", 1, "a"}}); });
    rejects("unset", [] { CircuitPlan({{Kind::CCVS, "unset", "x", "0", 1}}); });
    rejects("absent", [] { CircuitPlan({{Kind::CCCS, "absent", "x", "0", 1, {}, {}, "missing"}}); });
    rejects("sense", [] { CircuitPlan({{Kind::CCCS, "sense", "x", "0", 1, {}, {}, "R"},
                                      {Kind::R, "R", "x", "0", 1}}); });
    rejects("wrong", [] { CircuitPlan({{Kind::R, "wrong", "x", "0", 1, "a", "b"}}); });
    rejects("dynamic", [] { CircuitPlan({{Kind::L, "dynamic", "x", "0", 1, {}, {}, {},
                                         [](double) { return 1.0; }}}); });
    rejects("unknown", [] { CircuitPlan({{static_cast<Kind>(99), "unknown", "x", "0", 1}}); });
    rejects("tiny", [] { CircuitPlan({{Kind::R, "tiny", "x", "0", std::numeric_limits<double>::denorm_min()}}); });
    rejects("overflow", [=] { CircuitPlan({{Kind::C, "first", "x", "0", max_value},
                                          {Kind::C, "overflow", "x", "0", max_value}}); });
    const CircuitPlan bad_signal({{Kind::Current, "bad_signal", "x", "0", 1, {}, {}, {},
                                   [=](double) { return nan; }}});
    rejects("bad_signal", [&] { bad_signal.rhs(0); });
    rejects("time", [&] { bad_signal.rhs(nan); });
    rejects("missing_node", [&] { bad_signal.node("missing_node"); });
    rejects("bad_signal", [&] { bad_signal.branch("bad_signal"); });
}

} // namespace

int main() {
    passives_and_sources();
    voltage_controls();
    current_controls();
    source_sampling();
    topology_is_not_a_compilation_error();
    invalid_inputs();
}
