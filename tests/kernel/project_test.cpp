#include "check.hpp"
#include <ddea/kernel/project.hpp>

#include <fstream>
#include <iostream>
#include <random>

namespace {
namespace fs = std::filesystem;
namespace p = ddea::platform;
using namespace ddea::kernel;
const fs::path fixtures = DDEA_FIXTURES;

struct Scratch {
    fs::path path = fs::temp_directory_path() / ("ddea-network-" + std::to_string(std::random_device{}()));
    Scratch() { CHECK(fs::create_directory(path)); }
    ~Scratch() { std::error_code ec; fs::remove_all(path, ec); }

    void model(const std::string& bytes) const {
        std::ofstream output(path / "buck-model.json", std::ios::binary);
        output << bytes;
        output.close();
        CHECK(output.good());
    }
};

p::Snapshot freeze(const p::Json& doc, const fs::path& root) {
    p::Diagnostics errors;
    const auto frozen = p::lock_project({root / "buck.ddec", doc}, errors);
    CHECK(errors.empty());
    return frozen;
}

void reject(const p::Snapshot& frozen, const fs::path& root, const std::string& reason) {
    try {
        (void)network_from_snapshot(frozen, root);
    } catch (const std::invalid_argument& e) {
        CHECK(std::string(e.what()).find(reason) != std::string::npos);
        return;
    }
    throw std::runtime_error("Expected rejection: " + reason);
}

void check_buck(const p::Snapshot& frozen) {
    const auto network = network_from_snapshot(frozen, fixtures);
    const auto& elements = network.linear;
    CHECK(elements.size() == 4);
    CHECK(elements[0].kind == Kind::Voltage && elements[0].value == 24 && elements[0].p == "in");
    CHECK(elements[1].kind == Kind::L && elements[1].value == 0.0001 && elements[1].p == "sw");
    CHECK(elements[2].kind == Kind::C && elements[2].value == 0.00022 && elements[2].n == "0");
    CHECK(elements[3].kind == Kind::R && elements[3].value == 12); // No experiment load step.
    CHECK(network.initial.size() == 2 && network.initial.at("L1") == 1 && network.initial.at("C1") == 12);
    CHECK(network.devices.size() == 2);
    const auto& q = network.devices[0];
    CHECK(q.kind == DeviceKind::Switch && q.id == "Q1" && q.drive == "duty");
    CHECK(q.on_resistance == 0.01 && q.off_conductance == 1e-9 && q.p == "in" && q.n == "sw");
    const auto& d = network.devices[1];
    CHECK(d.kind == DeviceKind::Diode && d.id == "D1" && d.drive.empty());
    CHECK(d.forward_voltage == 0.7 && d.on_resistance == 0.01 && d.p == "0" && d.n == "sw");
}

void check_bad_projects(const p::Snapshot& frozen) {
    auto tampered = frozen;
    tampered.model["components"][0]["value"] = 48;
    reject(tampered, fixtures, "snapshot.digest");
    const auto bad = [&](const char* pointer, p::Json value, const char* reason) {
        auto doc = frozen.model;
        doc[p::Json::json_pointer(pointer)] = std::move(value);
        reject(freeze(doc, fixtures), fixtures, reason);
    };
    bad("/components/0/id", "Q1", "component.duplicate");
    bad("/components/1/model", "other.json", "component.resource");
    bad("/components/1/drive", "vout", "vout");
    bad("/components/1/drive", "unknown", "unknown");
    bad("/ports/0/width", 2, "duty");
    bad("/ports/0/unit", "V", "duty");
    bad("/ports/0/kind", "trigger", "duty");
    bad("/components/2/drive", "duty", "unexpected field");
    bad("/components/3/p", "  ", "L1");
    bad("/components/3/initialCurrent", false, "initialCurrent");
    bad("/components/4/value", 0, "C1");
    bad("/components/5/value", -1, "load");
    bad("/components/5/type", "unknown", "unsupported");
    bad("/components", p::Json::array(), "components");
    bad("/resources/0/restricted", true, "resource.restricted");
    bad("/resources/-", frozen.model.at("resources")[0], "resource.duplicate");
}

void check_cards(p::Json doc) {
    Scratch temp;
    auto& components = doc["components"];
    components[1]["type"] = "Mosfet";
    components[3].erase("initialCurrent");
    components.push_back({{"id", "I"}, {"type", "Current"}, {"p", "out"}, {"n", "0"}, {"value", -2}});
    // Only model bytes exist under this root: reopening the .ddec would fail.
    p::Json card{{"switch", {{"onResistance", 0}, {"offConductance", 0}}},
                 {"diode", {{"onResistance", 0}, {"forwardVoltage", 0}}}};
    temp.model(card.dump());
    const auto ideal = freeze(doc, temp.path);
    const auto network = network_from_snapshot(ideal, temp.path);
    CHECK(network.initial.at("L1") == 0);
    CHECK(network.linear.back().kind == Kind::Current && network.linear.back().value == -2);
    const auto& q = network.devices.at(0);
    CHECK(q.kind == DeviceKind::Mosfet && q.drive == "duty");
    CHECK(q.on_resistance == 0 && q.body_resistance == 0 && q.off_conductance == 0 && q.forward_voltage == 0);
    CHECK(network.devices.at(1).on_resistance == 0);

    card["switch"]["onResistance"] = 0.1;
    card["diode"] = {{"onResistance", 0.2}, {"forwardVoltage", 0.6}, {"offConductance", 1e-8}};
    temp.model(card.dump());
    reject(ideal, temp.path, "resource.changed");
    const auto finite = network_from_snapshot(freeze(doc, temp.path), temp.path);
    CHECK(finite.devices[0].on_resistance == 0.1 && finite.devices[0].body_resistance == 0.2);
    CHECK(finite.devices[0].forward_voltage == 0.6 && finite.devices[1].off_conductance == 1e-8);

    const auto bad = [&](const std::string& content, const char* reason) {
        temp.model(content);
        reject(freeze(doc, temp.path), temp.path, reason);
    };
    bad("{", "buck-model.json");
    bad(R"({"switch":{},"switch":{}})", "duplicate key");
    bad(card.dump() + '\0' + "trailing", "NUL");
    card["diode"]["forwardVoltage"] = -1;
    bad(card.dump(), "forwardVoltage");
    card["switch"]["onResistance"] = "0";
    bad(card.dump(), "onResistance");
    card["switch"].erase("onResistance");
    bad(card.dump(), "onResistance");
}
} // namespace

int main() try {
    p::Diagnostics errors;
    const auto frozen = p::prepare_project(fixtures / "buck.ddec", errors);
    CHECK(errors.empty());
    check_buck(frozen);
    check_bad_projects(frozen);
    check_cards(frozen.model);
    const auto control = p::prepare_project(fixtures / "pi.ddea", errors);
    CHECK(errors.empty());
    reject(control, fixtures, "circuit");
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
