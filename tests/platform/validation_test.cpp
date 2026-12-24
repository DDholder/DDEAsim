#include <ddea/platform/project.hpp>

#include <algorithm>
#include <iostream>
#include <limits>
#include <stdexcept>

namespace {
using namespace ddea::platform;

const Project control{"loop.ddea", Json::parse(R"({
    "schemaVersion":"1.0", "interfaceVersion":"1.0", "kind":"control", "projectId":"loop",
    "clocks":[{"clockId":"pwm", "period":0.0001}],
    "ports":[
        {"portId":"out", "name":"输出", "direction":"output", "kind":"signal", "dtype":"double",
         "width":1, "unit":"V", "clockId":"pwm", "directInputs":["in"]},
        {"portId":"in", "name":"输入", "direction":"input", "kind":"signal", "dtype":"double",
         "width":1, "unit":"V", "clockId":"pwm"}
    ],
    "connections":[{"from":{"instanceId":"self", "portId":"out"},
                    "to":{"instanceId":"self", "portId":"in"}}],
    "components":[{"id":"pi", "type":"PI", "kp":1}], "experiment":{}, "instances":[]
})")};

void check(const Project& project, const std::string& code = {}, const std::string& pointer = {}) {
    Diagnostics errors;
    validate_project(project, errors);
    if (code.empty() && errors.empty()) return;
    if (std::ranges::any_of(errors, [&](const Diagnostic& e) {
        return e.code == code && e.pointer == pointer && !e.message.empty();
    })) return;
    for (const auto& e : errors) std::cerr << e.code << " " << e.pointer << ": " << e.message << '\n';
    throw std::runtime_error(code.empty() ? "Expected valid project" : "Expected " + code + " at " + pointer);
}

void invalid(const std::string& path, const Json& value, const std::string& code,
             const std::string& location = {}) {
    auto p = control;
    p.document[Json::json_pointer(path)] = value;
    check(p, code, location.empty() ? path : location);
}

void project_tests() {
    check(control);
    auto p = control;
    p.source = "buck.ddec";
    check(p, "project.kind", "/kind");
    p.document = {{"kind", "circuit"}, {"projectId", "buck"}, {"schemaVersion", "1.0"},
                  {"interfaceVersion", "1.0"}, {"ports", Json::array()}};
    check(p);
    p.document.erase("ports");
    check(p, "field.array", "/ports");
    check({"bad.ddec", nullptr}, "field.object", "");
    invalid("/schemaVersion", "2.0", "version.unsupported");
    invalid("/interfaceVersion", "999999999999999999999999.0", "version.unsupported");
    invalid("/schemaVersion", "1.0x", "version.invalid");
    invalid("/interfaceVersion", 1, "field.required");
    invalid("/projectId", " \t", "field.required");
    invalid("/instances", Json::array({Json::object()}), "reference.unsupported");
    invalid("/instances", nullptr, "field.array");
    invalid("/experiment", false, "field.object");
    invalid("/components/0/type", 1, "field.required");
    invalid("/components/1", control.document["components"][0], "component.duplicate", "/components/1/id");
    invalid("/components/0/model", nullptr, "component.resource");
    invalid("/components/0/model", "", "component.resource");
    auto linked = control;
    linked.document["components"][0]["model"] = "buck-model.json";
    linked.document["resources"] = Json::array({{{"relativePath", "buck-model.json"}}});
    check(linked);
    linked.document["resources"][0]["relativePath"] = "renamed.json";
    check(linked, "component.resource", "/components/0/model");
    invalid("/clocks/0/clockId", "continuous", "clock.duplicate");
    invalid("/clocks/0/period", 0, "clock.period");
    invalid("/clocks/0/period", std::numeric_limits<double>::infinity(), "clock.period");
}

void port_tests() {
    invalid("/ports/1", false, "field.object");
    invalid("/ports/1/portId", "out", "port.duplicate");
    invalid("/ports/1/name", "", "field.required");
    invalid("/ports/1/width", -1, "port.width");
    invalid("/ports/1/width", 0u, "port.width");
    invalid("/ports/1/width", 2.5, "port.width");
    invalid("/ports/1/width", true, "port.width");
    invalid("/ports/1/unit", "volts?", "port.unit");
    invalid("/ports/1/kind", "bad", "field.invalid");
    invalid("/ports/1/direction", "inout", "port.direction");
    invalid("/ports/1/dtype", "bool", "field.invalid");
    invalid("/ports/1/clockId", "missing", "port.clock");
    invalid("/ports/0/directInputs/0", "out", "port.dependency");
    invalid("/ports/0/directInputs/0", Json::object(), "port.dependency");
    invalid("/ports/0/directInputs/1", "in", "port.dependency");
    auto p = control;
    p.document["ports"][0].erase("directInputs");
    check(p, "field.array", "/ports/0/directInputs");
}

void connection_tests() {
    invalid("/connections/0/from", 0, "field.object");
    invalid("/connections/0/from/instanceId", "child", "reference.unsupported");
    invalid("/connections/0/to/portId", "输入", "connection.port");
    invalid("/connections/0/from/portId", "in", "connection.direction");
    invalid("/connections/0/to/portId", "out", "connection.direction");
    const std::string target = "/connections/0/to/portId";
    invalid("/ports/1/width", 2, "connection.width", target);
    invalid("/ports/1/kind", "trigger", "connection.kind", target);
    invalid("/ports/1/dtype", "float", "connection.dtype", target);
    invalid("/ports/1/unit", "1", "connection.unit", target);
    invalid("/ports/1/clockId", "continuous", "connection.clock", target);
    invalid("/connections/1", control.document["connections"][0], "connection.drivers", "/connections/1/to/portId");

    auto p = control;
    p.source = "net.ddec";
    p.document["kind"] = "circuit";
    for (auto& port : p.document["ports"]) {
        port["kind"] = "physical";
        port["direction"] = "inout";
        port["clockId"] = "continuous";
        port.erase("directInputs");
    }
    auto extra = p.document["ports"][0];
    extra["portId"] = "third";
    p.document["ports"].push_back(extra);
    auto edge = p.document["connections"][0];
    edge["from"]["portId"] = "third";
    p.document["connections"].push_back(edge);
    check(p);
}
} // namespace

int main() {
    try {
        project_tests();
        port_tests();
        connection_tests();
    } catch (const std::exception& e) {
        std::cerr << e.what() << '\n';
        return 1;
    }
    return 0;
}
