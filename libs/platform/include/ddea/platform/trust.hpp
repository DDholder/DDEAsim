#pragma once

#include <ddea/platform/project.hpp>

namespace ddea::platform {

// Call only after successful prepare_project/verify_snapshot, on every run and
// replay. Permits the built-in data path only, never a compiler or a loader.
[[nodiscard]] bool authorize_builtin(const Snapshot& snapshot, Diagnostics& errors);

// Supplied by the host's controlled fixture adapter, NOT by project JSON. The
// adapter fixes the full dependency closure, including indirect includes. Paths
// are UTF-8, relative to a single trusted root. Toolchain includes its version;
// options describe the actual ordered argument vector, not a shell command.
struct BuildInputs {
    std::vector<std::string> sources;
    std::vector<std::string> headers;
    std::string generated_interface;
    std::string toolchain;
    std::string architecture;
    std::vector<std::string> options;
};

// Reads and hashes files only. Empty on failure. A key is not a grant.
[[nodiscard]] std::string build_cache_key(const std::filesystem::path& root,
                                          const BuildInputs& inputs, Diagnostics& errors);

enum class NativeAction { build, load };
enum class NativeBoundary { unavailable, fixture_worker };

// Read-only unless the host separately approves one action for the exact
// controlled test fixture. No serialized grants, arbitrary user modules or
// fallback to execution in the host. A worker is not an untrusted-code sandbox.
class TrustGate {
public:
    TrustGate() = default;
    [[nodiscard]] static TrustGate approve_fixture(const std::filesystem::path& root,
                                                   const BuildInputs& inputs,
                                                   NativeAction action, Diagnostics& errors);

    // Rehash immediately before each action, even on a cache hit. The adapter
    // must keep inputs fixed through use and separately verify the loaded ABI.
    [[nodiscard]] bool authorize(const std::filesystem::path& root, const BuildInputs& inputs,
                                 NativeAction action, NativeBoundary available,
                                 Diagnostics& errors) const;

private:
    std::filesystem::path approved_root_;
    std::string approved_key_;
    NativeAction action_{};
};

} // namespace ddea::platform
