#pragma once

#include <ddea/platform/project.hpp>

#include <chrono>
#include <cstdint>
#include <functional>
#include <memory>

namespace ddea::platform {

// One synchronous, serialized command stream per run. Launches executable --worker
// and negotiates protocol version 1 before returning. Timeout is per round trip.
class WorkerProcess {
public:
    WorkerProcess(const std::filesystem::path& executable, std::string run_id,
                  std::chrono::milliseconds timeout);
    ~WorkerProcess();
    WorkerProcess(const WorkerProcess&) = delete;
    WorkerProcess& operator=(const WorkerProcess&) = delete;

    // Start at 1. Only the latest accepted request can be replayed; a rejection
    // does not advance the sequence. cancel/finish wait for a clean worker exit.
    // Throws std::runtime_error on rejection, handler failure or transport failure.
    Json request(std::uint64_t seq, const std::string& command, const Json& payload);

    // Force stop and wait; idempotent and may interrupt an outstanding request.
    void terminate() noexcept;

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

// Worker entry point. Reserve stdin/stdout for JSON lines. Returns zero only
// after a successful cancel/finish response; propagate the return code from main.
int serve_worker(std::function<Json(const std::string&, const Json&)> handler);

} // namespace ddea::platform
