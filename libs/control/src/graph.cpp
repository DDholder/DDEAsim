#include "ddea/control/graph.hpp"

#include <map>
#include <set>
#include <stdexcept>
#include <string_view>
#include <utility>

namespace ddea::control {
namespace {

using Index = std::size_t;
using Ids = std::map<std::string_view, Index>;
using Edges = std::vector<std::vector<Index>>;

// Iterative Kosaraju: a long chain must not consume the process call stack.
std::vector<Index> finish_order(const Ids& ids, const Edges& consumers) {
    std::vector<bool> seen(ids.size());
    std::vector<Index> finish;
    std::vector<std::pair<Index, Index>> frames;
    for (const auto& [id, root] : ids) {
        if (seen[root]) continue;
        seen[root] = true;
        frames.emplace_back(root, 0);
        while (!frames.empty()) {
            auto& [v, next] = frames.back();
            if (next == consumers[v].size()) {
                finish.push_back(v);
                frames.pop_back();
            } else {
                const auto w = consumers[v][next++];
                if (!seen[w]) {
                    seen[w] = true;
                    frames.emplace_back(w, 0);
                }
            }
        }
    }

    return finish;
}

} // namespace

std::vector<Component> analyze_graph(const std::vector<Output>& outputs) {
    const auto n = outputs.size();
    Ids ids;
    for (Index i = 0; i < n; ++i) {
        const auto& id = outputs[i].id;
        if (id.find('.') == std::string::npos || id.front() == '.' || id.back() == '.' ||
            id.find("..") != std::string::npos || id.find_first_of(" \t\r\n\v\f") != std::string::npos)
            throw std::invalid_argument("invalid output[" + std::to_string(i) + "]: '" + id + "' (expected instance.port)");
        if (!ids.emplace(id, i).second)
            throw std::invalid_argument("duplicate output: " + id);
    }

    // Build both adjacency lists in ID order, independent of declaration order.
    Edges consumers(n), inputs(n);
    for (const auto& [id, i] : ids) {
        for (const auto& dep : outputs[i].dependencies) {
            const auto it = ids.find(dep);
            if (it == ids.end())
                throw std::invalid_argument("unknown dependency: " + dep + " -> " + outputs[i].id);
            auto& users = consumers[it->second];
            if (!users.empty() && users.back() == i)
                throw std::invalid_argument("duplicate dependency: " + dep + " -> " + outputs[i].id);
            users.push_back(i);
        }
    }
    for (const auto& [id, i] : ids)
        for (auto j : consumers[i]) inputs[j].push_back(i);

    auto finish = finish_order(ids, consumers);
    std::vector<Component> components;
    std::vector<Index> group(n, n), parent(n), stack;
    while (!finish.empty()) {
        const auto root = finish.back();
        finish.pop_back();
        if (group[root] != n) continue;
        const auto g = components.size();
        auto& component = components.emplace_back();
        group[root] = g;
        stack.push_back(root);
        while (!stack.empty()) {
            const auto v = stack.back();
            stack.pop_back();
            for (auto w : inputs[v]) {
                if (group[w] != n) continue;
                group[w] = g;
                parent[w] = v;
                stack.push_back(w);
            }
        }
        // Reverse traversal parents give a real signal path back to the root.
        for (auto w : consumers[root]) {
            if (group[w] != g) continue;
            component.cycle.push_back(root);
            for (; w != root; w = parent[w]) component.cycle.push_back(w);
            component.cycle.push_back(root);
            break;
        }
    }

    // Count every inter-component edge once on entry and once on release.
    std::vector<Index> pending(components.size());
    for (const auto& [id, i] : ids) {
        components[group[i]].members.push_back(i);
        for (auto j : inputs[i])
            if (group[j] != group[i]) ++pending[group[i]];
    }
    std::set<std::pair<std::string_view, Index>> ready;
    auto enqueue = [&](Index g) { ready.emplace(outputs[components[g].members.front()].id, g); };
    for (Index g = 0; g < components.size(); ++g)
        if (!pending[g]) enqueue(g);

    std::vector<Component> order;
    while (!ready.empty()) {
        const auto g = ready.begin()->second;
        ready.erase(ready.begin());
        order.push_back(std::move(components[g]));
        for (auto i : order.back().members)
            for (auto j : consumers[i])
                if (group[j] != g && --pending[group[j]] == 0) enqueue(group[j]);
    }
    return order;
}

std::vector<std::size_t> compile_order(const std::vector<Output>& outputs) {
    std::vector<std::size_t> order;
    for (const auto& component : analyze_graph(outputs)) {
        if (!component.cycle.empty()) {
            std::string path;
            for (auto i : component.cycle) {
                if (!path.empty()) path += " -> ";
                path += outputs[i].id;
            }
            throw std::invalid_argument("unsupported direct feedthrough loop: " + path);
        }
        order.push_back(component.members.front());
    }
    return order;
}

} // namespace ddea::control
