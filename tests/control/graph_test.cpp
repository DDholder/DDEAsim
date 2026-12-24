#include "ddea/control/graph.hpp"
#include "check.hpp"

#include <string_view>

using namespace ddea::control;

static void rejects(const std::vector<Output>& outputs, std::string_view diagnostic) {
    try {
        compile_order(outputs);
    } catch (const std::invalid_argument& e) {
        CHECK(std::string_view(e.what()).find(diagnostic) != std::string_view::npos);
        return;
    }
    CHECK(false);
}

int main() {
    CHECK(compile_order({}).empty());

    // Old state breaks feedback; a different output of the same block reads this tick.
    const Output held{"plant.old", {}}, immediate{"plant.y", {"pi.u"}};
    const Output pi{"pi.u", {"plant.old"}}, probe{"z.out", {}};
    CHECK(compile_order({immediate, probe, pi, held}) == std::vector<std::size_t>{3, 2, 0, 1});
    CHECK(compile_order({probe, held, immediate, pi}) == std::vector<std::size_t>{1, 3, 2, 0});

    // Two intersecting loops form one SCC. Its sorted members are NOT a valid path.
    const std::vector<Output> graph{
        {"sink.y", {"d.y", "b.y"}}, {"a.y", {"b.y", "src.y"}}, {"b.y", {"c.y"}},
        {"c.y", {"a.y", "d.y"}}, {"d.y", {"c.y", "src.y"}}, {"src.y", {}}};
    const auto groups = analyze_graph(graph);
    CHECK(groups.size() == 3);
    CHECK(groups[0].members == std::vector<std::size_t>{5} && groups[0].cycle.empty());
    CHECK(groups[1].members == std::vector<std::size_t>{1, 2, 3, 4});
    CHECK(groups[1].cycle == std::vector<std::size_t>{1, 3, 2, 1});
    CHECK(groups[2].members == std::vector<std::size_t>{0} && groups[2].cycle.empty());
    rejects(graph, "a.y -> c.y -> b.y -> a.y");
    rejects({{"isr.u", {"isr.u"}}}, "isr.u -> isr.u");
    rejects({{"x.y", {"z.y"}}, {"z.y", {"x.y"}}}, "x.y -> z.y -> x.y");

    for (auto id : {"", "out", ".out", "a.", "a..out", "a. "})
        rejects({{id, {}}}, "invalid output[0]");
    rejects({held, held}, "duplicate output: plant.old");
    rejects({immediate}, "unknown dependency: pi.u -> plant.y");
    rejects({held, pi, {"x.y", {"pi.u", "plant.old", "pi.u"}}}, "duplicate dependency: pi.u -> x.y");
}
