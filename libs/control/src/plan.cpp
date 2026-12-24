#include <ddea/control/plan.hpp>

#include <cmath>
#include <set>
#include <stdexcept>
#include <utility>

namespace ddea::control {

ControlPlan::ControlPlan(Trigger trigger, std::vector<std::string> inputs,
                         std::vector<PiBlock> controllers, std::vector<UnitDelay> delays)
    : trigger_(std::move(trigger)), inputs_(std::move(inputs)) {
    if (trigger_.id.empty() || !std::isfinite(trigger_.tick_seconds) || trigger_.tick_seconds <= 0)
        throw std::invalid_argument("invalid control trigger or tick duration");

    std::vector<Output> outputs;
    for (const auto& input : inputs_) outputs.push_back({input, {}});
    for (const auto& pi : controllers) {
        // Validate parameters even if the plan is never started.
        (void)DiscretePi(pi.config, pi.initial_integral);
        Output out{pi.output, {pi.reference}};
        if (pi.measurement != pi.reference) out.dependencies.push_back(pi.measurement);
        outputs.push_back(std::move(out));
    }
    for (const auto& delay : delays) outputs.push_back({delay.output, {}});

    const auto sorted = compile_order(outputs);
    std::set<std::string> ids;
    for (const auto& out : outputs) ids.insert(out.id);
    // A delay does not read its input until all current outputs are available.
    for (const auto& delay : delays) {
        if (!ids.contains(delay.input) || !std::isfinite(delay.initial))
            throw std::invalid_argument("invalid delay " + delay.output + " <- " + delay.input);
    }
    for (auto index : sorted) {
        order_.push_back(std::move(outputs[index]));
        if (index < inputs_.size()) continue;
        index -= inputs_.size();
        if (index < controllers.size()) controllers_.push_back(std::move(controllers[index]));
        else delays_.push_back(std::move(delays[index - controllers.size()]));
    }
}

ControlRun ControlPlan::start() const { return ControlRun(*this); }

ControlRun::ControlRun(const ControlPlan& plan) : plan_(plan) {
    for (const auto& pi : plan_.controllers_) pi_.emplace_back(pi.config, pi.initial_integral);
    for (const auto& delay : plan_.delays_) held_.push_back(delay.initial);
}

ControlFrame ControlRun::accept(const Event& event, Signals snapshot) {
    const auto& trigger = plan_.trigger_;
    if (event.id != trigger.id || (trigger.clock && event.tick != trigger.clock->at(event.sequence)))
        throw std::invalid_argument("unexpected control event for " + trigger.id);
    if (snapshot.size() != plan_.inputs_.size())
        throw std::invalid_argument("wrong input count for " + trigger.id);
    for (const auto& id : plan_.inputs_) {
        const auto it = snapshot.find(id);
        if (it == snapshot.end() || !std::isfinite(it->second))
            throw std::invalid_argument("missing or non-finite input: " + id);
    }

    // Stage the whole task: a late arithmetic failure must not consume the event
    // or commit the integrator of an earlier block.
    auto history = history_;
    const Tick ticks = history.accept(event, trigger.clock ? trigger.clock->period() : 0);
    const double dt = static_cast<double>(ticks) * trigger.tick_seconds;
    if (!std::isfinite(dt)) throw std::overflow_error("control interval overflows seconds");
    ControlFrame frame{event, dt, std::move(snapshot), {}};
    auto next_pi = pi_;
    for (std::size_t i = 0; i < held_.size(); ++i)
        frame.values.emplace(plan_.delays_[i].output, held_[i]);
    for (std::size_t i = 0; i < next_pi.size(); ++i) {
        const auto& block = plan_.controllers_[i];
        const auto result = next_pi[i].step(frame.values.at(block.reference),
                                            frame.values.at(block.measurement), dt);
        frame.values.emplace(block.output, result.duty);
        frame.pi.emplace(block.output, result);
    }
    for (std::size_t i = 0; i < held_.size(); ++i)
        held_[i] = frame.values.at(plan_.delays_[i].input);
    pi_.swap(next_pi);
    history_ = std::move(history);
    return frame;
}

} // namespace ddea::control
