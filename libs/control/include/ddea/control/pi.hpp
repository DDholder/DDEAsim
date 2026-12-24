#pragma once

namespace ddea::control {

struct PiConfig {
    double kp, ki, bias, lower, upper;
};

struct PiResult {
    double error, integral;
    double unclamped; // Uses the committed integral, not the tentative one.
    double duty;
    bool frozen;
};

class DiscretePi {
public:
    explicit DiscretePi(PiConfig config, double initial_integral = 0.0);

    // dt is in seconds; zero is valid for the first edge trigger.
    // Invalid inputs and arithmetic overflow leave the integral unchanged.
    PiResult step(double reference, double measurement, double dt);

private:
    PiConfig config_;
    double integral_;
};

} // namespace ddea::control
