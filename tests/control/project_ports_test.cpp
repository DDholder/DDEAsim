#include "check.hpp"
#include <ddea/control/channel.hpp>
#include <ddea/control/pi.hpp>
#include <ddea/control/project_ports.hpp>

#include <algorithm>
#include <cmath>
#include <cstring>
#include <filesystem>
#include <stdexcept>

using namespace ddea::control;
using ddea::platform::Project;

namespace {

void rejects(auto operation) {
    try { operation(); }
    catch (const std::invalid_argument&) { return; }
    CHECK(false);
}

void mapping(Project project) {
    const auto original = project.document;
    const auto binding = project_ports(project);
    CHECK(binding.clock_id == "sample" && binding.period_seconds == 1e-5);
    CHECK(binding.ports.inputs == std::vector<PortSpec>{{"vout", FieldType::f64, 1}});
    CHECK(binding.ports.outputs == std::vector<PortSpec>{{"duty", FieldType::f64, 1}});
    rejects([&] { project_ports(project, {"vout"}); });
    rejects([&] { project_ports(project, {"missing"}); });
    CHECK(project.document == original);

    auto& ports = project.document.at("ports");
    auto input = ports[0];
    input.update({{"portId", "samples"}, {"name", "Array"}, {"dtype", "float"}, {"width", 3}});
    ports.push_back(input);
    input.update({{"portId", "enable"}, {"dtype", "uint8_t"}, {"width", 1}, {"unit", "1"}});
    ports.push_back(input);
    input.update({{"portId", "clock"}, {"kind", "trigger"}});
    ports.push_back(input);
    const auto mapped = project_ports(project, {"enable"});
    CHECK(mapped.ports.inputs == std::vector<PortSpec>{{"vout", FieldType::f64, 1},
          {"samples", FieldType::f32, 3}, {"enable", FieldType::boolean, 1}});
    CHECK(project_ports(project).ports.inputs.back().type == FieldType::u8);
    rejects([&] { project_ports(project, {"clock"}); });
    ports[2]["clockId"] = "continuous";
    rejects([&] { project_ports(project); });
    ports[2]["clockId"] = "sample";
    ports[2]["portId"] = "vout";
    rejects([&] { project_ports(project); });
}

struct Parameters {
    double target, kp, ki, bias, lower, upper, initial;
};

// Independent in-memory firmware reference; no project code is loaded.
void firmware(double, double dt, const void* input, void* output, void* state, const void* params) {
    Parameters p;
    double vout, integral;
    std::memcpy(&p, params, sizeof p);
    std::memcpy(&vout, input, sizeof vout);
    std::memcpy(&integral, state, sizeof integral);
    const double e = p.target - vout;
    const double delta = p.ki * dt * e;
    const double base = p.bias + p.kp * e;
    const double trial = base + integral + delta;
    if (!((trial > p.upper && delta > 0) || (trial < p.lower && delta < 0))) integral += delta;
    const double duty = std::clamp(base + integral, p.lower, p.upper);
    std::memcpy(state, &integral, sizeof integral);
    std::memcpy(output, &duty, sizeof duty);
}

void compare_firmware(const Project& project, bool ideal) {
    const auto binding = project_ports(project);
    const auto& c = project.document.at("components").at(0);
    const Parameters p{c.at("target"), c.at("kp"), c.at("ki"), c.at("bias"),
                       c.at("min"), c.at("max"), c.at("initialIntegral")};
    std::vector<std::byte> parameters(sizeof p);
    std::memcpy(parameters.data(), &p, sizeof p);
    CCallbacks callbacks{};
    callbacks.state_size = sizeof(double);
    callbacks.parameter_size = sizeof p;
    callbacks.init = [](void* state, const void* params, void*) {
        Parameters initial;
        std::memcpy(&initial, params, sizeof initial);
        std::memcpy(state, &initial.initial, sizeof(double));
    };
    callbacks.step = firmware;
    const CBlockPorts expected{{{"vout", FieldType::f64, 1}}, {{"duty", FieldType::f64, 1}}};
    CBlock block(binding.ports, describe(expected), callbacks, parameters);
    DiscretePi pi({p.kp, p.ki, p.bias, p.lower, p.upper}, p.initial);
    const ChannelConfig config{"PI1/ready", binding.period_seconds / 1000,
                               {ideal, 10, 20, 0, 25.5, 8}, 1000, 500, 2, 80};
    int calls = 0;
    ControlChannel channel(config, [&](double t, double dt, double measurement) {
        ++calls;
        const auto result = block.step(t, dt, {{"vout", {measurement}}});
        const double duty = result.at("duty").at(0);
        CHECK(std::abs(duty - pi.step(p.target, measurement, dt).duty) < 1e-14);
        return duty;
    });
    constexpr double values[]{11, 13, 12};
    constexpr Tick compares[]{500, 510, 490};
    for (Tick tick = 0; tick < 3000; ++tick) {
        CHECK(!channel.step(tick, {0, 0}, TimeDecision::rejected));
        const auto frame = channel.step(tick, {values[tick / 1000], 0}, TimeDecision::accepted).value();
        CHECK(frame.pwm.active == compares[tick / 1000]);
    }
    CHECK(calls == 3 && channel.stats().started == 3);
}

} // namespace

int main(int argc, char** argv) {
    CHECK(argc == 2);
    ddea::platform::Diagnostics errors;
    const auto project = ddea::platform::read_project(std::filesystem::path(argv[1]), errors);
    CHECK(errors.empty());
    mapping(project);
    compare_firmware(project, false);
    compare_firmware(project, true);
}
