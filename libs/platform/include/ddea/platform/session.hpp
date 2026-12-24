#pragma once

#include <ddea/platform/process.hpp>
#include <ddea/platform/recorder.hpp>
#include <atomic>

namespace ddea::platform {

struct RunResult {
    std::string status; // completed, failed, cancelled; empty until finalized
    std::string error;
    std::uint64_t last_seen{}, durable{};
    bool final_commit_known{}, complete{};
};

// Host API: a single control thread owns all methods except interrupt(). The
// executable is chosen by the host, never by a project. Use a fresh directory.
class RunSession {
public:
    RunSession(const std::filesystem::path& worker, const std::string& run_id,
               const std::filesystem::path& dir, std::chrono::milliseconds timeout,
               std::size_t block_size = 64);
    ~RunSession();

    // start requires an already prepared and authorized built-in model.
    // Misordered calls throw logic_error; operational errors finalize as failed.
    void start(const Json& model);
    void step();
    void pause();
    void resume();
    const RunResult& finish();
    const RunResult& cancel();

    // Abort a stuck request from another thread. The control thread finalizes
    // on return from the request, or on the next control call if currently idle.
    bool interrupt() noexcept;
    const RunResult& result() const noexcept { return result_; }
    const Json& started() const noexcept { return started_; }
    const std::vector<std::string>& transitions() const noexcept { return transitions_; }

private:
    enum class Decision { active, interrupted, closing };
    enum class Phase { ready, running, paused };
    bool dispatch(const std::string& command, const Json& payload = nullptr);
    void finalize(std::string status, std::string error, bool known);
    void flush(std::stop_token stop, bool require_all);

    std::filesystem::path dir_;
    WorkerProcess worker_;
    Recorder recorder_;
    std::atomic<Decision> decision_{Decision::active};
    std::stop_source stop_;
    Phase phase_ = Phase::ready;
    std::uint64_t sequence_{};
    Json started_;
    RunResult result_;
    std::vector<std::string> transitions_;
};

} // namespace ddea::platform
