#pragma once

#include <ddea/kernel/initial.hpp>
#include <ddea/kernel/stepper.hpp>

#include <array>
#include <cstdint>
#include <stdexcept>

namespace g1 {

// Ideal forced-synchronous switch node. This is a control-side fixture, not a
// diode model: both polarities of inductor current are permitted at all times.
inline constexpr double tick_seconds = 1e-7;
inline constexpr std::uint64_t period = 100;
inline constexpr std::uint64_t load_tick = 50'000;
inline constexpr std::uint64_t end_tick = 200'000;

class Buck {
    struct Segment {
        ddea::kernel::CircuitPlan plan;
        ddea::kernel::Stepper stepper;
        Eigen::Index i, v;

        Segment(ddea::kernel::LinearSolver& solver, bool high, bool heavy)
            : plan({{ddea::kernel::Kind::Voltage, "source", "sw", "0", high ? 24.0 : 0.0},
                    {ddea::kernel::Kind::L, "L", "sw", "out", 100e-6},
                    {ddea::kernel::Kind::C, "C", "out", "0", 220e-6},
                    {ddea::kernel::Kind::R, "R", "out", "0", heavy ? 6.0 : 12.0}}),
              stepper(plan, solver, {1, high, heavy}), i(plan.branch("L")), v(plan.node("out")) {}
    };

    ddea::kernel::LinearSolver solver_;
    std::array<Segment, 4> segments_;
    const Segment* mode_{};
    ddea::kernel::State state_;
    std::uint64_t tick_{};

public:
    explicit Buck(std::size_t cache = 4)
        : solver_(cache), segments_{{{solver_, false, false}, {solver_, true, false},
                                    {solver_, false, true}, {solver_, true, true}}} {}
    Buck(const Buck&) = delete;
    Buck& operator=(const Buck&) = delete;

    double voltage() const { return mode_ ? state_.x[mode_->v] : 12.0; }
    double current() const { return mode_ ? state_.x[mode_->i] : 1.0; }

    // Drive [tick,tick+1). Reconstruct algebraic quantities from the same L/C
    // storage at each gate or load boundary. Integer ticks own the time base.
    void advance(std::uint64_t tick, bool high, bool half_steps = false) {
        if (tick != tick_) throw std::invalid_argument("nonconsecutive plant tick");
        const auto& next = segments_[2 * (tick >= load_tick) + high];
        if (mode_ != &next) {
            state_ = ddea::kernel::from_storage(next.plan, {{"C", voltage()}, {"L", current()}},
                                                tick * tick_seconds);
            mode_ = &next;
        }
        if (half_steps) {
            const auto mid = next.stepper.fixed(state_, tick_seconds / 2).end;
            state_ = next.stepper.fixed(mid, tick_seconds / 2).end;
        } else {
            state_ = next.stepper.fixed(state_, tick_seconds).end;
        }
        state_.time = ++tick_ * tick_seconds;
    }
};

} // namespace g1
