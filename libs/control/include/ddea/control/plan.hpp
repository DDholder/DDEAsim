#pragma once

#include <ddea/control/clock.hpp>
#include <ddea/control/graph.hpp>
#include <ddea/control/pi.hpp>

#include <cstddef>
#include <map>
#include <optional>
#include <string>
#include <vector>

namespace ddea::control {

// One synchronous task. A missing periodic clock selects accepted edge events.
struct Trigger {
    std::string id;
    double tick_seconds;
    std::optional<PeriodicClock> clock;
};

struct PiBlock {
    std::string output, reference, measurement;
    PiConfig config;
    double initial_integral{};
};

struct UnitDelay {
    std::string output, input;
    double initial{};
};

using Signals = std::map<std::string, double>;

struct ControlFrame {
    Event event;
    double dt;
    Signals values;
    std::map<std::string, PiResult> pi;
};

class ControlRun;

class ControlPlan {
public:
    ControlPlan(Trigger trigger, std::vector<std::string> inputs,
                std::vector<PiBlock> controllers, std::vector<UnitDelay> delays = {});
    const std::vector<Output>& order() const noexcept { return order_; }
    const Trigger& trigger() const noexcept { return trigger_; }
    ControlRun start() const;

private:
    friend class ControlRun;
    Trigger trigger_;
    std::vector<std::string> inputs_;
    std::vector<Output> order_;
    std::vector<PiBlock> controllers_; // PI state slots in execution order
    std::vector<UnitDelay> delays_;    // old-value slots in execution order
};

class ControlRun {
public:
    // Call only after time acceptance. Failed calls publish no state or trigger.
    ControlFrame accept(const Event& event, Signals snapshot);

private:
    friend class ControlPlan;
    explicit ControlRun(const ControlPlan& plan);
    ControlPlan plan_;
    TriggerHistory history_;
    std::vector<DiscretePi> pi_;
    std::vector<double> held_;
};

} // namespace ddea::control
