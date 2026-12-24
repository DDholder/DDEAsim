#pragma once

#include <ddea/kernel/switching.hpp>
#include <set>

namespace ddea::kernel::detail {

std::set<std::string> validate_switching(const Network&, const SwitchOptions&);
Sample sample(const Network&, const Resolved&);
std::vector<Indicator> monitors(const Network&, const Resolved&, const ModeOptions&);
Modes root_seed(const Network&, Modes, const std::vector<std::string>& roots);
LocatedStep next_step(const Stepper&, const State&, double suggested, double boundary,
                      const std::vector<Indicator>&, const SwitchOptions&, bool roots_excluded = false);

} // namespace ddea::kernel::detail
