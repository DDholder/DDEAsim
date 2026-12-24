#pragma once

#include <ddea/kernel/devices.hpp>
#include <ddea/platform/project.hpp>

namespace ddea::kernel {

// Compile only the frozen .ddec network. The caller supplies gate states by
// input port ID; no experiment, PWM or control code is executed here.
Network network_from_snapshot(const platform::Snapshot& snapshot,
                              const std::filesystem::path& project_root);

} // namespace ddea::kernel
