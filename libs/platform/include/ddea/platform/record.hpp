#pragma once

#include <ddea/platform/session.hpp>

namespace ddea::platform {

// The caller owns a fresh output directory containing the frozen snapshot.
// A manifest is visible only after all evidence has been written and closed.
Json publish_record(const std::filesystem::path& dir, const std::string& run_id,
                    const std::string& project_root, const Snapshot& snapshot,
                    const RunResult& result, const Json& started,
                    const std::vector<std::string>& transitions);

// Reject incomplete, inconsistent or unsupported records before another run.
std::vector<Json> verify_record(const std::filesystem::path& dir, const Json& manifest,
                                const Snapshot& snapshot, Diagnostics& errors);

} // namespace ddea::platform
