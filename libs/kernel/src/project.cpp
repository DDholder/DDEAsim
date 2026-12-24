#include <ddea/kernel/project.hpp>

#include <algorithm>
#include <cmath>
#include <initializer_list>
#include <set>
#include <stdexcept>
#include <string_view>

namespace ddea::kernel {
namespace {
using platform::Json;

Json parse_model(const std::string& name, const std::string& bytes) {
    // Keep P1's duplicate-key and nesting rules even for resource JSON. A raw
    // NUL could otherwise terminate the parser before the end of the locked file.
    if (bytes.find('\0') != std::string::npos) throw std::invalid_argument(name + ": embedded NUL");
    std::vector<std::set<std::string>> keys;
    auto check = [&](int depth, Json::parse_event_t event, Json& value) {
        if (depth > 128) throw std::invalid_argument(name + ": excessive nesting");
        if (event == Json::parse_event_t::object_start) keys.emplace_back();
        if (event == Json::parse_event_t::object_end) keys.pop_back();
        if (event == Json::parse_event_t::key && !keys.back().insert(value.get<std::string>()).second)
            throw std::invalid_argument(name + ": duplicate key " + value.dump());
        return true;
    };
    try {
        return Json::parse(bytes, check);
    } catch (const Json::exception& e) {
        throw std::invalid_argument(name + ": " + e.what());
    }
}

std::string text(const Json& item, const char* key) {
    const auto it = item.find(key);
    if (it == item.end() || !it->is_string() ||
        it->get_ref<const std::string&>().find_first_not_of(" \t\n\r") == std::string::npos)
        throw std::invalid_argument(item.at("id").get<std::string>() + ": expected nonempty " + key);
    return it->get<std::string>();
}

double number(const Json& item, const char* key, const std::string& path) {
    const auto it = item.find(key);
    if (it == item.end() || !it->is_number() || !std::isfinite(it->get<double>()))
        throw std::invalid_argument(path + ": expected finite " + key);
    return it->get<double>();
}

void fields(const Json& item, std::initializer_list<std::string_view> allowed) {
    for (const auto& [key, value] : item.items()) {
        if (key != "id" && key != "type" && key != "p" && key != "n" &&
            std::ranges::find(allowed, key) == allowed.end())
            throw std::invalid_argument(item.at("id").get<std::string>() + ": unexpected field " + key);
    }
}

void append_linear(Network& network, const Json& item, Element element) {
    const auto kind = element.kind;
    const auto& id = element.id;
    element.value = number(item, "value", id);
    if (kind == Kind::R || kind == Kind::L || kind == Kind::C) {
        if (element.value <= 0 || (kind == Kind::R && !std::isfinite(1.0 / element.value)))
            throw std::invalid_argument(id + ": invalid passive value");
    }
    if (kind == Kind::L || kind == Kind::C) {
        const auto initial = kind == Kind::L ? "initialCurrent" : "initialVoltage";
        fields(item, {"value", initial});
        network.initial.emplace(id, item.contains(initial) ? number(item, initial, id) : 0.0);
    } else {
        fields(item, {"value"});
    }
    network.linear.push_back(std::move(element));
}

double parameter(const Json& card, const char* section, const char* key, const std::string& name) {
    const auto path = name + "/" + section;
    if (!card.contains(section)) throw std::invalid_argument("Missing model section: " + path);
    const auto value = number(card.at(section), key, path);
    if (value < 0) throw std::invalid_argument(path + ": negative " + key);
    return value;
}

void load_device(Device& device, const Json& item, const Json& card, const std::set<std::string>& gates) {
    const auto name = text(item, "model");
    if (device.kind != DeviceKind::Diode) {
        fields(item, {"model", "drive"});
        device.drive = text(item, "drive");
        if (!gates.contains(device.drive))
            throw std::invalid_argument(device.id + ": expected scalar dimensionless signal input: " + device.drive);
        device.on_resistance = parameter(card, "switch", "onResistance", name);
        device.off_conductance = parameter(card, "switch", "offConductance", name);
    } else {
        fields(item, {"model"});
    }
    if (device.kind != DeviceKind::Switch) {
        device.forward_voltage = parameter(card, "diode", "forwardVoltage", name);
        const auto resistance = parameter(card, "diode", "onResistance", name);
        if (device.kind == DeviceKind::Mosfet) {
            device.body_resistance = resistance;
        } else {
            device.on_resistance = resistance;
            if (card.at("diode").contains("offConductance"))
                device.off_conductance = parameter(card, "diode", "offConductance", name);
        }
    }
}
} // namespace

Network network_from_snapshot(const platform::Snapshot& snapshot,
                              const std::filesystem::path& project_root) {
    platform::Diagnostics errors;
    const auto bytes = platform::read_verified_models(snapshot, project_root, errors);
    if (!errors.empty()) {
        const auto& first = errors.front();
        throw std::invalid_argument(first.code + " at " + first.pointer + ": " + first.message);
    }
    const auto& doc = snapshot.model;
    if (doc.at("kind") != "circuit" || !doc.contains("components") || doc.at("components").empty())
        throw std::invalid_argument("Expected a circuit project with components");

    std::set<std::string> gates;
    for (const auto& port : doc.at("ports")) {
        if (port.at("direction") == "input" && port.at("kind") == "signal" &&
            port.at("width") == 1 && port.at("unit") == "1")
            gates.insert(port.at("portId").get<std::string>());
    }
    std::map<std::string, Json> cards;
    for (const auto& [name, content] : bytes) cards.emplace(name, parse_model(name, content));

    static const std::map<std::string, Kind> linear{{"R", Kind::R}, {"L", Kind::L}, {"C", Kind::C},
        {"Voltage", Kind::Voltage}, {"Current", Kind::Current}};
    static const std::map<std::string, DeviceKind> devices{{"Switch", DeviceKind::Switch},
        {"Mosfet", DeviceKind::Mosfet}, {"Diode", DeviceKind::Diode}};
    Network network;
    for (const auto& item : doc.at("components")) {
        const auto id = text(item, "id"), type = text(item, "type");
        const auto p = text(item, "p"), n = text(item, "n");
        if (p == n) throw std::invalid_argument(id + ": identical terminals");
        if (auto it = linear.find(type); it != linear.end()) {
            append_linear(network, item, {it->second, id, p, n, 0});
        } else if (auto device = devices.find(type); device != devices.end()) {
            Device d{device->second, id, p, n};
            load_device(d, item, cards.at(text(item, "model")), gates);
            network.devices.push_back(std::move(d));
        } else {
            throw std::invalid_argument(id + ": unsupported component type " + type);
        }
    }
    return network;
}

} // namespace ddea::kernel
