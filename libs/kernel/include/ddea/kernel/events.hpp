#pragma once

#include "stepper.hpp"
#include <optional>

namespace ddea::kernel {

enum class Direction { Rising, Falling };
struct RootOptions {
    double time_tolerance = 1e-13;
    std::size_t subdivisions = 16;
    std::size_t max_iterations = 64;
};

struct Bracket { double lo, hi, flo, fhi; };
using ScalarProbe = std::function<double(double)>;
double clip_step(double time, double max_step, double boundary);
std::optional<Bracket> first_bracket(const ScalarProbe&, double start, double end,
                                     Direction, RootOptions = {});
double refine_root(const ScalarProbe&, Bracket, RootOptions = {});

struct Indicator {
    std::string id;
    std::function<double(const State&)> value;
    Direction direction = Direction::Rising;
    double value_tolerance = 1e-10;
};
struct LocatedStep {
    Trial trial; // use second_half.end; never publish the original overstep
    std::vector<std::string> roots; // simultaneous IDs in stable order
    std::size_t retries{}; // total rejected macro steps including root retries
};

LocatedStep locate_step(const Stepper&, const State&, double max_step,
                        const std::vector<Indicator>&, StepOptions = {}, RootOptions = {});

} // namespace ddea::kernel
