#include <ddea/kernel/initial.hpp>
#include "check.hpp"

#include <cmath>
#include <limits>

using namespace ddea::kernel;

namespace {

void rejects(auto operation, std::initializer_list<const char*> fragments) {
    try {
        operation();
    } catch (const std::exception& e) {
        for (const auto* fragment : fragments) {
            CHECK(std::string(e.what()).find(fragment) != std::string::npos);
        }
        return;
    }
    CHECK(false);
}

void initial_modes() {
    const CircuitPlan rc({{Kind::Voltage, "Vs", "in", "0", 5},
                          {Kind::R, "R", "in", "out", 10},
                          {Kind::C, "C", "out", "0", 1e-6}});
    CHECK(operating_point(rc).x.isApprox(Eigen::Vector3d(5, 5, 0)));
    const auto start = from_storage(rc, {{"C", 1}}, 0.1);
    CHECK(start.x.isApprox(Eigen::Vector3d(5, 1, -0.4)));
    const Snapshot snapshot(rc, start);
    const auto restored = snapshot.restore(rc);
    CHECK(restored.x == start.x && restored.time == start.time);
    auto wrong = start;
    wrong.x[2] += 1;
    rejects([&] { Snapshot bad(rc, wrong); }, {"Vs"});
    rejects([&] { snapshot.restore(CircuitPlan(rc.elements())); }, {"mismatch"});
    rejects([&] { from_storage(rc, {}); }, {"C"});
    rejects([&] { from_storage(rc, {{"C", 0}, {"R", 0}}); }, {"R"});
    rejects([&] { from_storage(rc, {{"C", std::numeric_limits<double>::infinity()}}); }, {"C"});
}

void topology() {
    const CircuitPlan island({{Kind::R, "floating_R", "a", "b", 10},
                              {Kind::R, "grounded_R", "c", "0", 1}});
    rejects([&] { operating_point(island); }, {"floating_R"});
    rejects([&] { from_storage(island, {}); }, {"floating_R"});
    const CircuitPlan conflict({{Kind::Voltage, "V1", "a", "0", 5},
                                {Kind::Voltage, "V2", "a", "0", 4}});
    rejects([&] { operating_point(conflict); }, {"V1", "V2", "residual"});
    const CircuitPlan parallel({{Kind::C, "Ca", "a", "b", 1e-6},
                                {Kind::C, "Cb", "b", "a", 2e-6},
                                {Kind::R, "Ra", "a", "0", 1},
                                {Kind::R, "Rb", "b", "0", 3}});
    // Voltage difference is constrained; common mode follows the sum of KCL.
    CHECK(from_storage(parallel, {{"Ca", 4}, {"Cb", -4}}).x.isApprox(Eigen::Vector2d(1, -3)));
    rejects([&] { from_storage(parallel, {{"Ca", 4}, {"Cb", 4}}); }, {"Ca", "Cb"});
}

void dependent_constraints() {
    const CircuitPlan clamped({{Kind::Voltage, "Vclamp", "a", "0", 2},
                               {Kind::C, "Cout", "a", "0", 1e-6},
                               {Kind::R, "Rload", "a", "0", 10}});
    CHECK(from_storage(clamped, {{"Cout", 2}}).x.isApprox(Eigen::Vector2d(2, -0.2)));
    rejects([&] { from_storage(clamped, {{"Cout", 0}}); }, {"Vclamp", "Cout"});
    const CircuitPlan cutset({{Kind::Current, "Iin", "0", "a", 3},
                              {Kind::L, "Lout", "a", "0", 1e-3}});
    CHECK(from_storage(cutset, {{"Lout", 3}}).x.isApprox(Eigen::Vector2d(0, 3)));
    rejects([&] { from_storage(cutset, {{"Lout", 2}}); }, {"Iin", "Lout"});
}

} // namespace

int main() {
    initial_modes();
    topology();
    dependent_constraints();
}
