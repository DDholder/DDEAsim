#pragma once

#include <ddea/platform/project.hpp>

namespace ddea::cli {

// Only this host-created envelope carries filesystem context. The legacy
// sampled worker receives a plain model and never interprets a project path.
inline constexpr auto buck_start = "ddea.buck-start/1";

inline bool local_root(const std::filesystem::path& root) {
    if (!root.is_absolute() || root.native().find('\0') != std::filesystem::path::string_type::npos)
        return false;
#ifdef _WIN32
    // No UNC shares or device namespaces from a supplied record.
    const auto drive = root.root_name().native();
    if (drive.size() != 2 || drive[1] != L':') return false;
#endif
    return true;
}

} // namespace ddea::cli
