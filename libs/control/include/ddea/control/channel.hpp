#pragma once

#include <ddea/control/adc.hpp>
#include <ddea/control/isr.hpp>
#include <ddea/control/pwm.hpp>

#include <optional>
#include <string>

namespace ddea::control {

struct ChannelConfig {
    std::string trigger_id;
    double tick_seconds;
    AdcConfig adc;
    Tick period, initial_compare, dead_time, write_delay;
    BusyPolicy busy = BusyPolicy::drop;
    bool latch_fault = false;
};

struct ChannelInput {
    double left, right;
    bool fault = false;
    bool clear_fault = false;
};

struct ChannelFrame {
    AdcFrame adc;
    IsrFrame isr;
    PwmFrame pwm;
};

enum class TimeDecision { rejected, accepted };

// One fixed-frequency, edge-aligned channel. The coordinator supplies ticks;
// a rejected trial never touches the ADC, callback, pending writes or gates.
class ControlChannel {
public:
    ControlChannel(ChannelConfig config, Isr::Callback duty);
    ControlChannel(const ControlChannel&) = delete;
    ControlChannel& operator=(const ControlChannel&) = delete;

    std::optional<ChannelFrame> step(Tick tick, ChannelInput input, TimeDecision decision);
    const IsrStats& stats() const noexcept { return isr_.stats(); }

private:
    ChannelConfig config_;
    Adc adc_;
    Isr isr_;
    Pwm pwm_;
    Tick sequence_{};
    bool stopped_{};
};

} // namespace ddea::control
