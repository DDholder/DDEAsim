#include <ddea/control/project_ports.hpp>

#include <cstdint>
#include <limits>
#include <stdexcept>

namespace ddea::control {
namespace {

FieldType field_type(const std::string& type, bool boolean, const std::string& id) {
    if (boolean && type != "uint8_t")
        throw std::invalid_argument("boolean signal must use uint8_t: " + id);
    if (type == "uint8_t") return boolean ? FieldType::boolean : FieldType::u8;
    if (type == "int32_t") return FieldType::i32;
    if (type == "float") return FieldType::f32;
    if (type == "double") return FieldType::f64;
    throw std::invalid_argument("unsupported signal type: " + id);
}

} // namespace

ProjectPorts project_ports(const platform::Project& project, std::set<std::string> boolean_ports) {
    platform::Diagnostics errors;
    platform::validate_project(project, errors);
    if (!errors.empty()) {
        const auto& first = errors.front();
        throw std::invalid_argument(first.code + " at " + first.pointer + ": " + first.message);
    }
    const auto& doc = project.document;
    if (doc.at("kind") != "control") throw std::invalid_argument("expected a control project");

    ProjectPorts binding;
    for (const auto& port : doc.at("ports")) {
        const auto id = port.at("portId").get<std::string>();
        if (port.at("kind") == "trigger") continue;
        if (port.at("kind") != "signal") throw std::invalid_argument("not a signal: " + id);
        const auto clock = port.at("clockId").get<std::string>();
        if (binding.clock_id.empty()) binding.clock_id = clock;
        if (clock == "continuous" || clock != binding.clock_id)
            throw std::invalid_argument("expected one discrete signal clock: " + id);
        const auto type = field_type(port.at("dtype").get<std::string>(), boolean_ports.erase(id) != 0, id);
        const auto width = port.at("width").get<std::uint64_t>();
        if (width > std::numeric_limits<std::size_t>::max())
            throw std::invalid_argument("signal width out of range: " + id);
        auto& fields = port.at("direction") == "input" ? binding.ports.inputs : binding.ports.outputs;
        fields.push_back({id, type, static_cast<std::size_t>(width)});
    }
    if (!boolean_ports.empty()) throw std::invalid_argument("unknown boolean signal: " + *boolean_ports.begin());
    if (binding.clock_id.empty()) throw std::invalid_argument("no discrete signals");
    for (const auto& clock : doc.at("clocks")) {
        if (clock.at("clockId") == binding.clock_id) {
            binding.period_seconds = clock.at("period").get<double>();
            return binding;
        }
    }
    throw std::invalid_argument("unknown signal clock: " + binding.clock_id);
}

} // namespace ddea::control
