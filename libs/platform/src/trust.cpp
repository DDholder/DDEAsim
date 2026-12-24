#include <ddea/platform/trust.hpp>

#include <algorithm>
#include <initializer_list>
#include <string_view>

namespace ddea::platform {
namespace {
namespace fs = std::filesystem;
using Names = std::initializer_list<std::string_view>;

bool deny(Diagnostics& errors, const std::string& pointer, const char* message) {
    errors.push_back({"trust.denied", pointer, message});
    return false;
}

// P1 accepts extension fields for inspection. Do not silently carry those into
// an executable job. Every structured child admitted here is checked below.
bool fields(const Json& object, const std::string& path, Diagnostics& errors,
            Names scalars, Names children = {}) {
    if (!object.is_object()) return deny(errors, path, "Expected a built-in data object");
    for (const auto& [key, value] : object.items()) {
        if (std::ranges::find(children, key) != children.end()) continue;
        if (value.is_primitive() && std::ranges::find(scalars, key) != scalars.end()) continue;
        return deny(errors, (Json::json_pointer(path) / key).to_string(),
                    "Field is not part of the built-in execution profile");
    }
    return true;
}

bool scalar_array(const Json& object, const char* key, const std::string& path, Diagnostics& errors) {
    if (!object.contains(key)) return true;
    const auto& values = object.at(key);
    if (values.is_array() && std::ranges::all_of(values, &Json::is_primitive)) return true;
    return deny(errors, path + "/" + key, "Expected an array of data values");
}

bool builtin_component(const Json& item, const std::string& path, bool circuit, Diagnostics& errors) {
    if (!item.contains("type")) return deny(errors, path + "/type", "Missing built-in component type");
    const auto& type = item.at("type");
    if (!circuit && type == "PI")
        return fields(item, path, errors, {"id", "type", "target", "kp", "ki", "bias",
                                           "initialIntegral", "min", "max"});
    if (circuit) {
        if (type == "Voltage" || type == "R") return fields(item, path, errors, {"id", "type", "p", "n", "value"});
        if (type == "L") return fields(item, path, errors, {"id", "type", "p", "n", "value", "initialCurrent"});
        if (type == "C") return fields(item, path, errors, {"id", "type", "p", "n", "value", "initialVoltage"});
        if (type == "Switch") return fields(item, path, errors, {"id", "type", "p", "n", "model", "drive"});
        if (type == "Diode") return fields(item, path, errors, {"id", "type", "p", "n", "model"});
    }
    return deny(errors, path + "/type", "Only built-in components may execute");
}

bool blank(const std::string& text) {
    return text.find_first_not_of(" \t\r\n") == std::string::npos || text.find('\0') != std::string::npos;
}
} // namespace

bool authorize_builtin(const Snapshot& snapshot, Diagnostics& errors) {
    if (!errors.empty()) return false;
    const auto& model = snapshot.model;
    if (model.contains("buildCommand"))
        return deny(errors, "/buildCommand", "Project-provided build commands are forbidden");
    if (snapshot.digest.size() != 64 || !snapshot.resources.is_array() || !model.contains("kind") ||
        (model.at("kind") != "circuit" && model.at("kind") != "control"))
        return deny(errors, "", "Expected a verified built-in project");
    if (!fields(model, "", errors, {"schemaVersion", "interfaceVersion", "projectId", "kind"},
                {"components", "ports", "clocks", "instances", "connections", "resources", "experiment"}))
        return false;

    for (const char* key : {"instances", "connections"}) {
        if (model.contains(key) && model.at(key) != Json::array())
            return deny(errors, std::string("/") + key, "Only standalone built-in workloads are supported");
    }
    if (!model.contains("components") || !model.at("components").is_array() || model.at("components").empty())
        return deny(errors, "/components", "Missing built-in components");
    const auto& components = model.at("components");
    for (const auto& [i, component] : components.items()) {
        if (!builtin_component(component, "/components/" + i, model.at("kind") == "circuit", errors)) return false;
    }
    // Resources are passive data, never code or tool paths. P1 already checked
    // their paths, hashes, declaration schema and references.
    if (model.contains("resources") || !snapshot.resources.empty()) {
        if (!model.contains("resources") || !model.at("resources").is_array() ||
            model.at("resources").size() != snapshot.resources.size())
            return deny(errors, "/resources", "Unverified model resources");
    }
    for (const auto& [i, resource] : snapshot.resources.items()) {
        if (!resource.contains("relativePath") || !resource.at("relativePath").is_string() ||
            !resource.contains("restricted")) return deny(errors, "/resources/" + i, "Invalid model resource");
        const auto& name = resource.at("relativePath").get_ref<const std::string&>();
        if (!name.ends_with(".json") || resource.at("restricted") != false ||
            !std::ranges::any_of(components, [&](const Json& item) {
                return item.contains("model") && item.at("model") == name;
            })) return deny(errors, "/resources/" + i, "Only referenced unrestricted JSON models are permitted");
    }
    if (model.contains("clocks")) {
        for (const auto& [i, clock] : model.at("clocks").items())
            if (!fields(clock, "/clocks/" + i, errors, {"clockId", "period"})) return false;
    }
    if (model.contains("ports")) {
        for (const auto& [i, port] : model.at("ports").items()) {
            const auto path = "/ports/" + i;
            if (!fields(port, path, errors, {"portId", "name", "direction", "kind", "dtype", "width", "unit", "clockId"},
                        {"directInputs"}) || !scalar_array(port, "directInputs", path, errors)) return false;
        }
    }
    if (model.contains("experiment")) {
        const auto& experiment = model.at("experiment");
        if (!fields(experiment, "/experiment", errors, {"seed", "toolchain", "endTime", "switchFrequency"},
                    {"step", "workload"})) return false;
        if (experiment.contains("step") && !fields(experiment.at("step"), "/experiment/step", errors,
                                                    {"time", "component", "value"})) return false;
        if (experiment.contains("workload")) {
            const auto& work = experiment.at("workload");
            if (work.contains("kind") && work.at("kind") == "buck-g1") {
                // Native modes select firmware shipped with the worker, never a path.
                if (model.at("kind") != "circuit")
                    return deny(errors, "/experiment/workload/kind", "Buck requires a circuit project");
                if (!fields(work, "/experiment/workload", errors, {"kind", "mode"})) return false;
                if (!work.contains("mode") || !work.at("mode").is_string())
                    return deny(errors, "/experiment/workload/mode", "Expected a built-in Buck mode");
                const auto& mode = work.at("mode");
                if (mode != "open" && mode != "pi" && mode != "hardware" &&
                    mode != "native" && mode != "native-hardware")
                    return deny(errors, "/experiment/workload/mode", "Unknown built-in Buck mode");
            } else if (!fields(work, "/experiment/workload", errors, {"kind", "signal"}, {"samples"}) ||
                       !scalar_array(work, "samples", "/experiment/workload", errors)) return false;
        }
    }
    return true;
}

std::string build_cache_key(const fs::path& root, const BuildInputs& inputs, Diagnostics& errors) {
    if (!errors.empty()) return {};
    if (root.empty() || inputs.sources.empty() || inputs.headers.empty() || blank(inputs.generated_interface) ||
        blank(inputs.toolchain) || blank(inputs.architecture) || std::ranges::any_of(inputs.options, blank)) {
        errors.push_back({"build.inputs", "", "Incomplete controlled build inputs"});
        return {};
    }
    // Header discovery order is irrelevant. Preserve translation-unit and flag
    // order, and encode file roles so an interface cannot be swapped for a header.
    auto headers = inputs.headers;
    std::ranges::sort(headers);
    Json files = Json::array();
    for (const auto& name : inputs.sources) files.push_back({{"relativePath", name}});
    for (const auto& name : headers) files.push_back({{"relativePath", name}});
    files.push_back({{"relativePath", inputs.generated_interface}});
    // Reuse P1's checked, binary SHA-256 path. Neither the absolute fixture root
    // nor file timestamps are part of the versioned canonical JSON digest.
    Project manifest{root / "build.ddea", {{"profile", "ddea.fixture-build.v1"},
        {"sourceCount", inputs.sources.size()}, {"toolchain", inputs.toolchain},
        {"architecture", inputs.architecture}, {"options", inputs.options}, {"resources", std::move(files)}}};
    return lock_project(manifest, errors).digest;
}

TrustGate TrustGate::approve_fixture(const fs::path& root, const BuildInputs& inputs,
                                     NativeAction action, Diagnostics& errors) {
    TrustGate gate;
    if (action != NativeAction::build && action != NativeAction::load) {
        deny(errors, "", "Unsupported native action");
        return gate;
    }
    std::error_code ec;
    gate.approved_root_ = fs::canonical(root, ec);
    if (ec || root.empty()) {
        deny(errors, "", "Cannot resolve the approved fixture root");
        return gate;
    }
    gate.approved_key_ = build_cache_key(gate.approved_root_, inputs, errors);
    gate.action_ = action;
    return gate;
}

bool TrustGate::authorize(const fs::path& root, const BuildInputs& inputs, NativeAction action,
                          NativeBoundary available, Diagnostics& errors) const {
    if (!errors.empty()) return false;
    if (approved_key_.empty() || action != action_)
        return deny(errors, "", "No fixture approval for this action; read-only");
    if (available != NativeBoundary::fixture_worker)
        return deny(errors, "", "Controlled fixture worker unavailable; read-only");
    // A reproducible cache hit in another directory must not expand the host's
    // approved file-access scope.
    std::error_code ec;
    const auto resolved = fs::canonical(root, ec);
    if (ec || root.empty() || resolved != approved_root_)
        return deny(errors, "", "Outside the approved fixture root");
    const auto current = build_cache_key(resolved, inputs, errors);
    if (current.empty()) return false;
    if (current != approved_key_) return deny(errors, "", "Build inputs changed; fresh approval required");
    return true;
}

} // namespace ddea::platform
