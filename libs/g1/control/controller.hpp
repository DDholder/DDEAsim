#pragma once

#include <cstdint>
#include <memory>

namespace ddea::g1 {

struct ControlOutput {
    bool high;
    bool low;
    double duty; // Last published command, not the quantized active compare.
    std::uint64_t active;
    std::uint64_t shadow;
    bool latched;
    bool ready;
    bool written;
};

class Controller {
public:
    Controller(bool hardware, bool native_firmware, bool inject_rejected, std::uint64_t dead_ticks = 0);
    ~Controller();

    // Consecutive accepted ticks from zero. Gates apply to [tick, tick + 1).
    ControlOutput step(std::uint64_t tick, double vout, bool fault = false);
    std::uint64_t calls() const;

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

} // namespace ddea::g1
