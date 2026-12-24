#pragma once

#include <cstdint>

namespace ddea::control {

// All producers in a run use the coordinator's tick unit and epoch.
using Tick = std::uint64_t;

} // namespace ddea::control
