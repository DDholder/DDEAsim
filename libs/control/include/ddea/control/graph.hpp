#pragma once

#include <cstddef>
#include <string>
#include <vector>

namespace ddea::control {

struct Output {
    std::string id; // instance.port
    std::vector<std::string> dependencies; // distinct outputs read at this instant only
};

struct Component {
    std::vector<std::size_t> members; // original indices, sorted by output ID
    std::vector<std::size_t> cycle; // one closed producer -> consumer path, if cyclic
};

// SCCs in execution order. Among ready components, the lowest member ID wins.
// Invalid names, duplicate declarations/edges and missing producers are rejected.
std::vector<Component> analyze_graph(const std::vector<Output>& outputs);

// Throws std::invalid_argument for invalid graphs or unsupported instantaneous loops.
std::vector<std::size_t> compile_order(const std::vector<Output>& outputs);

} // namespace ddea::control
