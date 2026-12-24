#pragma once

#include <ddea/control/pi.hpp>
#include <ddea/platform/project.hpp>
#include <cmath>
#include <optional>
#include <stdexcept>

namespace ddea::platform {

// The worker owns the only clock and PI state. Each step accepts exactly one
// sample; polling, pausing and retransmission cannot advance this sequence.
class SampleRun {
public:
    Json start(const Json& model) {
        const auto& experiment = model.at("experiment");
        const auto& workload = experiment.at("workload");
        const auto& kind = workload.at("kind");
        const bool pi = kind == "pi-samples";
        if (!(pi && model.at("kind") == "control") &&
            !(kind == "stimulus" && model.at("kind") == "circuit")) {
            throw std::invalid_argument("Unsupported sampled workload");
        }
        const auto& samples = workload.at("samples");
        if (!samples.is_array() || samples.empty() || samples.size() > 100000) {
            throw std::invalid_argument("Expected 1..100000 samples");
        }
        const auto& clocks = model.at("clocks");
        if (clocks.size() != 1) throw std::invalid_argument("Expected one sample clock");
        period_ = number(clocks.at(0).at("period"));
        if (!(period_ > 0) || !(period_ * (samples.size() - 1) <= number(experiment.at("endTime")))) {
            throw std::invalid_argument("Sample times outside the experiment");
        }
        const char* input = pi ? "vout" : "duty";
        if (workload.at("signal") != input) throw std::invalid_argument("Unknown stimulus input");
        const auto& ports = model.at("ports");
        auto require_port = [&](const char* id, const char* direction, const char* unit) {
            for (const auto& port : ports) {
                if (port.at("portId") == id && port.at("direction") == direction &&
                    port.at("kind") == "signal" && port.at("dtype") == "double" &&
                    port.at("width") == 1 && port.at("unit") == unit &&
                    port.at("clockId") == clocks.at(0).at("clockId")) return;
            }
            throw std::invalid_argument(std::string("Incompatible sampled port: ") + id);
        };
        require_port(input, "input", pi ? "V" : "1");
        if (pi) {
            require_port("duty", "output", "1");
            const auto& parts = model.at("components");
            if (parts.size() != 1 || parts.at(0).at("type") != "PI") {
                throw std::invalid_argument("Expected one PI controller");
            }
            const auto& block = parts.at(0);
            target_ = number(block.at("target"));
            controller_.emplace(control::PiConfig{number(block.at("kp")), number(block.at("ki")),
                number(block.at("bias")), number(block.at("min")), number(block.at("max"))},
                number(block.at("initialIntegral")));
        }
        for (const auto& sample : samples) {
            const auto value = number(sample);
            if (!pi && (value < 0 || value > 1)) throw std::invalid_argument("Duty outside [0,1]");
            samples_.push_back(value);
        }
        return {{"steps", samples_.size()}, {"workload", kind}};
    }

    Json step() {
        const double sample = samples_.at(index_);
        const double time = period_ * index_;
        Json values, units{{"duty", "1"}}, events = Json::array();
        double duty = sample;
        if (controller_) {
            duty = controller_->step(target_, sample, period_).duty;
            values["vout"] = sample;
            units["vout"] = "V";
        }
        values["duty"] = duty;
        if (index_ && duty != previous_) {
            events.push_back({{"source", "duty"}, {"left", previous_}, {"right", duty}});
        }
        previous_ = duty;
        return {{"s", ++index_}, {"time", time}, {"microstep", 0},
                {"values", values}, {"units", units}, {"events", events}};
    }

    Json boundary(const std::string& command) const {
        if (command == "finish" && index_ != samples_.size()) {
            throw std::logic_error("Cannot finish with pending samples");
        }
        return {{"s", index_}};
    }

private:
    static double number(const Json& v) {
        if (!v.is_number() || !std::isfinite(v.get<double>())) {
            throw std::invalid_argument("Expected a finite number");
        }
        return v.get<double>();
    }
    std::vector<double> samples_;
    std::optional<control::DiscretePi> controller_;
    double target_{}, period_{}, previous_{};
    std::size_t index_{};
};
} // namespace ddea::platform
