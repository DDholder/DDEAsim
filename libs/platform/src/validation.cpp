#include <ddea/platform/project.hpp>

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <initializer_list>
#include <iterator>
#include <string_view>
#include <unordered_map>
#include <unordered_set>

namespace ddea::platform {
namespace {

// Missing fields and ill-typed parents must not throw or mutate the document.
const Json& field(const Json& object, const char* key) {
    static const Json missing;
    const auto it = object.find(key);
    return it == object.end() ? missing : *it;
}

bool nonblank(const Json& value) {
    return value.is_string() &&
           value.get_ref<const std::string&>().find_first_not_of(" \t\n\r") != std::string::npos;
}

struct Port {
    std::string direction, kind, dtype, unit, clock;
    std::uint64_t width{};
};

struct Validator {
    Diagnostics& errors;
    std::unordered_set<std::string> clocks{"continuous"};
    std::unordered_map<std::string, Port> ports{};

    std::string text(const Json& object, const char* key, const std::string& path,
                     std::initializer_list<std::string_view> allowed = {}) {
        const auto& value = field(object, key);
        if (!nonblank(value)) {
            errors.push_back({"field.required", path + "/" + key, "Expected a nonempty string"});
            return {};
        }
        const auto& str = value.get_ref<const std::string&>();
        if (allowed.size() && std::ranges::find(allowed, str) == allowed.end()) {
            errors.push_back({"field.invalid", path + "/" + key, "Unsupported value"});
            return {};
        }
        return str;
    }

    const Json& array(const Json& object, const char* key, const std::string& path = {},
                      bool required = false) {
        static const Json empty = Json::array();
        const auto& value = field(object, key);
        if (value.is_array()) return value;
        if (required || object.contains(key)) {
            errors.push_back({"field.array", path + "/" + key, "Expected an array"});
        }
        return empty;
    }

    bool object(const Json& value, const std::string& path) {
        if (value.is_object()) return true;
        errors.push_back({"field.object", path, "Expected an object"});
        return false;
    }

    void version(const Json& doc, const char* key) {
        const auto value = text(doc, key, "");
        if (value.empty()) return;
        const auto dot = value.find('.');
        if (dot == std::string::npos || dot == 0 || dot + 1 == value.size() ||
            value.find_first_not_of("0123456789") != dot ||
            value.find_first_not_of("0123456789", dot + 1) != std::string::npos) {
            errors.push_back({"version.invalid", std::string("/") + key, "Expected major.minor"});
        } else if (!value.starts_with("1.")) {
            errors.push_back({"version.unsupported", std::string("/") + key,
                              "Unknown major version; inspection only"});
        }
    }

    void declarations(const Json& doc) {
        // Check links by declaration only. Path policy and file access belong to the snapshot stage.
        std::unordered_set<std::string> declared;
        if (const auto& resources = field(doc, "resources"); resources.is_array()) {
            for (const auto& resource : resources) {
                const auto& path = field(resource, "relativePath");
                if (nonblank(path)) declared.insert(path.get<std::string>());
            }
        }
        std::unordered_set<std::string> component_ids;
        for (const auto& [i, item] : array(doc, "components").items()) {
            const auto path = "/components/" + i;
            if (!object(item, path)) continue;
            const auto id = text(item, "id", path);
            if (!id.empty() && !component_ids.insert(id).second) {
                errors.push_back({"component.duplicate", path + "/id", "Duplicate component ID"});
            }
            text(item, "type", path);
            if (item.contains("model")) {
                const auto& model = field(item, "model");
                if (!nonblank(model) || !declared.contains(model.get_ref<const std::string&>())) {
                    errors.push_back({"component.resource", path + "/model",
                                      "Expected a declared resource relativePath"});
                }
            }
        }
        for (const auto& [i, item] : array(doc, "clocks").items()) {
            const auto path = "/clocks/" + i;
            if (!object(item, path)) continue;
            const auto id = text(item, "clockId", path);
            if (!id.empty() && !clocks.insert(id).second) {
                errors.push_back({"clock.duplicate", path + "/clockId", "Duplicate or reserved clock ID"});
            }
            const auto& period = field(item, "period");
            if (!period.is_number() || !std::isfinite(period.get<double>()) || period.get<double>() <= 0) {
                errors.push_back({"clock.period", path + "/period", "Expected a positive period in seconds"});
            }
        }
    }

    void port(const Json& item, const std::string& path) {
        if (!object(item, path)) return;
        const auto id = text(item, "portId", path);
        text(item, "name", path);
        Port p;
        p.direction = text(item, "direction", path, {"input", "output", "inout"});
        p.kind = text(item, "kind", path, {"signal", "trigger", "physical"});
        p.dtype = text(item, "dtype", path, {"double", "float", "int32_t", "uint8_t"});
        if (!p.direction.empty() && !p.kind.empty() && (p.direction == "inout") != (p.kind == "physical")) {
            errors.push_back({"port.direction", path + "/direction", "Only physical terminals use inout"});
        }
        const auto& width = field(item, "width");
        if (width.is_number_unsigned() || (width.is_number_integer() && width.get<std::int64_t>() > 0)) {
            p.width = width.get<std::uint64_t>();
        }
        if (!p.width) errors.push_back({"port.width", path + "/width", "Expected a positive integer"});

        p.unit = text(item, "unit", path);
        if (p.unit == "Ω" || p.unit == "Ohm") p.unit = "ohm";
        static constexpr std::string_view units[]{"1", "m", "kg", "s", "A", "K", "mol", "cd", "rad",
            "sr", "Hz", "N", "Pa", "J", "W", "C", "V", "F", "ohm", "S", "Wb", "T", "H", "°C",
            "lm", "lx", "Bq", "Gy", "Sv", "kat", "rad/s", "m/s", "N*m"};
        if (!p.unit.empty() && std::ranges::find(units, p.unit) == std::end(units)) {
            errors.push_back({"port.unit", path + "/unit", "Unsupported SI unit; use 1 for dimensionless"});
        }
        p.clock = text(item, "clockId", path);
        if (!p.clock.empty() && !clocks.contains(p.clock)) {
            errors.push_back({"port.clock", path + "/clockId", "Unknown clock ID"});
        }
        if (!id.empty() && !ports.emplace(id, p).second) {
            errors.push_back({"port.duplicate", path + "/portId", "Duplicate port ID"});
        }
    }

    void dependencies(const Json& item, const std::string& path) {
        const bool output = field(item, "direction") == "output";
        std::unordered_set<std::string> seen;
        for (const auto& [i, ref] : array(item, "directInputs", path, output).items()) {
            const auto id = ref.is_string() ? ref.get<std::string>() : "";
            const auto it = ports.find(id);
            if (!output || it == ports.end() || it->second.direction != "input" || !seen.insert(id).second) {
                errors.push_back({"port.dependency", path + "/directInputs/" + i,
                                  "Expected a distinct input port ID on an output"});
            }
        }
    }

    const Port* endpoint(const Json& item, const std::string& path) {
        if (!object(item, path)) return nullptr;
        const auto instance = text(item, "instanceId", path);
        const auto id = text(item, "portId", path);
        if (!instance.empty() && instance != "self") {
            errors.push_back({"reference.unsupported", path + "/instanceId", "Only self is supported"});
            return nullptr;
        }
        if (instance.empty() || id.empty()) return nullptr;
        const auto it = ports.find(id);
        if (it != ports.end()) return &it->second;
        errors.push_back({"connection.port", path + "/portId", "Unknown port ID"});
        return nullptr;
    }

    void connections(const Json& doc) {
        std::unordered_set<const Port*> driven;
        for (const auto& [i, edge] : array(doc, "connections").items()) {
            const auto path = "/connections/" + i;
            if (!object(edge, path)) continue;
            const auto* from = endpoint(field(edge, "from"), path + "/from");
            const auto* to = endpoint(field(edge, "to"), path + "/to");
            if (!from || !to) continue;
            const auto target = path + "/to/portId";
            // Physical terminals form nets, not directed single-driver signals.
            if (from->kind != "physical" && from->direction != "output") {
                errors.push_back({"connection.direction", path + "/from/portId", "Expected an output"});
            }
            if (to->kind != "physical" && to->direction != "input") {
                errors.push_back({"connection.direction", target, "Expected an input"});
            } else if (to->kind != "physical" && !driven.insert(to).second) {
                errors.push_back({"connection.drivers", target, "Input has multiple drivers"});
            }
            if (from->kind != to->kind) errors.push_back({"connection.kind", target, "Port kinds differ"});
            if (from->dtype != to->dtype) errors.push_back({"connection.dtype", target, "Data types differ"});
            if (from->width != to->width) errors.push_back({"connection.width", target, "Widths differ"});
            if (from->unit != to->unit) errors.push_back({"connection.unit", target, "Units differ"});
            if (from->clock != to->clock) errors.push_back({"connection.clock", target, "Clock domains differ"});
        }
    }
};

} // namespace

void validate_project(const Project& project, Diagnostics& errors) {
    Validator v{errors};
    const auto& doc = project.document;
    if (!v.object(doc, "")) return;
    v.version(doc, "schemaVersion");
    v.version(doc, "interfaceVersion");
    v.text(doc, "projectId", "");
    const auto ext = project.source.extension();
    const auto kind = v.text(doc, "kind", "");
    if (!kind.empty() && !((ext == ".ddec" && kind == "circuit") || (ext == ".ddea" && kind == "control"))) {
        errors.push_back({"project.kind", "/kind", "Expected circuit for .ddec or control for .ddea"});
    }
    if (!v.array(doc, "instances").empty()) {
        errors.push_back({"reference.unsupported", "/instances", "Only single projects are supported"});
    }
    if (doc.contains("experiment")) v.object(field(doc, "experiment"), "/experiment");
    v.declarations(doc);
    const auto& ports = v.array(doc, "ports", "", true);
    for (const auto& [i, item] : ports.items()) v.port(item, "/ports/" + i);
    // Resolve IDs only after all ports are known; declaration order is irrelevant.
    for (const auto& [i, item] : ports.items()) v.dependencies(item, "/ports/" + i);
    v.connections(doc);
}

} // namespace ddea::platform
