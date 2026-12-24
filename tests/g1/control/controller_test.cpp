#include "controller.hpp"

#include <cmath>
#include <iostream>
#include <stdexcept>
#include <string_view>

namespace {
using namespace ddea::g1;

void require(bool ok, const char* message) {
    if (!ok) throw std::runtime_error(message);
}

void compare(const ControlOutput& a, const ControlOutput& b) {
    require(a.high == b.high && a.low == b.low && a.duty == b.duty && a.active == b.active &&
            a.shadow == b.shadow && a.latched == b.latched && a.ready == b.ready && a.written == b.written,
            "Control outputs diverged");
}

void check_channel(bool hardware, std::uint64_t dead) {
    Controller pi(hardware, false, false, dead);
    Controller retry(hardware, false, true, dead);
#ifdef DDEA_G1_NATIVE
    Controller native(hardware, true, false, dead);
    Controller other(hardware, true, true, dead);
    Controller reference(hardware, false, false, dead);
#endif
    std::uint64_t calls = 0, active = 50, shadow = 50;
    double duty = 0.5;
    for (std::uint64_t tick = 0; tick < 200'000; ++tick) {
        const auto phase = tick % 100;
        const bool latch = phase == (hardware ? 1 : 0);
        const bool ready = phase == (hardware ? 3 : 0);
        const bool write = phase == (hardware ? 11 : 0);
        // Only the latch tick sees 8 V in period zero. Change the signal
        // during conversion, and exercise both PI saturation limits later.
        const double v = !latch ? 16.0 : tick < 100 ? 8.0 : static_cast<int>(tick / 100 % 150) - 60.0;
        const auto out = pi.step(tick, v);
        compare(out, retry.step(tick, v));
        calls += ready;
        require(pi.calls() == calls && retry.calls() == calls, "Unexpected PI callback");
#ifdef DDEA_G1_NATIVE
        compare(out, native.step(tick, v));
        compare(reference.step(tick, 24.0 - v), other.step(tick, 24.0 - v));
        require(native.calls() == calls && other.calls() == calls, "Unexpected firmware callback");
#endif
        require(out.latched == latch && out.ready == ready && out.written == write, "Wrong ADC/ISR phase");
        if (!phase) active = shadow;
        if (write) {
            duty = out.duty;
            shadow = static_cast<std::uint64_t>(std::round(duty * 100));
            if (tick < 100) require(std::abs(duty - 0.5404) < 1e-14, "First ISR sample or dt");
        }
        require(out.duty == duty && out.active == active && out.shadow == shadow, "Wrong PWM publication");
        require(out.high == (phase >= dead && phase < active) && out.low == (phase >= active + dead),
                "Wrong complementary PWM or dead time");
    }
    require(calls == 2'000, "V05 trigger count");
}

void check_tamper() {
    Controller builtin(false, false, false);
    require(builtin.step(0, 12).duty == 0.5, "Builtin PI should not need a DLL");
    try {
        Controller native(false, true, false);
    } catch (const std::runtime_error& error) {
        if (std::string_view(error.what()).find("SHA-256 mismatch") != std::string_view::npos) return;
        throw;
    }
    throw std::runtime_error("Modified firmware accepted");
}
} // namespace

int main(int argc, char** argv) try {
    if (argc == 2 && std::string_view(argv[1]) == "--tamper") {
        check_tamper();
    } else {
        check_channel(false, 0);
        check_channel(true, 2);
    }
    return 0;
} catch (const std::exception& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
