#pragma once

#include <ddea/platform/project.hpp>
#include <memory>

namespace ddea::g1 {

// Host-owned verification settings, never supplied by an untrusted project.
struct RunOptions {
    bool cache = true;
    bool inject_rejected = false;
    bool refine = false;
};

// One instance per isolated worker session. Each step returns the next stable
// period boundary plus its 100 ns trace, never a trial or a partial period.
class BuckRun {
public:
    explicit BuckRun(RunOptions options = {});
    ~BuckRun();
    platform::Json start(const platform::Json& encoded_snapshot,
                         const std::filesystem::path& project_root);
    platform::Json step();
    platform::Json boundary(const std::string& command) const;

private:
    struct State;
    RunOptions options_;
    std::unique_ptr<State> state_;
};

} // namespace ddea::g1
