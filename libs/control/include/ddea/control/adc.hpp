#pragma once

#include <ddea/control/types.hpp>

#include <cstdint>
#include <optional>

namespace ddea::control {

enum class AdcSide { left, right };
enum class AdcRounding { nearest, floor }; // Nearest breaks ties toward the higher code.

struct AdcConfig {
    bool ideal; // Bypass hardware timing and quantization.
    Tick window, conversion;
    double lower, upper; // Endpoints correspond to codes 0 and 2^bits - 1.
    unsigned bits;       // 1..32 in hardware mode.
    AdcSide side = AdcSide::left;
    AdcRounding rounding = AdcRounding::nearest;
};

struct AdcFrame {
    Tick tick;
    bool accepted, dropped, busy; // Busy after all actions at this tick.
    bool latched, ready;
    double sample; // Diagnostic only: raw selected input when latched.
    double value;  // Visible register; value, code and saturation hold until ready.
    std::uint32_t code;
    bool saturated;
    std::uint32_t microstep; // Ideal results publish at microstep 1 of this tick.
};

class Adc {
public:
    explicit Adc(AdcConfig config);

    // Consecutive ticks from zero. Complete an old conversion before accepting a trigger.
    AdcFrame step(Tick tick, bool trigger, double left, double right);

private:
    struct Conversion {
        Tick ready;
        double sample;
    };
    struct Reading {
        double value;
        std::uint32_t code;
        bool saturated;
    };
    Reading convert(double sample) const;

    AdcConfig config_;
    std::optional<Tick> last_tick_;
    std::optional<Conversion> pending_;
    Reading result_{};
};

} // namespace ddea::control
